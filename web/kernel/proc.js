// The kernel proper: modules, the process table, spawn/exit/signals, the
// lnx_proc, lnx_tty and lnx_gfx calls, and the guest call channel.
// Port of crates/core/src/kernel.rs and abi.rs to a worker that never
// blocks: guests block in their own workers (guest.js) instead.

import { CHANNEL_BYTES, CHUNK, E, HEADER, KILL, LEN, RET, SIGHUP, SIGINT, STATE, TOTAL, VALS } from './abi.js';
import {
  checkModule, defaultManifest, intersect, limitModule, manifestJson, modeFor, parseManifest,
  toToml, unknownModule, validated, validName, view,
} from './manifest.js';
import { absolute, rwAllowed } from './paths.js';
import { Pipe } from './pipe.js';
import { BLOCK, closeFile, readStdio, wasiOps, writeStdio } from './wasi.js';

const MAX_PROCS = 512;
const MAX_MODULE = 64 << 20;
const MAX_HANDLES = 1024;
const HOST_EXITS_KEPT = 64;
/** A killed guest that makes no call for this long is terminated. */
const KILL_GRACE_MS = 1000;
const FILE_READ = 1, FILE_WRITE = 2, FILE_CREATE = 4, FILE_TRUNC = 8, FILE_APPEND = 16;
const enc = new TextEncoder();
/** This kernel's build (scripts/web build writes build.js; 'dev' without it). guest.js checks it. */
const BUILD = import('./build.js').then((m) => m.BUILD, () => 'dev');

/**
 * @typedef {import('./wasi.js').Stdio} Stdio
 * @typedef {import('./manifest.js').Grants} Grants
 * @typedef {import('./manifest.js').Manifest} Manifest
 * @typedef {import('./tty.js').Tty} Tty
 * @typedef {{postMessage(m: any, t?: Transferable[]): void, terminate(): void,
 *   onmessage: ((e: {data: any}) => void) | null, onerror: ((e: any) => void) | null}} WorkerLike
 */

class Proc {
  constructor(pid, ppid, name, grants, cwd, stdio, ctty, newSession) {
    this.pid = pid;
    this.ppid = ppid;
    this.name = name;
    /** @type {Grants} */
    this.grants = grants;
    this.cwd = cwd;
    /** fd 0-2 as started (lnx_tty and poll_oneoff look here, like ProcCtx.stdio). @type {Stdio[]} */
    this.stdio = stdio;
    /** @type {Tty|null} the terminal of its session */
    this.ctty = ctty;
    this.newSession = newSession;
    /** @type {Map<number, import('./wasi.js').Fd>} */
    this.fds = new Map();
    /** @type {Map<number, {t: 'r'|'w', pipe: Pipe}>} */
    this.handles = new Map();
    this.nextHandle = 1;
    /** null while running; the exit status once exited (a zombie until waited for). */
    this.status = null;
    this.orphan = false;
    this.sig = 0;
    this.inTable = false;
    this.dead = false;
    /** @type {WorkerLike|null} */
    this.worker = null;
    /** @type {Int32Array} */
    this.ch = null;
    /** @type {Uint8Array} */
    this.chData = null;
    /** The blocked call's attempt, retried on every change. */
    this.pending = null;
    /** poll_event waits are retried only on a wake or their timeout. */
    this.pendingPoll = false;
    this.woken = false;
    /** Answer bytes not yet sent (more than one chunk). */
    this.rest = null;
    this.killTimer = 0;
    /** The deadline of its current poll_oneoff or poll_event (one at a time). */
    this.pollTimer = 0;
    this.onReady = null;
    this.onFail = null;
    this.startMsg = null;
  }
}

/** Takes another reference to a stdio stream (for a child). */
function cloneStdio(s) {
  if (s.t === 'r') s.pipe.readers++;
  else if (s.t === 'w') s.pipe.writers++;
  else if (s.t === 'file') s.f.refs++;
  else if (s.t === 'log') return { t: 'log', tag: s.tag, buf: '' };
  return s;
}

function releaseStdio(s) {
  if (s.t === 'r') s.pipe.readers = Math.max(0, s.pipe.readers - 1);
  else if (s.t === 'w') s.pipe.writers = Math.max(0, s.pipe.writers - 1);
  else if (s.t === 'file') closeFile(s.f);
  else if (s.t === 'log' && s.buf) console.log(`[${s.tag}] ${s.buf}`);
}

function releaseHandle(h) {
  if (h.t === 'r') h.pipe.readers = Math.max(0, h.pipe.readers - 1);
  else h.pipe.writers = Math.max(0, h.pipe.writers - 1);
}

