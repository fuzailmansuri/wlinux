// App manifests (/etc/apps/<app>.toml), grants, and the checks that a
// package is a runnable wasm32-wasip1 command. Port of
// crates/core/src/manifest.rs; rules in docs/ARCHITECTURE.md.

import { isUnder, normalize, rwAllowed } from './paths.js';

/**
 * @typedef {{path: string, mode: 'ro'|'rw'}} FsGrant
 * @typedef {{gfx: boolean, proc: boolean, system: boolean, fs: FsGrant[]}} Grants
 * @typedef {{name: string, title: string, version: string, kind: 'gui'|'tui'|'cli',
 *   commands: string[], icon?: string, launcher: boolean, grants: Grants}} Manifest
 */

// ------------------------------------------------------------ TOML (the subset manifests use)

/**
 * Parses TOML: tables, arrays of tables, dotted and quoted keys, strings,
 * integers, floats, booleans, arrays and inline tables. Dates are rejected.
 * @param {string} text
 * @returns {Record<string, any>}
 */
export function parseToml(text) {
  const root = {};
  const defined = new Set(); // tables made by a [header]
  let table = root;
  let i = 0;
  const line = () => text.slice(0, i).split('\n').length;
  const fail = (msg) => { throw new Error(`TOML line ${line()}: ${msg}`); };
  const peek = () => text[i];
  const ws = () => { while (text[i] === ' ' || text[i] === '\t') i++; };
  const comment = () => { if (text[i] === '#') while (i < text.length && text[i] !== '\n') i++; };
  // Whitespace, newlines and comments (inside arrays and between statements).
  const blank = () => {
    for (;;) {
      ws(); comment();
      if (text[i] === '\n') i++;
      else if (text[i] === '\r' && text[i + 1] === '\n') i += 2;
      else return;
    }
  };
  const endOfLine = () => {
    ws(); comment();
    if (i < text.length && text[i] !== '\n' && !(text[i] === '\r' && text[i + 1] === '\n')) fail('expected end of line');
  };

  const basicString = () => {
    let multi = text.startsWith('"""', i);
    i += multi ? 3 : 1;
    if (multi && text[i] === '\n') i++;
    let s = '';
    for (;;) {
      if (i >= text.length) fail('unterminated string');
      const c = text[i];
      if (multi ? text.startsWith('"""', i) : c === '"') { i += multi ? 3 : 1; return s; }
      if (!multi && c === '\n') fail('newline in string');
      if (c === '\\') {
        const e = text[i + 1];
        i += 2;
        const simple = { b: '\b', t: '\t', n: '\n', f: '\f', r: '\r', '"': '"', '\\': '\\' }[e];
        if (simple !== undefined) s += simple;
        else if (e === 'u' || e === 'U') {
          const n = e === 'u' ? 4 : 8;
          const hex = text.slice(i, i + n);
          if (!/^[0-9a-fA-F]+$/.test(hex) || hex.length !== n) fail('bad unicode escape');
          const cp = parseInt(hex, 16);
          if (cp > 0x10ffff || (cp >= 0xd800 && cp < 0xe000)) fail('bad unicode escape');
          s += String.fromCodePoint(cp);
          i += n;
        } else if (multi && (e === '\n' || e === ' ' || e === '\t' || e === '\r')) {
          i--; // line-ending backslash: skip whitespace and newlines
          while (/[ \t\r\n]/.test(text[i] ?? '')) i++;
        } else fail('bad escape');
      } else { s += c; i++; }
    }
  };
  const literalString = () => {
    const multi = text.startsWith("'''", i);
    i += multi ? 3 : 1;
    if (multi && text[i] === '\n') i++;
    const end = text.indexOf(multi ? "'''" : "'", i);
    if (end < 0) fail('unterminated string');
    const s = text.slice(i, end);
    if (!multi && s.includes('\n')) fail('newline in string');
    i = end + (multi ? 3 : 1);
    return s;
  };
  const key = () => {
    const parts = [];
    for (;;) {
      ws();
      if (peek() === '"') parts.push(basicString());
      else if (peek() === "'") parts.push(literalString());
      else {
        const m = /^[A-Za-z0-9_-]+/.exec(text.slice(i, i + 256));
        if (!m) fail('expected a key');
        parts.push(m[0]);
        i += m[0].length;
      }
      ws();
      if (peek() !== '.') return parts;
      i++;
    }
  };
  const value = () => {
    ws();
    const c = peek();
    if (c === '"') return basicString();
    if (c === "'") return literalString();
    if (c === '[') {
      i++;
      const arr = [];
      for (;;) {
        blank();
        if (peek() === ']') { i++; return arr; }
        arr.push(value());
        blank();
        if (peek() === ',') { i++; continue; }
        if (peek() === ']') { i++; return arr; }
        fail('expected , or ] in array');
      }
    }
    if (c === '{') {
      i++;
      const t = {};
      ws();
      if (peek() === '}') { i++; return t; }
      for (;;) {
        const k = key();
        if (peek() !== '=') fail('expected =');
        i++;
        assign(t, k, value());
        ws();
        if (peek() === ',') { i++; continue; }
        if (peek() === '}') { i++; return t; }
        fail('expected , or } in inline table');
      }
    }
    const m = /^[^\s,\]}#]+/.exec(text.slice(i, i + 128));
    if (!m) fail('expected a value');
    const w = m[0];
    i += w.length;
    if (w === 'true') return true;
    if (w === 'false') return false;
    if (/^[+-]?(0|[1-9](_?[0-9])*)$/.test(w)) return Number(w.replaceAll('_', ''));
    if (/^0x[0-9a-fA-F](_?[0-9a-fA-F])*$/.test(w)) return parseInt(w.slice(2).replaceAll('_', ''), 16);
    if (/^[+-]?(0|[1-9](_?[0-9])*)(\.[0-9](_?[0-9])*)?([eE][+-]?[0-9](_?[0-9])*)?$/.test(w)) {
      return Number(w.replaceAll('_', ''));
    }
    if (/^[+-]?(inf|nan)$/.test(w)) return w.endsWith('inf') ? (w[0] === '-' ? -Infinity : Infinity) : NaN;
    return fail(`unsupported value ${JSON.stringify(w)}`);
  };
  const isTable = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
  // Walks to the table holding the last key part, creating tables on the way.
  const descend = (t, parts) => {
    for (const p of parts) {
      if (!Object.hasOwn(t, p)) t[p] = {};
      let v = t[p];
      if (Array.isArray(v) && v.length && isTable(v.at(-1))) v = v.at(-1);
      if (!isTable(v)) fail(`${p} is not a table`);
      t = v;
    }
    return t;
  };
  const assign = (t, parts, v) => {
    const owner = descend(t, parts.slice(0, -1));
    const last = parts.at(-1);
    if (Object.hasOwn(owner, last)) fail(`duplicate key ${last}`);
    owner[last] = v;
  };

  while (i < text.length) {
    blank();
    if (i >= text.length) break;
    if (text.startsWith('[[', i)) {
      i += 2;
      const parts = key();
      if (!text.startsWith(']]', i)) fail('expected ]]');
      i += 2;
      const owner = descend(root, parts.slice(0, -1));
      const last = parts.at(-1);
      if (!Object.hasOwn(owner, last)) owner[last] = [];
      if (!Array.isArray(owner[last])) fail(`${last} is not an array of tables`);
      table = {};
      owner[last].push(table);
    } else if (peek() === '[') {
      i++;
      const parts = key();
      if (peek() !== ']') fail('expected ]');
      i++;
      const name = parts.join('\u0000');
      if (defined.has(name)) fail(`table ${parts.join('.')} defined twice`);
      defined.add(name);
      table = descend(root, parts);
    } else {
      const parts = key();
      if (peek() !== '=') fail('expected =');
      i++;
      assign(table, parts, value());
    }
    endOfLine();
  }
  return root;
}

