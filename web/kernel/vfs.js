// The in-memory filesystem. Two ways to resolve a path:
// - `resolve`: guest semantics for the kernel itself (spawn paths, grants,
//   preopens): absolute symlink targets restart at "/", ".." stops at "/"
//   (crates/core/src/fs.rs `resolve`).
// - `walkAt`: what a WASI call may reach from a directory fd, as cap-std
//   allows it under wasmtime: no absolute paths, no ".." above that
//   directory, symlinks followed only while they stay inside it.

import { E, FT } from './abi.js';

const MAX_SYMLINKS = 40;
/** Largest file (typed arrays and a phone's memory). */
export const MAX_FILE = 1 << 30;

let inoCounter = 1;
const nowNs = () => BigInt(Math.round(Date.now() * 1e6));

export class Node {
  /** @param {'dir'|'file'|'symlink'} type */
  constructor(type) {
    this.type = type;
    this.ino = inoCounter++;
    this.mtime = this.atime = this.ctime = nowNs();
    /** @type {Node|null} the directory it was last linked into */
    this.parent = null;
    this.name = '';
    this.nlink = 1;
    /** @type {Map<string, Node>} */
    this.children = type === 'dir' ? new Map() : undefined;
    /** File contents: data[0..size]. */
    this.data = type === 'file' ? new Uint8Array(0) : undefined;
    this.size = 0;
    /** Bumped on every content change (compiled-module cache key). */
    this.version = 0;
    /** Symlink target. */
    this.target = '';
  }

  get filetype() {
    return this.type === 'dir' ? FT.DIR : this.type === 'file' ? FT.FILE : FT.SYMLINK;
  }
}

/** WASI filestat (64 bytes). */
export function filestat(n) {
  const b = new Uint8Array(64);
  const v = new DataView(b.buffer);
  if (n) {
    v.setBigUint64(0, 1n, true);
    v.setBigUint64(8, BigInt(n.ino), true);
    v.setUint8(16, n.filetype);
    v.setBigUint64(24, BigInt(n.nlink), true);
    const size = n.type === 'file' ? n.size : n.type === 'symlink' ? new TextEncoder().encode(n.target).length : 4096;
    v.setBigUint64(32, BigInt(size), true);
    v.setBigUint64(40, n.atime, true);
    v.setBigUint64(48, n.mtime, true);
    v.setBigUint64(56, n.ctime, true);
  }
  return b;
}

export class Vfs {
  constructor() {
    this.root = new Node('dir');
    this.root.parent = this.root;
    /** Called with the path of every entry created, changed or removed. */
    this.onChange = (/** @type {string} */ _path) => {};
  }

  /** The current path of `n`, or null once it is no longer linked anywhere. */
  pathOf(n) {
    const parts = [];
    while (n !== this.root) {
      const p = n.parent;
      if (!p || p.children.get(n.name) !== n) return null;
      parts.push(n.name);
      n = p;
    }
    return '/' + parts.reverse().join('/');
  }

  changed(n) {
    const p = this.pathOf(n);
    if (p) this.onChange(p);
  }

  // ---------------------------------------------------------- kernel-side paths

  /**
   * Resolves every symlink in the absolute guest path `path`; the result
   * always names something inside the VFS. With `missingLeafOk`, a missing
   * last component is accepted (for creating it). Throws an errno.
   */
  resolve(path, missingLeafOk = false) {
    if (path.includes('\0')) throw E.INVAL;
    const todo = path.split('/');
    const done = [];
    const nodes = [this.root];
    let links = 0;
    while (todo.length) {
      const c = todo.shift();
      if (c === '' || c === '.') continue;
      if (c === '..') {
        if (done.length) { done.pop(); nodes.pop(); }
        continue;
      }
      const cur = nodes.at(-1);
      const child = cur?.type === 'dir' ? cur.children.get(c) : undefined;
      if (child?.type === 'symlink') {
        if (++links > MAX_SYMLINKS) throw E.INVAL;
        if (child.target.startsWith('/')) { done.length = 0; nodes.length = 1; }
        todo.unshift(...child.target.split('/'));
      } else if (child) {
        done.push(c);
        nodes.push(child);
      } else if (missingLeafOk && todo.every((t) => t === '')) {
        done.push(c);
        nodes.push(undefined);
      } else {
        throw E.NOENT;
      }
    }
    return '/' + done.join('/');
  }

  /** The node at a resolved path (no symlinks followed), or undefined. */
  lookup(path) {
    let n = this.root;
    for (const c of path.split('/')) {
      if (c === '') continue;
      if (n.type !== 'dir') return undefined;
      n = n.children.get(c);
      if (!n) return undefined;
    }
    return n;
  }

  // ---------------------------------------------------------- WASI paths