function procName(argv, module) {
  const first = argv[0] ?? module;
  const base = first.slice(first.lastIndexOf('/') + 1);
  const name = [...base].slice(0, 64).map((c) => (/[\s\p{Cc}]/u.test(c) ? '?' : c)).join('');
  return name || '?';
}

/** Host-started processes start in /home/user when they can see it. */
function defaultCwd(g) {
  if (modeFor(g, '/home/user') !== null) return '/home/user';
  return view(g)[0]?.path ?? '/';
}

function defaultEnv(cwd, tty) {
  const env = [['PATH', '/bin'], ['HOME', '/home/user'], ['PWD', cwd]];
  if (tty) env.push(['TERM', 'xterm-256color']);
  return env;
}

export class Kernel {
  /**
   * @param {{vfs: import('./vfs.js').Vfs, display: any, newWorker: (name: string) => WorkerLike,
   *   onInstall?: (name: string, wasm: Uint8Array, toml: string) => void, onUninstall?: (name: string) => void,
   *   onStale?: () => void}} o
   *   onStale: a guest worker runs another build's guest.js (the page outlived a deploy).
   */
  constructor(o) {
    this.vfs = o.vfs;
    /** The display (display.js API); its take*() queues are drained by the caller. */
    this.display = o.display;
    this.newWorker = o.newWorker;
    this.onInstall = o.onInstall ?? (() => {});
    this.onUninstall = o.onUninstall ?? (() => {});
    this.onStale = o.onStale ?? (() => {});
    /** @type {Promise<string>} sent in every start message */
    this.build = BUILD;
    /** @type {Map<number, Proc>} the process table (pids only grow, so it is in pid order) */
    this.procs = new Map();
    this.nextPid = 1;
    this.starting = 0;
    /** @type {Set<Proc>} */
    this.blocked = new Set();
    this.kickQueued = false;
    /** Compiled modules by file node. */
    this.modules = new WeakMap();
    /** Whether WebAssembly.Module objects can be posted to workers (else bytes are sent). */
    this.cloneModules = true;
    /** Exit statuses of host-started processes, for waitExit. */
    this.hostExits = new Map();
    this.exitWaiters = new Map();
    /** Names of the bundled apps (rootfs etc/apps/*.toml): never replaced by install. */
    this.builtins = new Set();
  }

  // ---------------------------------------------------------- modules

  /** The compiled module for the file `node`, cached per node and content version. */
  module(node) {
    const hit = this.modules.get(node);
    if (hit && hit.version === node.version) return hit.promise;
    const bytes = node.data.subarray(0, node.size);
    const promise = (async () => {
      let info;
      try {
        info = checkModule(bytes);
      } catch (e) {
        console.info(`not runnable: ${e.message}`);
        throw E.NOEXEC;
      }
      const limited = limitModule(bytes, info);
      if (!limited) throw E.NOEXEC;
      try {
        return await WebAssembly.compile(limited);
      } catch (e) {
        console.warn(`compile failed: ${e.message}`);
        throw E.NOEXEC;
      }
    })();
    promise.catch(() => {});
    this.modules.set(node, { version: node.version, promise });
    return promise;
  }

  /** Compiles every installed app, so no first run waits for the compiler. */
  async warm() {
    for (const m of this.apps()) {
      const n = this.vfs.lookup(`/bin/${m.name}.wasm`);
      if (n?.type === 'file') await this.module(n).catch(() => {});
    }
  }

  // ---------------------------------------------------------- manifests and apps

  /** @returns {Manifest} or throws Error(message) */
  loadManifest(name) {
    if (!validName(name)) throw new Error(`invalid app name ${JSON.stringify(name)}`);
    const n = this.vfs.lookup(`/etc/apps/${name}.toml`);
    if (n?.type !== 'file') throw new Error(`${name}: not installed`);
    const m = parseManifest(new TextDecoder().decode(n.data.subarray(0, n.size)));
    if (m.name !== name) throw new Error(`${name}.toml names app ${JSON.stringify(m.name)}`);
    return m;
  }

  /** Grants of the app whose module is `module` (rule 3 if there is none). */
  moduleGrants(module) {
    const m = /^\/bin\/(.+)\.wasm$/.exec(module);
    if (m) {
      try {
        return this.loadManifest(m[1]).grants;
      } catch {}
    }
    return unknownModule();
  }

  /** @returns {Manifest[]} sorted by name */
  apps() {
    const dir = this.vfs.lookup('/etc/apps');
    if (dir?.type !== 'dir') return [];
    const apps = [];
    for (const file of dir.children.keys()) {
      if (!file.endsWith('.toml')) continue;
      try {
        apps.push(this.loadManifest(file.slice(0, -5)));
      } catch (e) {
        console.warn(`skipping app: ${e.message}`);
      }
    }
    return apps.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  }