/** A TOML basic string (JSON's escapes are all valid TOML). */
const tomlString = (s) => JSON.stringify(s);

/** @param {Manifest} m */
export function toToml(m) {
  const lines = [
    `name = ${tomlString(m.name)}`,
    `title = ${tomlString(m.title)}`,
    `version = ${tomlString(m.version)}`,
    `kind = ${tomlString(m.kind)}`,
    `commands = [${m.commands.map(tomlString).join(', ')}]`,
  ];
  if (m.icon !== undefined) lines.push(`icon = ${tomlString(m.icon)}`);
  lines.push(
    `launcher = ${m.launcher}`,
    '',
    '[grants]',
    `gfx = ${m.grants.gfx}`,
    `proc = ${m.grants.proc}`,
    `system = ${m.grants.system}`,
    `fs = [${m.grants.fs.map((g) => `{ path = ${tomlString(g.path)}, mode = ${tomlString(g.mode)} }`).join(', ')}]`,
  );
  return lines.join('\n') + '\n';
}

// ------------------------------------------------------------ manifests

const KINDS = ['gui', 'tui', 'cli'];

/**
 * A manifest from parsed TOML or JSON, typed like the serde struct
 * (defaults for missing fields, unknown fields ignored). Not yet validated.
 * @returns {Manifest}
 */