  /**
   * Resolves `rel` inside directory `base`. Returns the entry's parent
   * directory and name (name null when the path ends at "." or ".."), the
   * node if it exists, and its absolute path. With `follow`, a symlink in
   * the last position is followed too. Throws an errno.
   * @param {Node} base
   * @param {string} rel
   * @param {boolean} follow
   * @returns {{parent: Node|null, name: string|null, node: Node|undefined, path: string}}
   */
  walkAt(base, rel, follow) {
    if (rel === '') throw E.NOENT;
    if (rel.includes('\0')) throw E.INVAL;
    if (rel.startsWith('/')) throw E.PERM;
    const basePath = this.pathOf(base);
    if (basePath === null) throw E.NOENT;
    const names = basePath === '/' ? [] : basePath.slice(1).split('/');
    const nodes = [this.root];
    for (const c of names) nodes.push(nodes.at(-1).children.get(c));
    const floor = names.length;
    if (rel.endsWith('/')) follow = true;
    const todo = rel.split('/');
    let links = 0;
    let named = false; // the last step entered a named child
    let missing = null;
    while (todo.length) {
      const c = todo.shift();
      if (c === '' || c === '.') { if (c === '.') named = false; continue; }
      if (missing !== null) throw E.NOENT;
      if (c === '..') {
        if (names.length <= floor) throw E.PERM;
        names.pop();
        nodes.pop();
        named = false;
        continue;
      }
      const cur = nodes.at(-1);
      if (cur.type !== 'dir') throw E.NOTDIR;
      const child = cur.children.get(c);
      const last = todo.every((t) => t === '');
      if (!child) {
        if (!last) throw E.NOENT;
        missing = c;
        continue;
      }
      if (child.type === 'symlink' && (!last || follow)) {
        if (++links > MAX_SYMLINKS) throw E.LOOP;
        if (child.target.startsWith('/') || child.target === '') throw E.PERM;
        todo.unshift(...child.target.split('/'));
        continue;
      }
      names.push(c);
      nodes.push(child);
      named = true;
    }
    if (missing !== null) {
      return { parent: nodes.at(-1), name: missing, node: undefined, path: join(names, missing) };
    }
    const node = nodes.at(-1);
    if (rel.endsWith('/') && node.type !== 'dir') throw E.NOTDIR;
    if (!named) return { parent: null, name: null, node, path: join(names) };
    return { parent: nodes.at(-2), name: names.at(-1), node, path: join(names) };
  }

  // ---------------------------------------------------------- changes

  /** Links `n` into directory `dir` as `name` (replacing nothing). */
  link(dir, name, n) {
    dir.children.set(name, n);
    n.parent = dir;
    n.name = name;
    dir.mtime = nowNs();
    this.changed(n);
  }

  /** Removes the entry `name` from `dir` (it must exist). */
  unlink(dir, name) {
    const n = dir.children.get(name);
    const dp = this.pathOf(dir);
    const path = dp === null ? null : `${dp === '/' ? '' : dp}/${name}`;
    dir.children.delete(name);
    n.nlink--;
    if (n.parent === dir && n.name === name) {
      // A hard link elsewhere keeps the node: point it at one of those.
      n.parent = null;
    }
    dir.mtime = nowNs();
    if (path) this.onChange(path);
  }

  /** Sets a file's size, zero-filling growth. */
  truncate(n, size) {
    if (size > MAX_FILE) throw E.FBIG;
    if (size > n.data.length) {
      const d = new Uint8Array(Math.max(size, Math.min(MAX_FILE, n.data.length * 2)));
      d.set(n.data.subarray(0, n.size));
      n.data = d;
    } else if (size < n.size) {
      n.data.fill(0, size, n.size);
    }
    n.size = size;
    n.version++;
    n.mtime = n.ctime = nowNs();
    this.changed(n);
  }

  /** Writes `bytes` at `pos` (growing the file). Returns the bytes written. */
  write(n, pos, bytes) {
    const end = pos + bytes.length;
    if (end > MAX_FILE) throw E.FBIG;
    if (end > n.data.length) {
      const d = new Uint8Array(Math.max(end, Math.min(MAX_FILE, n.data.length * 2)));
      d.set(n.data.subarray(0, n.size));
      n.data = d;
    }
    n.data.set(bytes, pos);
    if (end > n.size) n.size = end;
    n.version++;
    n.mtime = n.ctime = nowNs();
    this.changed(n);
    return bytes.length;
  }

  /** Up to `max` bytes at `pos` (a copy). */
  read(n, pos, max) {
    if (pos >= n.size) return new Uint8Array(0);
    return n.data.slice(pos, Math.min(n.size, pos + max));
  }

  // ---------------------------------------------------------- whole-path helpers (kernel and ops)

  /** The directory at resolved `path`, created with its parents. */
  mkdirp(path) {
    let n = this.root;
    for (const c of path.split('/')) {
      if (c === '') continue;
      let child = n.children.get(c);
      if (!child) {
        child = new Node('dir');
        this.link(n, c, child);
      } else if (child.type !== 'dir') {
        throw E.NOTDIR;
      }
      n = child;
    }
    return n;
  }

  /** Creates or replaces the file at resolved `path` (parents created). */
  writeFile(path, bytes, mtime) {
    const { dir, name } = this.#split(path);
    const old = dir.children.get(name);
    if (old?.type === 'dir') throw E.ISDIR;
    if (old) this.unlink(dir, name);
    const n = new Node('file');
    n.data = bytes;
    n.size = bytes.length;
    if (mtime) n.mtime = n.ctime = mtime;
    this.link(dir, name, n);
    return n;
  }

  /** Creates or replaces the symlink at resolved `path`. */
  symlink(path, target) {
    const { dir, name } = this.#split(path);
    const old = dir.children.get(name);
    if (old?.type === 'dir') throw E.ISDIR;
    if (old) this.unlink(dir, name);
    const n = new Node('symlink');
    n.target = target;
    this.link(dir, name, n);
    return n;
  }

  /** Removes the entry at resolved `path` and everything below it. */
  removeTree(path) {
    const { dir, name } = this.#split(path, false);
    if (!dir || !dir.children.has(name)) throw E.NOENT;
    this.unlink(dir, name);
  }

  #split(path, create = true) {
    const i = path.lastIndexOf('/');
    const name = path.slice(i + 1);
    if (!name || name === '.' || name === '..') throw E.INVAL;
    const parent = path.slice(0, i) || '/';
    const dir = create ? this.mkdirp(parent) : this.lookup(parent);
    if (dir && dir.type !== 'dir') throw E.NOTDIR;
    return { dir, name };
  }
}

const join = (names, extra) => '/' + (extra === undefined ? names : [...names, extra]).join('/');