  linkCommand(cmd, app) {
    const bin = this.vfs.lookup('/bin');
    const target = `${app}.wasm`;
    const old = bin.children.get(cmd);
    if (old?.type === 'symlink') {
      if (old.target === target) return;
      this.vfs.unlink(bin, cmd);
    } else if (old) {
      console.warn(`/bin/${cmd} is not a symlink; not replacing it`);
      return;
    }
    this.vfs.symlink(`/bin/${cmd}`, target);
  }

  linkAllCommands() {
    this.vfs.mkdirp('/bin');
    for (const m of this.apps()) for (const c of m.commands) this.linkCommand(c, m.name);
  }

  /** @returns {Promise<Manifest>} or throws Error(message) */
  async inspectPackage(wasm) {
    const info = checkModule(wasm);
    if (info.manifest) {
      if ('err' in info.manifest) throw new Error(info.manifest.err);
      return info.manifest.ok;
    }
    return defaultManifest(wasm, info.importsGfx);
  }

  /** Installs (or replaces) an app. Throws Error(message). */
  install(wasm, manifest) {
    checkModule(wasm);
    const m = validated(manifest);
    if (this.builtins.has(m.name)) throw new Error(`${m.name} is a built-in app`);
    for (const other of this.apps()) {
      if (other.name === m.name) continue;
      const c = m.commands.find((x) => other.commands.includes(x));
      if (c !== undefined) throw new Error(`command ${JSON.stringify(c)} already belongs to ${other.name}`);
    }
    const bin = this.vfs.mkdirp('/bin');
    for (const c of m.commands) {
      const n = bin.children.get(c);
      if (n && n.type !== 'symlink') throw new Error(`/bin/${c} exists and is not a command link`);
    }
    let old = null;
    try {
      old = this.loadManifest(m.name);
    } catch {}
    const text = toToml(m);
    this.vfs.writeFile(`/bin/${m.name}.wasm`, wasm.slice());
    this.vfs.writeFile(`/etc/apps/${m.name}.toml`, enc.encode(text));
    for (const c of old?.commands ?? []) {
      if (m.commands.includes(c)) continue;
      const n = bin.children.get(c);
      if (n?.type === 'symlink' && n.target === `${m.name}.wasm`) this.vfs.unlink(bin, c);
    }
    for (const c of m.commands) this.linkCommand(c, m.name);
    this.onInstall(m.name, wasm, text);
  }

  /** Throws Error(message). */
  uninstall(app) {
    if (!validName(app)) throw new Error(`invalid app name ${JSON.stringify(app)}`);
    const bin = this.vfs.lookup('/bin');
    const apps = this.vfs.lookup('/etc/apps');
    const module = bin?.children.get(`${app}.wasm`);
    const manifest = apps?.children.get(`${app}.toml`);
    if (!module && !manifest) throw new Error(`${app} is not installed`);
    for (const [name, n] of [...bin.children]) {
      if (n.type === 'symlink' && n.target === `${app}.wasm`) this.vfs.unlink(bin, name);
    }
    if (module) this.vfs.unlink(bin, `${app}.wasm`);
    if (manifest) this.vfs.unlink(apps, `${app}.toml`);
    this.onUninstall(app);
  }

  // ---------------------------------------------------------- spawning

  /** Starts an installed app with its own grants; stdout/stderr go to the console. */
  launch(app, args = []) {
    let m;
    try {
      m = this.loadManifest(app);
    } catch {
      return Promise.reject(E.NOENT);
    }
    let module;
    try {
      module = this.vfs.resolve(`/bin/${app}.wasm`);
    } catch (e) {
      return Promise.reject(e);
    }
    const cwd = defaultCwd(m.grants);
    return this.spawn({
      ppid: 0, module, argv: [app, ...args], env: defaultEnv(cwd, false), cwd, grants: m.grants,
      stdio: [{ t: 'null' }, { t: 'log', tag: app, buf: '' }, { t: 'log', tag: app, buf: '' }],
      ctty: null, newSession: false,
    });
  }

  /**
   * Starts `argv` (default /bin/sh -l; a bare name means /bin/<name>) as
   * the leader of a new session on the terminal `tty`.
   * @returns {Promise<number>} the pid
   */
  spawnOnTty(argv, tty) {
    if (!argv.length) argv = ['/bin/sh', '-l'];
    const path = argv[0].includes('/') ? absolute('/home/user', argv[0]) : `/bin/${argv[0]}`;
    let module;
    try {
      module = this.vfs.resolve(path);
    } catch (e) {
      return Promise.reject(e);
    }
    const grants = this.moduleGrants(module);
    const cwd = defaultCwd(grants);
    const s = { t: 'tty', tty };
    return this.spawn({
      ppid: 0, module, argv, env: defaultEnv(cwd, true), cwd, grants,
      stdio: [s, s, s], ctty: tty, newSession: true,
    });
  }