export function manifestFrom(v) {
  const bad = (msg) => { throw new Error(`bad manifest: ${msg}`); };
  const isObj = (x) => x !== null && typeof x === 'object' && !Array.isArray(x);
  if (!isObj(v)) bad('expected a table');
  const str = (o, k, def) => {
    if (o[k] === undefined) return def === undefined ? bad(`missing field \`${k}\``) : def;
    return typeof o[k] === 'string' ? o[k] : bad(`${k}: expected a string`);
  };
  const bool = (o, k) => {
    if (o[k] === undefined) return false;
    return typeof o[k] === 'boolean' ? o[k] : bad(`${k}: expected a boolean`);
  };
  const kind = str(v, 'kind', 'cli');
  if (!KINDS.includes(kind)) bad(`unknown kind ${JSON.stringify(kind)}`);
  const commands = v.commands ?? [];
  if (!Array.isArray(commands) || commands.some((c) => typeof c !== 'string')) bad('commands: expected strings');
  const g = v.grants ?? {};
  if (!isObj(g)) bad('grants: expected a table');
  const fs = g.fs ?? [];
  if (!Array.isArray(fs)) bad('grants.fs: expected an array');
  /** @type {Manifest} */
  const m = {
    name: str(v, 'name'),
    title: str(v, 'title', ''),
    version: str(v, 'version', ''),
    kind: /** @type {any} */ (kind),
    commands: [...commands],
    launcher: bool(v, 'launcher'),
    grants: {
      gfx: bool(g, 'gfx'),
      proc: bool(g, 'proc'),
      system: bool(g, 'system'),
      fs: fs.map((f) => {
        if (!isObj(f)) bad('grants.fs: expected tables');
        const mode = str(f, 'mode');
        if (mode !== 'ro' && mode !== 'rw') bad(`unknown mode ${JSON.stringify(mode)}`);
        return { path: str(f, 'path'), mode };
      }),
    },
  };
  if (v.icon !== undefined && v.icon !== null) m.icon = str(v, 'icon');
  return m;
}

export const validName = (s) => s.length > 0 && s.length <= 64 && /^[a-z0-9-]+$/.test(s);

