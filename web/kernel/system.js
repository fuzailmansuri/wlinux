// The system the main thread talks to: the kernel (processes, VFS) plus the
// display server, wired as crates/jni/src/system.rs does on Android, and the
// ops of docs/WEB.md ("Main thread <-> kernel worker").

import { loadDisplay } from '../display/display.js';
import { E } from './abi.js';
import { manifestFrom, manifestJson, parseManifest } from './manifest.js';
import { isUnder, normalize } from './paths.js';
import { Store } from './persist.js';
import { Kernel } from './proc.js';
import { Tty } from './tty.js';
import { MAX_FILE, Node, Vfs } from './vfs.js';

const HOME = '/home/user';
/** abi/lnx_proc.h: a WASI process has no handlers, so the UI's kill is final. */
const SIGKILL = 9;
const SAVE_DELAY_MS = 50;
const FRAME_MS = 16;
const IDLE_MS = 250;

const MESSAGES = {
  [E.NOENT]: 'No such file or directory', [E.EXIST]: 'File exists', [E.NOTDIR]: 'Not a directory',
  [E.ISDIR]: 'Is a directory', [E.NOTEMPTY]: 'Directory not empty', [E.INVAL]: 'Invalid argument',
  [E.FBIG]: 'File too large', [E.NOTCAPABLE]: 'Outside /home/user', [E.PERM]: 'Not permitted',
};
const errorOf = (e) => (typeof e === 'number' ? new Error(MESSAGES[e] ?? `error ${e}`) : e);

const toBytes = (b) => {
  if (b instanceof ArrayBuffer) return new Uint8Array(b);
  if (ArrayBuffer.isView(b)) return new Uint8Array(b.buffer, b.byteOffset, b.byteLength).slice();
  throw new Error('bytes must be an ArrayBuffer or a typed array');
};
const int = (x) => Number(x) | 0;
const num = (x) => (Number.isFinite(Number(x)) ? Number(x) : 0);

export class System {
  /**
   * @param {{post: (msg: any, transfer?: Transferable[]) => void,
   *   newWorker?: (name: string) => any, rootfsUrl?: URL|string, displayUrl?: URL|string,
   *   traceTty?: boolean, persist?: boolean}} o
   *   traceTty: also post {event: "tty", id, bytes} with every terminal's output (tests).
   */
  constructor(o) {
    this.post = o.post;
    this.rootfsUrl = new URL(o.rootfsUrl ?? new URL('../rootfs/', import.meta.url));
    this.displayUrl = o.displayUrl ?? new URL('../display/display.wasm', import.meta.url);
    this.traceTty = !!o.traceTty;
    this.persist = o.persist ?? true;
    this.vfs = new Vfs();
    this.kernel = new Kernel({
      vfs: this.vfs,
      display: null,
      newWorker: o.newWorker ?? ((name) => new Worker(new URL('./guest.js', import.meta.url), { type: 'module', name })),
      onStale: () => this.#die('wlinux was updated. Reload to use the new version.'),
    });
    /** @type {Map<number, Tty>} terminal window id → its tty */
    this.ttys = new Map();
    this.display = null;
    this.store = null;
    this.dirty = new Set();
    this.saveTimer = 0;
    this.saving = Promise.resolve();
    this.saveError = null;
    this.initPromise = null;
    // Rendering: one frame in flight; render(false) polled while idle.
    this.inFlight = false;
    this.renderWanted = false;
    this.forceWanted = false;
    this.renderTimer = 0;
    this.renderAt = 0;
    this.idleMs = FRAME_MS;
    this.draining = false;
    this.drainAgain = false;
    /** Set once the display trapped: no more ops are answered. */
    this.fatal = null;
  }

  // ---------------------------------------------------------- start-up

  init(size) {
    if (this.initPromise) return this.initPromise.then(() => this.op('resize', size));
    this.initPromise = this.#start(size);
    return this.initPromise.then(() => null);
  }