  /** lnx_proc.spawn: resolve and check everything in the caller's view. */
  spawnChild(parent, req) {
    const pg = parent.grants;
    if (!pg.proc) throw E.PERM;
    let cwd = req.cwd === '' ? parent.cwd : absolute(parent.cwd, req.cwd);
    // Check the path as written first, so invisible paths reveal nothing.
    const lexical = absolute(cwd, req.path);
    if (modeFor(pg, lexical) === null) throw E.NOTCAPABLE;
    const module = this.vfs.resolve(lexical);
    if (modeFor(pg, module) === null) throw E.NOTCAPABLE;
    const grants = intersect(this.moduleGrants(module), pg);
    if (view(grants).length === 0) {
      cwd = '/';
    } else {
      if (modeFor(grants, cwd) === null) throw E.NOTCAPABLE;
      const real = this.vfs.resolve(cwd);
      if (modeFor(grants, real) === null) throw E.NOTCAPABLE;
      if (this.vfs.lookup(real)?.type !== 'dir') throw E.NOENT;
    }
    const stdio = [];
    try {
      req.stdio.forEach((s, i) => {
        if (s.kind === 0) stdio.push(cloneStdio(parent.stdio[i]));
        else if (s.kind === 2) stdio.push({ t: 'null' });
        else if (s.kind === 1) {
          const h = parent.handles.get(s.handle);
          if (!h) throw E.BADF;
          if (h.t !== (i === 0 ? 'r' : 'w')) throw E.INVAL;
          stdio.push(cloneStdio({ t: h.t, pipe: h.pipe }));
        } else {
          stdio.push(this.openStdioFile(grants, cwd, s.path, s.flags));
        }
      });
    } catch (e) {
      stdio.forEach(releaseStdio);
      throw e;
    }
    const env = req.env.filter(([key]) => key !== 'PWD');
    env.push(['PWD', cwd]);
    const argv = req.argv.length ? req.argv : [req.path];
    return this.spawn({ ppid: parent.pid, module, argv, env, cwd, grants, stdio, ctty: parent.ctty, newSession: false });
  }

  /** LNX_STDIO_FILE: opened inside the child's sandbox, relative to its cwd. */
  openStdioFile(g, cwd, path, flags) {
    const read = !!(flags & FILE_READ);
    const write = !!(flags & (FILE_WRITE | FILE_CREATE | FILE_TRUNC | FILE_APPEND));
    if (flags & ~31 || !(read || write)) throw E.INVAL;
    const allowed = (p) => {
      const m = modeFor(g, p);
      return m !== null && (!write || m === 'rw');
    };
    const lexical = absolute(cwd, path);
    if (!allowed(lexical)) throw E.NOTCAPABLE;
    const real = this.vfs.resolve(lexical, !!(flags & FILE_CREATE));
    if (!allowed(real) || (write && !rwAllowed(real))) throw E.NOTCAPABLE;
    let n = this.vfs.lookup(real);
    if (!n) {
      if (!(flags & FILE_CREATE)) throw E.NOENT;
      const i = real.lastIndexOf('/');
      const dir = this.vfs.lookup(real.slice(0, i) || '/');
      if (dir?.type !== 'dir') throw E.NOENT;
      n = this.vfs.writeFile(real, new Uint8Array(0));
    }
    if (n.type !== 'file') throw E.INVAL;
    if (flags & FILE_TRUNC) this.vfs.truncate(n, 0);
    return { t: 'file', f: { node: n, pos: 0, read, write, append: !!(flags & FILE_APPEND), refs: 1 } };
  }

  /** The preopens of a process with `grants` (fd 3 on), like wasi_ctx. */
  preopens(grants, pid) {
    const fds = [];
    for (const { path, mode } of view(grants)) {
      let real;
      try {
        real = this.vfs.resolve(path);
      } catch {
        continue;
      }
      // A guest-made symlink can point a granted directory anywhere: what it
      // leads to must be granted too.
      const target = modeFor(grants, real);
      if (target === null) {
        console.warn(`pid ${pid}: granted ${path} leads to ${real}, outside the grants`);
        continue;
      }
      const node = this.vfs.lookup(real);
      if (node?.type !== 'dir') continue;
      const rw = mode === 'rw' && target === 'rw' && rwAllowed(real);
      fds.push({ k: 'dir', node, rw, preopen: path });
    }
    return fds;
  }