const validCommand = (s) =>
  s.length > 0 && s.length <= 64 && s !== '.' && s !== '..' && !s.endsWith('.wasm') && /^[A-Za-z0-9._+\-[]+$/.test(s);

function grantPath(p) {
  if (!p.startsWith('/') || p.includes('\0') || p.length > 1024) {
    throw new Error(`grant path ${JSON.stringify(p)} must be an absolute path`);
  }
  if (p.split('/').some((c) => c === '.' || c === '..')) {
    throw new Error(`grant path ${JSON.stringify(p)} may not contain . or ..`);
  }
  return normalize(p);
}

const maxMode = (a, b) => (a === 'rw' || b === 'rw' ? 'rw' : 'ro');
const minMode = (a, b) => (a === 'ro' || b === 'ro' ? 'ro' : 'rw');

/** One entry per path, keeping the strongest mode. */
function dedupe(fs) {
  const out = [];
  for (const g of fs) {
    const o = out.find((x) => x.path === g.path);
    if (o) o.mode = maxMode(o.mode, g.mode);
    else out.push({ ...g });
  }
  return out;
}

/**
 * Rejects bad names, commands and paths; normalizes grant paths and
 * downgrades forbidden rw grants to ro (rule 1). Throws Error(message).
 * @param {Manifest} m
 * @returns {Manifest}
 */
export function validated(m) {
  if (!validName(m.name)) throw new Error(`invalid app name ${JSON.stringify(m.name)}: use 1-64 of [a-z0-9-]`);
  if (m.commands.length > 256) throw new Error('too many commands');
  const badCmd = m.commands.find((c) => !validCommand(c));
  if (badCmd !== undefined) throw new Error(`invalid command name ${JSON.stringify(badCmd)}`);
  if (m.icon !== undefined && (m.icon === '' || m.icon.includes('/') || m.icon.startsWith('.'))) {
    throw new Error(`invalid icon file name ${JSON.stringify(m.icon)}`);
  }
  if (m.grants.fs.length > 64) throw new Error('too many fs grants');
  const fs = m.grants.fs.map((g) => {
    const path = grantPath(g.path);
    return { path, mode: rwAllowed(path) ? g.mode : 'ro' };
  });
  return { ...m, title: m.title || m.name, grants: { ...m.grants, fs: dedupe(fs) } };
}

/** @returns {Manifest} */
export function parseManifest(text) {
  let v;
  try {
    v = parseToml(text);
  } catch (e) {
    throw new Error(`bad manifest: ${e.message}`);
  }
  return validated(manifestFrom(v));
}

/** The JSON shape of the Rust `Manifest` (serde field order, icon omitted when absent). */
export function manifestJson(m) {
  const o = { name: m.name, title: m.title, version: m.version, kind: m.kind, commands: [...m.commands] };
  if (m.icon !== undefined) o.icon = m.icon;
  o.launcher = m.launcher;
  o.grants = { gfx: m.grants.gfx, proc: m.grants.proc, system: m.grants.system, fs: m.grants.fs.map((g) => ({ ...g })) };
  return o;
}

// ------------------------------------------------------------ grants

/** Rule 3: what a module without a manifest gets. @returns {Grants} */
export const unknownModule = () => ({ gfx: true, proc: false, system: false, fs: [{ path: '/home/user', mode: 'rw' }] });

/** Every directory the process sees (its preopens), "/" first for system apps. */
export function view(g) {
  const v = g.system ? [{ path: '/', mode: 'ro' }] : [];
  return v.concat(g.fs.map((f) => ({ path: f.path, mode: f.mode })));
}

/** Access to the normalized `path` ('ro' | 'rw' | null): the longest matching preopen decides. */
export function modeFor(g, path) {
  let best = null;
  for (const v of view(g)) {
    if (isUnder(path, v.path) && (!best || v.path.length > best.path.length)) best = v;
  }
  if (!best) return null;
  return rwAllowed(path) ? best.mode : 'ro';
}

/** Rule 2: a child gets its own grants intersected with its parent's. @returns {Grants} */
export function intersect(child, parent) {
  const pv = view(parent);
  let fs = [];
  for (const c of view(child)) {
    for (const p of pv) {
      let path;
      if (isUnder(c.path, p.path)) path = c.path;
      else if (isUnder(p.path, c.path)) path = p.path;
      else continue;
      fs.push({ path, mode: minMode(c.mode, p.mode) });
    }
  }
  const system = child.system && parent.system;
  fs = dedupe(fs);
  if (system) fs = fs.filter((g) => g.path !== '/');
  return { gfx: child.gfx && parent.gfx, proc: child.proc && parent.proc, system, fs };
}

// ------------------------------------------------------------ modules

export const MANIFEST_SECTION = 'wlinux.manifest';
/** 512 MiB in 64 KiB pages. */
export const MAX_MEMORY_PAGES = 8192;
/** One table of at most 1M entries (docs/ARCHITECTURE.md limits). */
export const MAX_TABLE = 1 << 20;

class Reader {
  constructor(b, pos, end) { this.b = b; this.pos = pos; this.end = end; }
  u8() {
    if (this.pos >= this.end) throw new Error('unexpected end');
    return this.b[this.pos++];
  }
  /** An unsigned LEB128 of up to 64 bits, as a Number (large values lose precision). */
  leb() {
    let r = 0, mul = 1;
    for (let n = 0; n < 10; n++) {
      const x = this.u8();
      r += (x & 0x7f) * mul;
      if (!(x & 0x80)) return r;
      mul *= 128;
    }
    throw new Error('LEB128 too long');
  }
  bytes(n) {
    if (n > this.end - this.pos) throw new Error('unexpected end');
    const s = this.b.subarray(this.pos, this.pos + n);
    this.pos += n;
    return s;
  }
  name() { return new TextDecoder('utf-8', { fatal: true }).decode(this.bytes(this.leb())); }
  limits() {
    const flags = this.u8();
    const min = this.leb();
    const max = flags & 1 ? this.leb() : undefined;
    if (flags & 8) this.leb(); // custom page size
    return { flags, min, max };
  }
  valtype() {
    const t = this.u8();
    if (t === 0x63 || t === 0x64) this.leb(); // (ref null? heaptype): heap type index or code
  }
}

const isCore = (b) => b.length >= 8 && b[0] === 0 && b[1] === 0x61 && b[2] === 0x73 && b[3] === 0x6d &&
  b[4] === 1 && b[5] === 0 && b[6] === 0 && b[7] === 0;
const isComponent = (b) => b.length >= 8 && b[0] === 0 && b[1] === 0x61 && b[2] === 0x73 && b[3] === 0x6d &&
  b[4] === 0x0d && b[5] === 0 && b[6] === 1 && b[7] === 0;

/**
 * Checks that `wasm` is a wasm32-wasip1 command module (not a component,
 * not a library) that imports only what wlinux provides. Throws Error(message).
 * Function bodies are not validated here (the compiler does that at spawn).
 * @param {Uint8Array} wasm
 * @returns {{importsGfx: boolean, manifest: undefined | {ok: Manifest} | {err: string},
 *   memory: undefined | Section, table: undefined | Section & {ref: Uint8Array}}}
 * @typedef {{start: number, end: number, count: number, limits: {flags: number, min: number, max?: number}}} Section
 */
export function checkModule(wasm) {
  if (isComponent(wasm)) {
    throw new Error('this is a WebAssembly component (WASI preview 2); wlinux runs wasm32-wasip1 command modules only');
  }
  if (!isCore(wasm)) throw new Error('not a WebAssembly module');
  let start = false, memory = false, importsGfx = false, manifest, mem, table;
  const r = new Reader(wasm, 8, wasm.length);
  try {
    while (r.pos < wasm.length) {
      const at = r.pos;
      const id = r.u8();
      const size = r.leb();
      if (size > wasm.length - r.pos) throw new Error('section out of bounds');
      const s = new Reader(wasm, r.pos, r.pos + size);
      r.pos += size;
      if (id === 0) {
        if (s.name() === MANIFEST_SECTION) {
          let text;
          try {
            text = new TextDecoder('utf-8', { fatal: true }).decode(wasm.subarray(s.pos, s.end));
          } catch {
            manifest = { err: 'the wlinux.manifest section is not UTF-8' };
            continue;
          }
          try {
            manifest = { ok: parseManifest(text) };
          } catch (e) {
            manifest = { err: e.message };
          }
        }
      } else if (id === 2) {
        for (let n = s.leb(); n > 0; n--) {
          const mod = s.name();
          s.name();
          const kind = s.u8();
          if (kind === 0) s.leb();
          else if (kind === 1 || kind === 2) throw new Error('\u0000the module imports a memory or table: not a wasm32-wasip1 command');
          else if (kind === 3) { s.valtype(); s.u8(); }
          else if (kind === 4) { s.u8(); s.leb(); }
          else throw new Error(`unknown import kind ${kind}`);
          if (mod === 'lnx_gfx') importsGfx = true;
          else if (mod === 'lnx_net') {
            throw new Error('\u0000this app needs the network, which only the Android version has (browsers cannot open TCP connections)');
          }
          else if (!['wasi_snapshot_preview1', 'lnx_proc', 'lnx_tty'].includes(mod)) {
            throw new Error(`\u0000imports from unknown module ${JSON.stringify(mod)}: not a wasm32-wasip1 command`);
          }
        }
      } else if (id === 4) {
        // As the Rust core's StoreLimits: one table, one memory, of a kind it can cap.
        const count = s.leb();
        if (count > 1) throw new Error('\u0000the module has more than one table');
        if (count === 1) {
          const ref = s.pos;
          if (s.u8() === 0x40) throw new Error('\u0000the module has a table with an initializer');
          s.pos = ref;
          s.valtype();
          table = { start: at, end: s.end, count, ref: wasm.subarray(ref, s.pos), limits: s.limits() };
          if (table.limits.flags > 1) throw new Error('\u0000the module has a 64-bit table');
        }
      } else if (id === 5) {
        const count = s.leb();
        if (count !== 1) throw new Error('\u0000the module must have exactly one memory');
        mem = { start: at, end: s.end, count, limits: s.limits() };
        if (mem.limits.flags > 1) throw new Error('\u0000the module has a shared, 64-bit or custom-page memory');
      } else if (id === 7) {
        for (let n = s.leb(); n > 0; n--) {
          const name = s.name();
          const kind = s.u8();
          s.leb();
          if (name === '_start' && kind === 0) start = true;
          if (name === 'memory' && kind === 2) memory = true;
        }
      }
    }
  } catch (e) {
    const msg = String(e.message);
    if (msg.startsWith('\u0000')) throw new Error(msg.slice(1));
    throw new Error(`invalid WebAssembly module: ${msg}`);
  }
  if (!start) throw new Error('no _start export: this is a library or reactor, not a wasm32-wasip1 command');
  if (!memory) throw new Error('the module does not export its memory');
  return { importsGfx, manifest, memory: mem, table };
}

function leb(n) {
  const out = [];
  do {
    let b = n & 0x7f;
    n = Math.floor(n / 128);
    if (n) b |= 0x80;
    out.push(b);
  } while (n);
  return out;
}

/**
 * Gives the module's memory a maximum of 512 MiB and its table one of 1M
 * entries (docs/ARCHITECTURE.md limits): past them memory.grow and
 * table.grow fail, so malloc returns null instead of the tab running out of
 * memory. Returns the bytes to compile, or null if the module needs more
 * than the limits to start.
 * @param {Uint8Array} wasm
 * @param {ReturnType<typeof checkModule>} info
 */
export function limitModule(wasm, { memory, table }) {
  if (!memory || memory.count !== 1 || memory.limits.flags > 1) return null;
  const edits = [];
  const m = capped(memory.limits, MAX_MEMORY_PAGES);
  if (m === null) return null;
  if (m) edits.push([memory.start, memory.end, 5, [1, ...m]]);
  if (table) {
    const t = table.limits.flags > 1 ? null : capped(table.limits, MAX_TABLE);
    if (t === null) return null;
    if (t) edits.push([table.start, table.end, 4, [1, ...table.ref, ...t]]);
  }
  if (!edits.length) return wasm;
  edits.sort((a, b) => a[0] - b[0]);
  const parts = [];
  let at = 0;
  for (const [start, end, id, body] of edits) {
    parts.push(wasm.subarray(at, start), Uint8Array.from([id, ...leb(body.length), ...body]));
    at = end;
  }
  parts.push(wasm.subarray(at));
  const out = new Uint8Array(parts.reduce((n, b) => n + b.length, 0));
  parts.reduce((n, b) => (out.set(b, n), n + b.length), 0);
  return out;
}

/** `limits` re-encoded with maximum `cap`; undefined if already within it, null if the minimum exceeds it. */
function capped({ min, max }, cap) {
  if (min > cap) return null;
  if (max !== undefined && max <= cap) return undefined;
  return [1, ...leb(min), ...leb(cap)];
}

/**
 * What inspectPackage proposes for a module without an embedded manifest.
 * @param {Uint8Array} wasm
 * @param {boolean} gui
 * @returns {Promise<Manifest>}
 */
export async function defaultManifest(wasm, gui) {
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', wasm));
  const name = 'app-' + [...hash.subarray(0, 4)].map((b) => b.toString(16).padStart(2, '0')).join('');
  return {
    name,
    title: name,
    version: '0.0.0',
    kind: gui ? 'gui' : 'cli',
    commands: [name],
    launcher: gui,
    grants: unknownModule(),
  };
}