  async #start({ width, height, dpi }) {
    const [raw, store] = await Promise.all([loadDisplay(this.displayUrl), this.persist ? openStore() : null]);
    await this.loadRootfs();
    for (const d of ['/bin', '/etc/apps', HOME, '/tmp']) this.vfs.mkdirp(d);
    if (store) await this.restore(store);
    this.kernel.linkAllCommands();
    // From here on, changes are saved.
    this.store = store;
    this.vfs.onChange = (path) => this.changed(path);
    if (store) {
      this.kernel.onInstall = (name, wasm, toml) => this.#track(store.putApp(name, wasm.slice(), toml));
      this.kernel.onUninstall = (name) => this.#track(store.deleteApp(name));
    }
    this.display = this.#drained(raw);
    this.kernel.display = this.display;
    this.display.setSurface(int(width), int(height), int(dpi));
    this.renderNow(true);
    // Compile the apps now, so the first `ls` does not wait for the compiler.
    this.kernel.warm();
  }

  /**
   * The display, as every caller uses it: its queues are drained after
   * every call, and a trap in display.wasm is caught here, once, and is
   * fatal (docs/WEB.md: a lock held at the trap stays held).
   */
  #drained(raw) {
    return new Proxy(raw, {
      get: (t, key) => {
        const v = t[key];
        if (typeof v !== 'function') return v;
        const take = String(key).startsWith('take');
        return (...a) => {
          if (this.fatal) throw this.fatal;
          let r;
          try {
            r = v.apply(t, a);
          } catch (e) {
            if (e instanceof WebAssembly.RuntimeError) this.#die(`the display server crashed: ${e.message}`);
            throw e;
          }
          if (!take) this.drain();
          return r;
        };
      },
    });
  }

  /** The display trapped, or the page outlived a deploy: tell the main thread and stop (no retry). */
  #die(message) {
    if (this.fatal) return;
    this.fatal = new Error(message);
    clearTimeout(this.renderTimer);
    this.post({ event: 'fatal', message });
  }

  /** web/rootfs/index.json: [{path, size, sha256}] (scripts/web). */
  async loadRootfs() {
    const index = await (await fetchOk(new URL('index.json', this.rootfsUrl))).json();
    const list = Array.isArray(index) ? index : index.files;
    await Promise.all(list.map(async (f) => {
      const rel = String(f.path).replace(/^\/+/, '');
      if (rel.split('/').some((c) => c === '..' || c === '.' || c === '')) throw new Error(`rootfs: bad path ${f.path}`);
      const app = /^etc\/apps\/([^/]+)\.toml$/.exec(rel);
      if (app) this.kernel.builtins.add(app[1]);
      const url = new URL(rel.split('/').map(encodeURIComponent).join('/'), this.rootfsUrl);
      const bytes = new Uint8Array(await (await fetchOk(url)).arrayBuffer());
      if (f.sha256) {
        const hash = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map((b) => b.toString(16).padStart(2, '0')).join('');
        if (hash !== f.sha256) throw new Error(`rootfs/${rel}: checksum mismatch (stale cache?)`);
      }
      this.vfs.writeFile(`/${rel}`, bytes);
    }));
  }

  async restore(store) {
    const files = await store.files();
    files.sort((a, b) => (a.path < b.path ? -1 : 1));
    for (const r of files) {
      // Only what a guest could have made under /home/user: a tampered record is skipped.
      if (typeof r.path !== 'string' || !isUnder(r.path, HOME) || r.path === HOME || normalize(r.path) !== r.path) continue;
      try {
        if (r.type === 'dir') this.vfs.mkdirp(r.path);
        else if (r.type === 'file' && r.data instanceof Uint8Array && r.data.length <= MAX_FILE) {
          this.vfs.writeFile(r.path, r.data, /^\d{1,25}$/.test(r.mtime) ? BigInt(r.mtime) : undefined);
        } else if (r.type === 'symlink' && typeof r.target === 'string' && !r.target.startsWith('/') && !r.target.includes('\0')) {
          this.vfs.symlink(r.path, r.target);
        }
      } catch (e) {
        console.warn(`restore ${r.path}: ${MESSAGES[e] ?? e}`);
      }
    }
    for (const a of await store.apps()) {
      try {
        this.kernel.install(a.wasm, parseManifest(a.toml));
      } catch (e) {
        console.warn(`restore app ${a.name}: ${e.message}`);
      }
    }
  }

  // ---------------------------------------------------------- persistence

  changed(path) {
    if (!this.store || !isUnder(path, HOME) || path === HOME) return;
    this.dirty.add(path);
    if (!this.saveTimer) this.saveTimer = setTimeout(() => this.save(), SAVE_DELAY_MS);
  }

  /** Writes the changed paths (with everything below changed directories) to IndexedDB. */
  save() {
    clearTimeout(this.saveTimer);
    this.saveTimer = 0;
    const gone = [];
    const put = new Map();
    const add = (path, n) => {
      if (n.type === 'file') put.set(path, { path, type: 'file', data: n.data.slice(0, n.size), mtime: String(n.mtime) });
      else if (n.type === 'symlink') put.set(path, { path, type: 'symlink', target: n.target, mtime: String(n.mtime) });
      else {
        put.set(path, { path, type: 'dir', mtime: String(n.mtime) });
        for (const [name, c] of n.children) add(`${path}/${name}`, c);
      }
    };
    for (const path of this.dirty) {
      const n = this.vfs.lookup(path);
      if (n) add(path, n);
      else gone.push(path);
    }
    this.dirty.clear();
    return this.#track(this.store.sync(gone, [...put.values()]));
  }

  /** Adds a write to `saving`, which settles once every write so far has. */
  #track(write) {
    const w = write.catch((e) => {
      warnSave(e);
      this.saveError = e;
    });
    this.saving = Promise.all([this.saving, w]);
    return this.saving;
  }

  /** The `flush` op: resolves once every change so far is committed to IndexedDB. */
  async flush() {
    if (this.dirty.size) this.save();
    await this.saving;
    const e = this.saveError;
    this.saveError = null;
    if (e) throw new Error(`saving failed: ${e.message ?? e}`);
    return null;
  }

  // ---------------------------------------------------------- display glue

  drain() {
    if (this.draining) {
      this.drainAgain = true;
      return;
    }
    this.draining = true;
    try {
      const d = this.display;
      do {
        this.drainAgain = false;
        for (const { id, bytes } of d.takeTtyInput()) {
          const t = this.ttys.get(id);
          if (t) this.kernel.ttyInput(t, bytes);
        }
        for (const { id, cols, rows } of d.takeTtyResize()) this.ttys.get(id)?.resize(cols, rows);
        for (const id of d.takeTtyClose()) {
          const t = this.ttys.get(id);
          if (t) this.kernel.ttyClose(t);
        }
        for (const { pid, sig } of d.takeKills()) this.kernel.kill(pid, sig);
        for (const name of d.takeShellEvents()) this.post({ event: 'shell', name });
        const wakes = d.takeWakes();
        if (wakes.length) {
          this.kernel.wake(wakes);
          this.scheduleRender(FRAME_MS);
        }
      } while (this.drainAgain);
    } catch (e) {
      if (!this.fatal) throw e;
    } finally {
      this.draining = false;
    }
  }

  scheduleRender(ms) {
    if (this.fatal) return;
    const at = performance.now() + ms;
    if (this.renderTimer && this.renderAt <= at) return;
    clearTimeout(this.renderTimer);
    this.renderAt = at;
    this.renderTimer = setTimeout(() => {
      this.renderTimer = 0;
      try {
        this.renderNow(false);
      } catch (e) {
        if (!this.fatal) throw e;
      }
    }, ms);
  }

  /** Sends a frame if something changed; at most one frame in flight. */
  renderNow(force) {
    if (!this.display || this.fatal) return;
    if (this.inFlight) {
      this.renderWanted = true;
      this.forceWanted ||= force;
      return;
    }
    const f = this.display.render(force);
    if (!f) {
      this.idleMs = Math.min(this.idleMs * 2, IDLE_MS);
      this.scheduleRender(this.idleMs);
      return;
    }
    this.idleMs = FRAME_MS;
    let buf = f.pixels.buffer;
    if (f.pixels.byteOffset !== 0 || f.pixels.byteLength !== buf.byteLength) buf = f.pixels.slice().buffer;
    this.inFlight = true;
    this.post({ event: 'frame', width: f.width, height: f.height, pixels: buf }, [buf]);
  }

  frameDone() {
    this.inFlight = false;
    if (this.renderWanted) {
      const force = this.forceWanted;
      this.renderWanted = this.forceWanted = false;
      this.renderNow(force);
    } else {
      this.scheduleRender(FRAME_MS);
    }
  }

  /** A terminal window running `argv` (empty: the login shell) on a new tty. */
  async terminal(title, argv) {
    const d = this.display;
    const id = d.createTerminal(title);
    const [cols, rows] = d.terminalSize(id) ?? [80, 24];
    const tty = new Tty({
      output: (bytes) => {
        if (this.traceTty) this.post({ event: 'tty', id, bytes: bytes.slice() });
        this.display.termOutput(id, bytes);
        this.scheduleRender(FRAME_MS);
      },
      hangup: () => {
        this.ttys.delete(id);
        this.display.termHangup(id);
        if (this.traceTty) this.post({ event: 'tty', id, hangup: true });
        this.scheduleRender(FRAME_MS);
      },
    }, cols, rows);
    this.ttys.set(id, tty);
    try {
      const pid = await this.kernel.spawnOnTty(argv, tty);
      return { id, pid };
    } catch (e) {
      this.ttys.delete(id);
      d.close(id);
      throw e;
    } finally {
      this.scheduleRender(FRAME_MS);
    }
  }

  // ---------------------------------------------------------- ops

  /**
   * One main-thread op (docs/WEB.md). Results are plain values (the JSON
   * the JNI surface returns, parsed); an ArrayBuffer result is transferred.
   */
  async op(op, a = {}) {
    if (op === 'init') return this.init(a);
    if (!this.initPromise) throw new Error('call init first');
    await this.initPromise;
    try {
      return await this.#op(op, a ?? {});
    } catch (e) {
      throw errorOf(e);
    }
  }

  async #op(op, a) {
    const d = this.display;
    const k = this.kernel;
    const input = (ev) => {
      d.input(ev);
      this.scheduleRender(0);
      return null;
    };
    switch (op) {
      case 'resize':
        d.setSurface(int(a.width), int(a.height), int(a.dpi));
        this.renderNow(true);
        return null;
      case 'setDesktopMode':
        d.setMode(a.desktop ? 'desktop' : 'phone');
        this.renderNow(true);
        return null;
      case 'isDesktopMode':
        return d.mode() === 'desktop';
      case 'touch':
        return input({ type: 'touch', action: int(a.action), pointer: int(a.pointer), x: num(a.x), y: num(a.y) });
      case 'mouse':
        return input({ type: 'mouse', action: int(a.action), button: int(a.button), x: num(a.x), y: num(a.y) });
      case 'scroll':
        return input({ type: 'scroll', dx: num(a.dx), dy: num(a.dy), x: num(a.x), y: num(a.y) });
      case 'key':
        return input({ type: 'key', code: String(a.code ?? ''), down: !!a.down, mods: int(a.mods) });
      case 'text':
        return input({ type: 'text', text: String(a.text ?? '') });
      case 'listWindows':
        return d.windows();
      case 'focusWindow':
        d.focus(int(a.id));
        this.scheduleRender(0);
        return null;
      case 'closeWindow':
        d.close(int(a.id));
        this.scheduleRender(0);
        return null;
      case 'listApps':
        return k.apps().map(manifestJson);
      case 'launch':
        return this.launch(String(a.app ?? ''));
      case 'openTerminal':
        try {
          return (await this.terminal('Terminal', [])).id;
        } catch (e) {
          return typeof e === 'number' ? -e : -E.IO;
        }
      case 'listProcesses':
        return k.processes();
      case 'kill':
        k.kill(int(a.pid), SIGKILL);
        return null;
      case 'inspectPackage':
        try {
          return { manifest: manifestJson(await k.inspectPackage(toBytes(a.bytes))) };
        } catch (e) {
          return { error: e.message ?? String(e) };
        }
      case 'installPackage':
        try {
          k.install(toBytes(a.bytes), manifestFrom(JSON.parse(String(a.manifestJson))));
          return { ok: true };
        } catch (e) {
          return { error: e instanceof SyntaxError ? `bad manifest: ${e.message}` : (e.message ?? String(e)) };
        }
      case 'uninstall':
        try {
          k.uninstall(String(a.app ?? ''));
          return true;
        } catch (e) {
          console.warn(`uninstall ${a.app}: ${e.message}`);
          return false;
        }
      case 'fsList': return this.fsList(a.path);
      case 'fsRead': return this.fsRead(a.path);
      case 'fsWrite': return this.fsWrite(a.path, toBytes(a.bytes));
      case 'fsMkdir': return this.fsMkdir(a.path);
      case 'fsRename': return this.fsRename(a.from, a.to);
      case 'fsDelete': return this.fsDelete(a.path);
      case 'flush': return this.flush();
      default:
        throw new Error(`unknown op ${JSON.stringify(op)}`);
    }
  }

  /** gui: its pid; cli/tui: a terminal running it, and its pid; < 0 = -errno. */
  async launch(app) {
    const m = this.kernel.apps().find((x) => x.name === app);
    if (!m) return -E.NOENT;
    try {
      if (m.kind === 'gui') return await this.kernel.launch(app, []);
      // The module path: a bare name would need a /bin command link of that name.
      return (await this.terminal(m.title, [`/bin/${app}.wasm`])).pid;
    } catch (e) {
      return typeof e === 'number' ? -e : -E.IO;
    } finally {
      this.scheduleRender(FRAME_MS);
    }
  }

  // ---------------------------------------------------------- files page (inside /home/user only)

  /** The node a path leads to (symlinks followed, staying inside /home/user). */
  #follow(p) {
    const real = this.vfs.resolve(this.#lexical(p));
    if (!isUnder(real, HOME)) throw E.NOTCAPABLE;
    const n = this.vfs.lookup(real);
    if (!n) throw E.NOENT;
    return { n, real };
  }

  /** The directory entry a path names (its last component not followed). */
  #entry(p) {
    const lexical = this.#lexical(p);
    if (lexical === HOME) throw E.INVAL;
    const i = lexical.lastIndexOf('/');
    const parent = this.vfs.resolve(lexical.slice(0, i) || '/');
    const name = lexical.slice(i + 1);
    const path = `${parent}/${name}`;
    if (!isUnder(path, HOME) || path === HOME) throw E.NOTCAPABLE;
    const dir = this.vfs.lookup(parent);
    if (dir?.type !== 'dir') throw E.NOENT;
    return { dir, name, path, node: dir.children.get(name) };
  }

  #lexical(p) {
    if (typeof p !== 'string' || !p.startsWith('/')) throw new Error('paths must be absolute');
    const lexical = normalize(p);
    if (!isUnder(lexical, HOME)) throw new Error(`${p} is outside ${HOME}`);
    return lexical;
  }

  fsList(p) {
    const { n, real } = this.#follow(p);
    if (n.type !== 'dir') throw E.NOTDIR;
    return [...n.children].map(([name, c]) => {
      let dir = c.type === 'dir';
      if (c.type === 'symlink') {
        try {
          dir = this.vfs.lookup(this.vfs.resolve(`${real}/${name}`))?.type === 'dir';
        } catch {}
      }
      return { name, dir, link: c.type === 'symlink', size: c.type === 'file' ? c.size : 0, mtime: Number(c.mtime / 1000000n) };
    });
  }

  fsRead(p) {
    const { n } = this.#follow(p);
    if (n.type !== 'file') throw E.ISDIR;
    return n.data.slice(0, n.size).buffer;
  }

  fsWrite(p, bytes) {
    const e = this.#entry(p);
    if (e.node?.type === 'dir') throw E.ISDIR;
    if (e.node?.type === 'file') {
      this.vfs.truncate(e.node, 0);
      this.vfs.write(e.node, 0, bytes);
    } else {
      if (e.node) this.vfs.unlink(e.dir, e.name);
      const n = new Node('file');
      n.data = bytes;
      n.size = bytes.length;
      this.vfs.link(e.dir, e.name, n);
    }
    return null;
  }

  fsMkdir(p) {
    const e = this.#entry(p);
    if (e.node) throw E.EXIST;
    this.vfs.link(e.dir, e.name, new Node('dir'));
    return null;
  }

  fsRename(from, to) {
    const s = this.#entry(from);
    const d = this.#entry(to);
    if (!s.node) throw E.NOENT;
    if (d.node) throw E.EXIST;
    if (isUnder(d.path, s.path)) throw E.INVAL;
    const n = s.node;
    this.vfs.unlink(s.dir, s.name);
    n.nlink++;
    this.vfs.link(d.dir, d.name, n);
    return null;
  }

  fsDelete(p) {
    const e = this.#entry(p);
    if (!e.node) throw E.NOENT;
    this.vfs.unlink(e.dir, e.name);
    return null;
  }
}

async function openStore() {
  try {
    return await Store.open();
  } catch (e) {
    console.warn(`files will not be kept: ${e?.message ?? e}`);
    return null;
  }
}

function warnSave(e) {
  console.warn(`could not save: ${e?.message ?? e}`);
}

async function fetchOk(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  return res;
}