  /**
   * Starts a process. Takes ownership of `req.stdio` (released on failure).
   * @returns {Promise<number>} the pid, once the guest is instantiated
   */
  async spawn(req) {
    let p = null;
    this.starting++;
    try {
      const node = this.vfs.lookup(req.module);
      if (node?.type !== 'file' || node.size > MAX_MODULE) throw E.NOEXEC;
      const module = await this.module(node);
      if (this.procs.size + this.starting > MAX_PROCS) throw E.AGAIN;
      const pid = this.nextPid++;
      p = new Proc(pid, req.ppid, procName(req.argv, req.module), req.grants, req.cwd, req.stdio, req.ctty, req.newSession);
      p.fds.set(0, { k: 'stdio', slot: 0 });
      p.fds.set(1, { k: 'stdio', slot: 1 });
      p.fds.set(2, { k: 'stdio', slot: 2 });
      this.preopens(req.grants, pid).forEach((e, i) => p.fds.set(3 + i, e));
      return await this.startGuest(p, module, node, req.argv, req.env, await this.build);
    } catch (e) {
      if (p) this.discard(p);
      else req.stdio.forEach(releaseStdio);
      throw typeof e === 'number' ? e : E.NOEXEC;
    } finally {
      this.starting--;
    }
  }

  startGuest(p, module, node, argv, env, build) {
    return new Promise((resolve, reject) => {
      const sab = new SharedArrayBuffer(CHANNEL_BYTES);
      p.ch = new Int32Array(sab, 0, HEADER / 4);
      p.chData = new Uint8Array(sab, HEADER, CHUNK);
      p.onReady = resolve;
      p.onFail = reject;
      const w = this.newWorker(`pid ${p.pid} ${p.name}`);
      p.worker = w;
      w.onmessage = (e) => this.onGuest(p, e.data, node);
      w.onerror = (e) => {
        e?.preventDefault?.();
        this.guestFailed(p, e?.message ?? 'worker error');
      };
      const start = { t: 'start', build, sab, pid: p.pid, argv, env: env.map(([k, v]) => `${k}=${v}`), gfx: p.grants.gfx };
      p.startMsg = start;
      if (this.cloneModules) {
        try {
          w.postMessage({ ...start, module });
          return;
        } catch {
          this.cloneModules = false; // DataCloneError: this browser cannot post modules
        }
      }
      w.postMessage({ ...start, bytes: this.moduleBytes(node) });
    });
  }

  /** The bytes a guest compiles itself when modules cannot be posted (never without the limits). */
  moduleBytes(node) {
    const bytes = node.data.slice(0, node.size);
    let limited;
    try {
      limited = limitModule(bytes, checkModule(bytes));
    } catch {
      limited = null;
    }
    if (!limited) throw E.NOEXEC;
    return limited;
  }

  guestFailed(p, message) {
    if (!p.inTable) {
      console.warn(`pid ${p.pid}: cannot start: ${message}`);
      this.discard(p);
      p.onFail?.(E.NOEXEC);
    } else {
      console.warn(`pid ${p.pid}: ${message}`);
      this.finish(p, p.sig ? 128 + p.sig : 128 + 6);
    }
  }

  /** A process that never started: drop everything it holds. */
  discard(p) {
    if (p.dead) return;
    p.dead = true;
    p.worker?.terminate();
    p.stdio.forEach(releaseStdio);
    for (const e of p.fds.values()) if (e.k === 'file') closeFile(e.f);
    p.fds.clear();
  }

  onGuest(p, m, node) {
    if (p.dead) return;
    switch (m.t) {
      case 'ready': {
        // In the table from now on, like Rust's insert after instantiate.
        const parent = this.procs.get(p.ppid);
        if (p.ppid !== 0 && (!parent || parent.status !== null)) p.orphan = true;
        this.procs.set(p.pid, p);
        p.inTable = true;
        if (p.ctty) {
          p.ctty.procs++;
          if (p.newSession) {
            p.ctty.leader = p.pid;
            p.ctty.fg = p.pid;
          }
        }
        this.respond(p, 0);
        p.onReady(p.pid);
        break;
      }
      case 'call':
        this.serve(p, m.op, m.a, m.d);
        break;
      case 'more':
        this.respond(p, { data: p.rest ?? new Uint8Array(0) });
        break;
      case 'exit': {
        let status;
        if (m.killed) status = 128 + (p.sig || 9);
        else if (m.trap !== undefined) {
          if (!p.sig) console.warn(`pid ${p.pid} (${p.name}): ${m.trap}`);
          status = p.sig ? 128 + p.sig : 128 + 6; // a trap is an abort
        } else status = m.code & 0xff;
        this.finish(p, status);
        break;
      }
      case 'fail':
        this.guestFailed(p, m.error);
        break;
      case 'stale':
        // guest.js and this kernel are different builds: their protocols may differ.
        this.onStale();
        this.guestFailed(p, 'guest.js is from another build');
        break;
      case 'nobytes':
        // The module arrived as an unusable clone (messageerror): send bytes from now on.
        this.cloneModules = false;
        try {
          p.worker.postMessage({ ...p.startMsg, bytes: this.moduleBytes(node) });
        } catch {
          this.guestFailed(p, 'the program changed while starting');
        }
        break;
    }
  }

  // ---------------------------------------------------------- calls

  serve(p, op, a, d) {
    const h = HANDLERS[op];
    let r;
    try {
      r = h ? h(this, p, a, d) : E.NOSYS;
    } catch (e) {
      r = errnoOf(e);
    }
    this.settle(p, r);
  }

  settle(p, r) {
    if (p.dead) return;
    if (typeof r === 'function') {
      const attempt = r;
      try {
        r = attempt();
      } catch (e) {
        r = errnoOf(e);
      }
      if (r === BLOCK) {
        p.pending = attempt;
        this.blocked.add(p);
        return;
      }
    }
    if (r instanceof Promise) {
      r.then((v) => this.settle(p, v), (e) => this.settle(p, errnoOf(e)));
      return;
    }
    this.respond(p, r);
    this.kick();
  }

  /** Writes an answer into the channel and wakes the guest. */
  respond(p, r) {
    if (p.dead) return;
    if (typeof r === 'number') r = { ret: r };
    const ch = p.ch;
    ch[RET] = r.ret ?? 0;
    if (r.vals) r.vals.forEach((v, i) => (ch[VALS + i] = v));
    const data = r.data;
    const total = data ? data.length : 0;
    const n = Math.min(total, CHUNK);
    if (n) p.chData.set(data.subarray(0, n));
    p.rest = total > n ? data.subarray(n) : null;
    ch[LEN] = n;
    ch[TOTAL] = total;
    Atomics.store(ch, STATE, 1);
    Atomics.notify(ch, STATE);
  }

  /** Something changed: retry blocked calls (soon, once). */
  kick() {
    if (this.kickQueued || this.blocked.size === 0) return;
    this.kickQueued = true;
    queueMicrotask(() => {
      this.kickQueued = false;
      for (const p of [...this.blocked]) {
        if (!p.pending || p.dead) {
          this.blocked.delete(p);
          continue;
        }
        if (p.pendingPoll && !p.woken) continue;
        p.woken = false;
        let r;
        try {
          r = p.pending();
        } catch (e) {
          r = errnoOf(e);
        }
        if (r === BLOCK) continue;
        p.pending = null;
        p.pendingPoll = false;
        this.blocked.delete(p);
        this.settle(p, r);
      }
    });
  }

  /** Retries `p`'s blocked call after `ms` (deadlines of poll_oneoff and poll_event). */
  timer(p, ms) {
    // One per process: a guest polling in a loop must not pile up timers.
    clearTimeout(p.pollTimer);
    if (!(ms < 2 ** 31 - 1)) return; // never, in practice (setTimeout would fire at once)
    p.pollTimer = setTimeout(() => {
      p.woken = true;
      this.kick();
    }, Math.max(0, ms));
  }

  /** Guests blocked in poll_event for these owners re-poll. */
  wake(owners) {
    for (const pid of owners) {
      const p = this.procs.get(pid);
      if (p) p.woken = true;
    }
    this.kick();
  }

  // ---------------------------------------------------------- exits and signals

  /** The guest is gone (exited, trapped, or terminated): close everything, then exit. */
  finish(p, status) {
    if (p.dead) return;
    p.dead = true;
    clearTimeout(p.killTimer);
    clearTimeout(p.pollTimer);
    p.worker?.terminate();
    p.pending = null;
    this.blocked.delete(p);
    // Close its pipe ends and files before anyone can see it exit.
    p.stdio.forEach(releaseStdio);
    for (const h of p.handles.values()) releaseHandle(h);
    p.handles.clear();
    for (const e of p.fds.values()) if (e.k === 'file') closeFile(e.f);
    p.fds.clear();
    if (p.inTable) this.exited(p, status);
    this.kick();
  }

  exited(p, status) {
    const pid = p.pid;
    if (p.grants.gfx) this.display?.processExited(pid);
    for (const c of [...this.procs.values()]) {
      if (c.ppid !== pid) continue;
      if (c.status !== null) this.procs.delete(c.pid);
      else c.orphan = true;
    }
    const host = p.ppid === 0;
    p.status = status;
    if (p.orphan || host) this.procs.delete(pid);
    if (host) {
      this.hostExits.set(pid, status);
      if (this.hostExits.size > HOST_EXITS_KEPT) this.hostExits.delete(this.hostExits.keys().next().value);
      for (const f of this.exitWaiters.get(pid) ?? []) f(status);
      this.exitWaiters.delete(pid);
    }
    const tty = p.ctty;
    if (tty) {
      tty.procs = Math.max(0, tty.procs - 1);
      if (tty.fg === pid) {
        tty.fg = tty.leader;
        tty.setRaw(false);
      }
      if (tty.procs === 0) {
        if (!tty.hungUp) {
          tty.hungUp = true;
          tty.sink.hangup();
        }
      } else if (tty.leader === pid) {
        // The session ends with its leader.
        for (const q of this.procs.values()) if (q.status === null && q.ctty === tty) this.signal(q, SIGHUP);
      }
    }
  }

  /** Kill = flag in the channel + wake its blocked call; terminate it if it does not notice. */
  signal(p, sig) {
    if (sig === 0 || sig > 64 || p.sig || p.dead) return;
    p.sig = sig;
    if (p.ch) {
      Atomics.store(p.ch, KILL, sig);
      Atomics.notify(p.ch, STATE);
      Atomics.notify(p.ch, KILL);
    }
    p.pending = null;
    p.pendingPoll = false;
    this.blocked.delete(p);
    p.killTimer = setTimeout(() => this.finish(p, 128 + p.sig), KILL_GRACE_MS);
  }

  isDescendant(pid, ancestor) {
    let cur = pid;
    for (let e = this.procs.get(cur); e; e = this.procs.get(cur)) {
      if (e.ppid === ancestor) return true;
      if (e.ppid <= 0 || e.ppid >= cur) return false;
      cur = e.ppid;
    }
    return false;
  }

  /** `pid` and all its descendants. */
  kill(pid, sig) {
    const targets = [...this.procs.values()].filter((e) => e.status === null && (e.pid === pid || this.isDescendant(e.pid, pid)));
    for (const p of targets) this.signal(p, sig);
  }

  /** Waits for a host-started process to exit; its status (0-255, or 128 + signal). */
  waitExit(pid) {
    if (this.hostExits.has(pid)) return Promise.resolve(this.hostExits.get(pid));
    const p = this.procs.get(pid);
    if (p?.status !== null && p?.status !== undefined) return Promise.resolve(p.status);
    return new Promise((resolve) => {
      if (!this.exitWaiters.has(pid)) this.exitWaiters.set(pid, []);
      this.exitWaiters.get(pid).push(resolve);
    });
  }

  /** @returns {{pid: number, ppid: number, name: string, state: 'running'|'zombie'}[]} */
  processes() {
    return [...this.procs.values()].map((p) => ({ pid: p.pid, ppid: p.ppid, name: p.name, state: p.status === null ? 'running' : 'zombie' }));
  }

  // ---------------------------------------------------------- terminals (the TtyPort side)

  /** Typed input; ^C signals the foreground process tree. */
  ttyInput(tty, bytes) {
    const pid = tty.type(bytes);
    // No process groups: the foreground process and its descendants.
    if (pid) this.kill(pid, SIGINT);
    this.kick();
  }

  /** The window closed: hang up the session. */
  ttyClose(tty) {
    tty.closed = true;
    const hangup = tty.procs === 0 && !tty.hungUp;
    if (hangup) tty.hungUp = true;
    for (const q of [...this.procs.values()]) if (q.status === null && q.ctty === tty) this.signal(q, SIGHUP);
    if (hangup) tty.sink.hangup();
    this.kick();
  }
}

function errnoOf(e) {
  if (typeof e === 'number') return e;
  console.error(e);
  return E.IO;
}

const ttyOf = (p, fd) => {
  const s = p.stdio[fd];
  if (s?.t !== 'tty') throw E.NOTTY;
  return s.tty;
};

/** Answers -errno from the display as an errno, anything else as success. */
const dret = (r) => (typeof r === 'number' && r < 0 ? -r : 0);

function gfx(p) {
  if (!p.grants.gfx) throw E.PERM;
}

const lnxOps = {
  // ---------------------------------------------------------- lnx_proc
  spawn(k, p, [req]) {
    return k.spawnChild(p, req).then((pid) => ({ vals: [pid] }));
  },

  wait(k, p, [pid, flags]) {
    return () => {
      let any = false;
      for (const c of k.procs.values()) {
        if (c.ppid !== p.pid || c.orphan || (pid !== -1 && c.pid !== pid)) continue;
        any = true;
        if (c.status !== null) {
          k.procs.delete(c.pid);
          return { vals: [c.pid, c.status] };
        }
      }
      if (!any) return E.CHILD;
      if (flags & 1) return E.AGAIN;
      return BLOCK;
    };
  },

  kill(k, p, [pid, sig]) {
    const e = k.procs.get(pid);
    if (!e) return E.BADF;
    if (pid !== p.pid && !k.isDescendant(pid, p.pid)) return E.PERM;
    if (sig === 0 || e.status !== null) return 0;
    k.signal(e, sig);
    return 0;
  },

  pipe(k, p) {
    if (p.handles.size + 2 > MAX_HANDLES) return E.INVAL;
    const pipe = new Pipe();
    const add = (t) => {
      while (p.nextHandle === 0 || p.handles.has(p.nextHandle)) p.nextHandle = (p.nextHandle + 1) >>> 0;
      const h = p.nextHandle;
      p.nextHandle = (h + 1) >>> 0;
      p.handles.set(h, { t, pipe });
      return h;
    };
    return { vals: [add('r'), add('w')] };
  },

  handle_read(k, p, [h, max]) {
    const e = p.handles.get(h);
    if (e?.t !== 'r') return E.BADF;
    return readStdio(e, max);
  },

  handle_write(k, p, [h], d) {
    const e = p.handles.get(h);
    if (e?.t !== 'w') return E.BADF;
    return writeStdio(k, e, d);
  },

  handle_close(k, p, [h]) {
    const e = p.handles.get(h);
    if (!e) return E.BADF;
    p.handles.delete(h);
    releaseHandle(e);
    k.kick();
    return 0;
  },

  proc_list(k, p) {
    const all = p.grants.system;
    let list = '';
    for (const e of k.procs.values()) {
      if (all || e.pid === p.pid || k.isDescendant(e.pid, p.pid)) {
        list += `${e.pid} ${e.ppid} ${e.status === null ? 'R' : 'Z'} ${e.name}\n`;
      }
    }
    return { data: enc.encode(list) };
  },

  // ---------------------------------------------------------- lnx_tty
  tty_get_size(k, p, [fd]) {
    const t = ttyOf(p, fd);
    return { vals: [t.cols, t.rows] };
  },

  tty_set_mode(k, p, [fd, mode]) {
    const t = ttyOf(p, fd);
    if (mode > 1) return E.INVAL;
    t.setRaw(mode === 1);
    k.kick();
    return 0;
  },

  tty_set_foreground(k, p, [pid]) {
    const tty = p.ctty;
    if (!tty) return E.NOTTY;
    const target = pid === 0 ? p.pid : pid;
    const e = k.procs.get(target);
    if (!e) return E.BADF;
    if (target !== p.pid && !k.isDescendant(target, p.pid)) return E.PERM;
    if (e.status !== null) {
      // Already exited: as if it exited while in the foreground.
      tty.fg = tty.leader;
      tty.setRaw(false);
    } else {
      tty.fg = target;
    }
    return 0;
  },

  // ---------------------------------------------------------- lnx_gfx
  window_create(k, p, [title, w, h, flags]) {
    gfx(p);
    const id = k.display.createWindow(p.pid, title, w, h, flags);
    return id < 0 ? -id : { vals: [id] };
  },

  window_destroy(k, p, [id]) {
    gfx(p);
    return dret(k.display.destroyWindow(p.pid, id));
  },

  window_set_title(k, p, [id, title]) {
    gfx(p);
    return dret(k.display.setTitle(p.pid, id, title));
  },

  window_size(k, p, [id]) {
    gfx(p);
    const r = k.display.windowSize(p.pid, id);
    return typeof r === 'number' ? (r < 0 ? -r : E.INVAL) : { vals: [r[0], r[1]] };
  },

  window_present(k, p, [id, w, h, stride], d) {
    gfx(p);
    return dret(k.display.present(p.pid, id, d, w, h, stride));
  },

  /** Returns a count (1 = event written), not an errno. */
  poll_event(k, p, [timeout]) {
    if (!p.grants.gfx) return 0;
    const start = performance.now();
    if (timeout > 0) k.timer(p, timeout);
    return () => {
      const ev = k.display.pollEvent(p.pid);
      if (ev) return { ret: 1, data: ev };
      if (timeout === 0 || (timeout > 0 && performance.now() - start >= timeout)) return 0;
      p.pendingPoll = true;
      return BLOCK;
    };
  },

  display_info(k, p) {
    gfx(p);
    const i = k.display.displayInfo();
    const b = new Uint8Array(16);
    const v = new DataView(b.buffer);
    [i.width, i.height, i.dpi, i.mode].forEach((x, j) => v.setUint32(j * 4, x, true));
    return { data: b };
  },
};

const HANDLERS = { ...wasiOps, ...lnxOps };

export { manifestJson };
