// The WASI preview1 calls a guest cannot answer itself: everything with a
// file descriptor. Semantics follow wasmtime-wasi 51 (p1.rs), which the
// Android runtime uses, plus crates/core/src/abi.rs's poll_oneoff.
//
// A handler gets (kernel, proc, args, data) and returns an errno, a result
// {ret, vals, data}, or an "attempt" function for calls that may block:
// the kernel calls it now and again whenever something changes, until it
// returns something other than BLOCK.

import { E, FT } from './abi.js';
import { rwAllowed } from './paths.js';
import { filestat, Node } from './vfs.js';
import { PIPE_CAP } from './pipe.js';

export const BLOCK = Symbol('block');
const MAX_FDS = 1024;

// Rights (WASI preview1).
const r = (bit) => 1n << BigInt(bit);
const FD_DATASYNC = r(0), FD_READ = r(1), FD_SEEK = r(2), FD_FDSTAT_SET_FLAGS = r(3), FD_SYNC = r(4),
  FD_TELL = r(5), FD_WRITE = r(6), FD_ADVISE = r(7), FD_ALLOCATE = r(8), PATH_CREATE_DIRECTORY = r(9),
  PATH_CREATE_FILE = r(10), PATH_LINK_SOURCE = r(11), PATH_LINK_TARGET = r(12), PATH_OPEN = r(13),
  FD_READDIR = r(14), PATH_READLINK = r(15), PATH_RENAME_SOURCE = r(16), PATH_RENAME_TARGET = r(17),
  PATH_FILESTAT_GET = r(18), PATH_FILESTAT_SET_SIZE = r(19), PATH_FILESTAT_SET_TIMES = r(20),
  FD_FILESTAT_GET = r(21), FD_FILESTAT_SET_SIZE = r(22), FD_FILESTAT_SET_TIMES = r(23), PATH_SYMLINK = r(24),
  PATH_REMOVE_DIRECTORY = r(25), PATH_UNLINK_FILE = r(26), POLL_FD_READWRITE = r(27);
const ALL_RIGHTS = r(30) - 1n;
// What wasmtime reports for a preopened directory.
const PREOPEN_RIGHTS = PATH_CREATE_DIRECTORY | PATH_CREATE_FILE | PATH_LINK_SOURCE | PATH_LINK_TARGET |
  PATH_OPEN | FD_READDIR | PATH_READLINK | PATH_RENAME_SOURCE | PATH_RENAME_TARGET | PATH_SYMLINK |
  PATH_REMOVE_DIRECTORY | PATH_UNLINK_FILE | PATH_FILESTAT_GET | PATH_FILESTAT_SET_TIMES |
  FD_FILESTAT_GET | FD_FILESTAT_SET_TIMES;
const PREOPEN_INHERITING = PREOPEN_RIGHTS | FD_DATASYNC | FD_READ | FD_SEEK | FD_FDSTAT_SET_FLAGS | FD_SYNC |
  FD_TELL | FD_WRITE | FD_ADVISE | FD_ALLOCATE | FD_FILESTAT_GET | FD_FILESTAT_SET_SIZE |
  FD_FILESTAT_SET_TIMES | POLL_FD_READWRITE;

const O_CREAT = 1, O_DIRECTORY = 2, O_EXCL = 4, O_TRUNC = 8;
const FDFLAG_APPEND = 1;
const LOOKUP_FOLLOW = 1;
const enc = new TextEncoder();
const nowNs = () => BigInt(Math.round(Date.now() * 1e6));

/**
 * @typedef {{node: Node, pos: number, read: boolean, write: boolean, append: boolean, refs: number}} OpenFile
 * @typedef {{t: 'null'} | {t: 'r'|'w', pipe: import('./pipe.js').Pipe} | {t: 'tty', tty: import('./tty.js').Tty}
 *   | {t: 'file', f: OpenFile} | {t: 'log', tag: string, buf: string}} Stdio
 * @typedef {{k: 'stdio', slot: number} | {k: 'dir', node: Node, rw: boolean, preopen: string|null}
 *   | {k: 'file', f: OpenFile}} Fd
 */

const u64 = (n) => {
  const b = new Uint8Array(8);
  new DataView(b.buffer).setBigUint64(0, BigInt(n), true);
  return b;
};

function fdOf(p, fd) {
  const e = p.fds.get(fd);
  if (!e) throw E.BADF;
  return e;
}

/** A directory fd for a path call. */
function dirOf(p, fd) {
  const e = fdOf(p, fd);
  if (e.k === 'file') throw E.NOTDIR;
  if (e.k !== 'dir') throw E.BADF;
  return e;
}

function writable(d) {
  if (!d.rw) throw E.PERM;
}

function checkRw(path) {
  // Rule 1 again: it must hold even if a grant ever skipped validation.
  if (!rwAllowed(path)) throw E.PERM;
}

function allocFd(p, entry) {
  if (p.fds.size >= MAX_FDS) throw E.MFILE;
  let fd = 0;
  while (p.fds.has(fd)) fd++;
  p.fds.set(fd, entry);
  return fd;
}

/** Reads from a stdio stream: an attempt (it may block). */
export function readStdio(s, max) {
  switch (s.t) {
    case 'null': return () => ({ data: new Uint8Array(0) });
    case 'r': return () => {
      const d = s.pipe.read(max);
      return d === null ? BLOCK : { data: d };
    };
    case 'tty': return () => {
      const d = s.tty.read(max);
      return d === null ? BLOCK : { data: d };
    };
    case 'file': return readFile(s.f, max);
    default: return E.BADF;
  }
}

/** Writes all of `d` to a stdio stream: an attempt (a full pipe blocks). */
export function writeStdio(k, s, d) {
  switch (s.t) {
    case 'null': return { vals: [d.length] };
    case 'tty': s.tty.write(d); return { vals: [d.length] };
    case 'log': {
      const lines = (s.buf + new TextDecoder().decode(d)).split('\n');
      s.buf = lines.pop();
      if (s.buf.length >= 4096) lines.push(s.buf), (s.buf = '');
      for (const l of lines) if (l) console.log(`[${s.tag}] ${l}`);
      return { vals: [d.length] };
    }
    case 'file': return writeFile(k, s.f, d);
    case 'w': {
      let done = 0;
      return () => {
        while (done < d.length) {
          if (s.pipe.readers === 0) return done ? { vals: [done] } : E.PIPE;
          const n = s.pipe.write(d.subarray(done));
          if (n === 0) return BLOCK;
          done += n;
          k.kick();
        }
        return { vals: [done] };
      };
    }
    default: return E.BADF;
  }
}

function readFile(f, max) {
  if (!f.read) return E.BADF;
  const d = f.node.data ? kRead(f.node, f.pos, max) : new Uint8Array(0);
  f.pos += d.length;
  return { data: d };
}

function kRead(n, pos, max) {
  if (pos >= n.size) return new Uint8Array(0);
  return n.data.slice(pos, Math.min(n.size, pos + max));
}

function writeFile(k, f, d) {
  if (!f.write) return E.BADF;
  if (f.append) f.pos = f.node.size;
  k.vfs.write(f.node, f.pos, d);
  f.pos += d.length;
  return { vals: [d.length] };
}

export function closeFile(f) {
  f.refs--;
}

/** poll_oneoff readiness of a stdio stream: [nbytes, flags] or null (not yet). */
function pollReady(s, read) {
  if (!s) return [0, 0];
  if (s.t === 'r' && read) {
    if (s.pipe.size) return [s.pipe.size, 0];
    return s.pipe.writers === 0 ? [0, 1] : null;
  }
  if (s.t === 'w' && !read) {
    if (s.pipe.readers === 0) return [0, 1];
    return s.pipe.size < PIPE_CAP ? [PIPE_CAP - s.pipe.size, 0] : null;
  }
  if (s.t === 'tty' && read) return s.tty.pollRead();
  return [0, 0];
}

function fdstat(p, e) {
  const b = new Uint8Array(24);
  const v = new DataView(b.buffer);
  let ft, flags = 0, base, inh;
  if (e.k === 'stdio') {
    ft = p.stdio[e.slot].t === 'tty' ? FT.CHAR : FT.UNKNOWN;
    base = inh = e.slot === 0 ? FD_READ : FD_WRITE;
  } else if (e.k === 'dir') {
    ft = FT.DIR;
    if (e.preopen !== null) [base, inh] = [PREOPEN_RIGHTS, PREOPEN_INHERITING];
    else base = inh = ALL_RIGHTS & ~(FD_SEEK | FD_FILESTAT_SET_SIZE | PATH_FILESTAT_SET_SIZE);
  } else {
    ft = FT.FILE;
    base = ALL_RIGHTS;
    if (!e.f.read) base &= ~(FD_READ | FD_READDIR);
    if (!e.f.write) base &= ~FD_WRITE;
    inh = base;
    if (e.f.append) flags |= FDFLAG_APPEND;
  }
  v.setUint8(0, ft);
  v.setUint16(2, flags, true);
  v.setBigUint64(8, base, true);
  v.setBigUint64(16, inh, true);
  return b;
}

function setTimes(n, atim, mtim, fst) {
  if ((fst & 1 && fst & 2) || (fst & 4 && fst & 8)) throw E.INVAL;
  const now = nowNs();
  if (fst & 1) n.atime = BigInt(atim);
  if (fst & 2) n.atime = now;
  if (fst & 4) n.mtime = BigInt(mtim);
  if (fst & 8) n.mtime = now;
}

const isDescendantDir = (n, of) => {
  for (let x = n; x; x = x.parent === x ? null : x.parent) if (x === of) return true;
  return false;
};

/** Call handlers, by op name. */
export const wasiOps = {
  fd_write(k, p, [fd], d) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return e.slot === 0 ? E.BADF : writeStdio(k, p.stdio[e.slot], d);
    if (e.k === 'dir') return E.BADF;
    return writeFile(k, e.f, d);
  },

  fd_read(k, p, [fd, max]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return e.slot === 0 ? readStdio(p.stdio[0], max) : E.BADF;
    if (e.k === 'dir') return E.ISDIR;
    return readFile(e.f, max);
  },

  fd_pread(k, p, [fd, max, offset]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return E.SPIPE;
    if (e.k === 'dir') return E.ISDIR;
    if (!e.f.read) return E.BADF;
    return { data: kRead(e.f.node, Number(offset), max) };
  },

  fd_pwrite(k, p, [fd, offset], d) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return E.SPIPE;
    if (e.k === 'dir' || !e.f.write) return E.BADF;
    k.vfs.write(e.f.node, Number(offset), d);
    return { vals: [d.length] };
  },

  fd_close(k, p, [fd]) {
    const e = fdOf(p, fd);
    p.fds.delete(fd);
    if (e.k === 'file') closeFile(e.f);
    return 0;
  },

  fd_renumber(k, p, [from, to]) {
    const e = fdOf(p, from);
    const old = fdOf(p, to);
    if (from === to) return 0;
    if (old.k === 'file') closeFile(old.f);
    p.fds.set(to, e);
    p.fds.delete(from);
    return 0;
  },

  fd_fdstat_get(k, p, [fd]) {
    return { data: fdstat(p, fdOf(p, fd)) };
  },

  fd_fdstat_set_flags(k, p, [fd, flags]) {
    const e = fdOf(p, fd);
    if (e.k === 'file') e.f.append = !!(flags & FDFLAG_APPEND);
    return 0;
  },

  fd_filestat_get(k, p, [fd]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') {
      const b = filestat(null);
      b[16] = p.stdio[e.slot].t === 'tty' ? FT.CHAR : FT.UNKNOWN;
      return { data: b };
    }
    return { data: filestat(e.k === 'dir' ? e.node : e.f.node) };
  },

  fd_filestat_set_size(k, p, [fd, size]) {
    const e = fdOf(p, fd);
    if (e.k === 'dir') return E.ISDIR;
    if (e.k !== 'file' || !e.f.write) return E.BADF;
    k.vfs.truncate(e.f.node, Number(size));
    return 0;
  },

  fd_filestat_set_times(k, p, [fd, atim, mtim, fst]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return E.BADF;
    if (e.k === 'dir' ? !e.rw : !e.f.write) return E.PERM;
    const n = e.k === 'dir' ? e.node : e.f.node;
    setTimes(n, atim, mtim, fst);
    k.vfs.changed(n);
    return 0;
  },

  fd_seek(k, p, [fd, offset, whence]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return E.SPIPE;
    if (e.k === 'dir') return E.BADF;
    const base = whence === 0 ? 0 : whence === 1 ? e.f.pos : whence === 2 ? e.f.node.size : NaN;
    const pos = base + Number(offset);
    if (!(pos >= 0) || pos > Number.MAX_SAFE_INTEGER) return E.INVAL;
    e.f.pos = pos;
    return { data: u64(pos) };
  },

  fd_tell(k, p, [fd]) {
    const e = fdOf(p, fd);
    if (e.k === 'stdio') return E.SPIPE;
    if (e.k === 'dir') return E.BADF;
    return { data: u64(e.f.pos) };
  },

  fd_sync(k, p, [fd]) { fdOf(p, fd); return 0; },
  fd_datasync(k, p, [fd]) { fdOf(p, fd); return 0; },
  fd_advise(k, p, [fd]) { fdOf(p, fd); return 0; },

  fd_allocate(k, p, [fd, offset, len]) {
    const e = fdOf(p, fd);
    if (e.k !== 'file' || !e.f.write) return E.BADF;
    const end = Number(offset) + Number(len);
    if (end > e.f.node.size) k.vfs.truncate(e.f.node, end);
    return 0;
  },

  fd_prestat_get(k, p, [fd]) {
    const e = fdOf(p, fd);
    if (e.k !== 'dir' || e.preopen === null) return E.BADF;
    const b = new Uint8Array(8);
    new DataView(b.buffer).setUint32(4, enc.encode(e.preopen).length, true);
    return { data: b };
  },

  fd_prestat_dir_name(k, p, [fd, len]) {
    const e = fdOf(p, fd);
    if (e.k !== 'dir' || e.preopen === null) return E.BADF;
    const name = enc.encode(e.preopen);
    if (name.length > len) return E.NAMETOOLONG;
    return { data: name };
  },

  fd_readdir(k, p, [fd, bufLen, cookie]) {
    const e = fdOf(p, fd);
    if (e.k === 'file') return E.NOTDIR;
    if (e.k !== 'dir') return E.BADF;
    const dir = e.node;
    const entries = [['.', dir], ['..', dir.parent ?? dir], ...[...dir.children].sort((a, b) => (a[0] < b[0] ? -1 : 1))];
    const out = [];
    let size = 0;
    for (let i = Number(cookie); i < entries.length && size < bufLen; i++) {
      const [name, n] = entries[i];
      const nb = enc.encode(name);
      const ent = new Uint8Array(24 + nb.length);
      const v = new DataView(ent.buffer);
      v.setBigUint64(0, BigInt(i + 1), true);
      v.setBigUint64(8, BigInt(n.ino), true);
      v.setUint32(16, nb.length, true);
      v.setUint8(20, n.filetype);
      ent.set(nb, 24);
      const take = Math.min(ent.length, bufLen - size);
      out.push(take === ent.length ? ent : ent.subarray(0, take));
      size += take;
    }
    const data = new Uint8Array(size);
    let at = 0;
    for (const x of out) data.set(x, at), (at += x.length);
    return { data };
  },

  path_create_directory(k, p, [fd, path]) {
    const d = dirOf(p, fd);
    writable(d);
    const w = k.vfs.walkAt(d.node, path, false);
    if (w.node || w.name === null) return E.EXIST;
    checkRw(w.path);
    k.vfs.link(w.parent, w.name, new Node('dir'));
    return 0;
  },

  path_filestat_get(k, p, [fd, flags, path]) {
    const d = dirOf(p, fd);
    const w = k.vfs.walkAt(d.node, path, !!(flags & LOOKUP_FOLLOW));
    if (!w.node) return E.NOENT;
    return { data: filestat(w.node) };
  },

  path_filestat_set_times(k, p, [fd, flags, path, atim, mtim, fst]) {
    const d = dirOf(p, fd);
    writable(d);
    const w = k.vfs.walkAt(d.node, path, !!(flags & LOOKUP_FOLLOW));
    if (!w.node) return E.NOENT;
    checkRw(w.path);
    setTimes(w.node, atim, mtim, fst);
    k.vfs.changed(w.node);
    return 0;
  },

  path_link(k, p, [ofd, oflags, opath, nfd, npath]) {
    const od = dirOf(p, ofd);
    const nd = dirOf(p, nfd);
    // As wasmtime: both directories writable, so a read-only file (/bin,
    // /etc) never gets a second, writable name.
    writable(od);
    writable(nd);
    const src = k.vfs.walkAt(od.node, opath, !!(oflags & LOOKUP_FOLLOW));
    if (!src.node) return E.NOENT;
    if (src.node.type === 'dir') return E.PERM;
    checkRw(src.path);
    const dst = k.vfs.walkAt(nd.node, npath, false);
    if (dst.node || dst.name === null) return E.EXIST;
    checkRw(dst.path);
    src.node.nlink++;
    k.vfs.link(dst.parent, dst.name, src.node);
    return 0;
  },

  path_open(k, p, [fd, dirflags, path, oflags, rights, fdflags]) {
    const d = dirOf(p, fd);
    let read = (rights & FD_READ) !== 0n;
    let write = (rights & FD_WRITE) !== 0n;
    const create = !!(oflags & O_CREAT), trunc = !!(oflags & O_TRUNC);
    if (oflags & O_DIRECTORY && oflags & (O_CREAT | O_EXCL | O_TRUNC)) return E.INVAL;
    if (create || trunc) write = true;
    if (!write) read = true;
    if (write && !d.rw) return E.PERM;
    // Sync flags are not supported by wasmtime's cap-primitives either.
    if (fdflags & (2 | 8 | 16)) return E.NOTSUP;
    const w = k.vfs.walkAt(d.node, path, !!(dirflags & LOOKUP_FOLLOW));
    let n = w.node;
    if (!n) {
      if (!create) return E.NOENT;
      checkRw(w.path);
      n = new Node('file');
      k.vfs.link(w.parent, w.name, n);
    } else {
      if (create && oflags & O_EXCL) return E.EXIST;
      if (n.type === 'symlink') return E.LOOP;
      if (n.type === 'dir') {
        if (write) return E.ISDIR;
        return { vals: [allocFd(p, { k: 'dir', node: n, rw: d.rw, preopen: null })] };
      }
      if (oflags & O_DIRECTORY) return E.NOTDIR;
      if (write) checkRw(w.path);
      if (trunc) k.vfs.truncate(n, 0);
    }
    const f = { node: n, pos: 0, read, write, append: !!(fdflags & FDFLAG_APPEND), refs: 1 };
    return { vals: [allocFd(p, { k: 'file', f })] };
  },

  path_readlink(k, p, [fd, path, bufLen]) {
    const d = dirOf(p, fd);
    const w = k.vfs.walkAt(d.node, path, false);
    if (!w.node) return E.NOENT;
    if (w.node.type !== 'symlink') return E.INVAL;
    return { data: enc.encode(w.node.target).subarray(0, bufLen) };
  },

  path_remove_directory(k, p, [fd, path]) {
    const d = dirOf(p, fd);
    writable(d);
    const w = k.vfs.walkAt(d.node, path, false);
    if (w.name === null) return E.INVAL;
    if (!w.node) return E.NOENT;
    if (w.node.type !== 'dir') return E.NOTDIR;
    if (w.node.children.size) return E.NOTEMPTY;
    checkRw(w.path);
    k.vfs.unlink(w.parent, w.name);
    return 0;
  },

  path_rename(k, p, [fd, oldPath, nfd, newPath]) {
    const od = dirOf(p, fd);
    const nd = dirOf(p, nfd);
    writable(od);
    writable(nd);
    const src = k.vfs.walkAt(od.node, oldPath, false);
    if (src.name === null) return E.INVAL;
    if (!src.node) return E.NOENT;
    const dst = k.vfs.walkAt(nd.node, newPath, false);
    if (dst.name === null) return E.INVAL;
    checkRw(src.path);
    checkRw(dst.path);
    if (src.node === dst.node) return 0;
    if (src.node.type === 'dir') {
      if (dst.node && dst.node.type !== 'dir') return E.NOTDIR;
      if (dst.node?.children.size) return E.NOTEMPTY;
      if (isDescendantDir(dst.parent, src.node)) return E.INVAL;
    } else if (dst.node?.type === 'dir') {
      return E.ISDIR;
    }
    if (dst.node) k.vfs.unlink(dst.parent, dst.name);
    const n = src.node;
    k.vfs.unlink(src.parent, src.name);
    n.nlink++;
    k.vfs.link(dst.parent, dst.name, n);
    return 0;
  },

  path_symlink(k, p, [target, fd, path]) {
    const d = dirOf(p, fd);
    writable(d);
    if (target.includes('\0')) return E.INVAL;
    // As wasmtime: no absolute targets, which the kernel's own lookups
    // (spawn, the file manager) would follow from "/".
    if (target.startsWith('/')) return E.PERM;
    const w = k.vfs.walkAt(d.node, path, false);
    if (w.node || w.name === null) return E.EXIST;
    checkRw(w.path);
    const n = new Node('symlink');
    n.target = target;
    k.vfs.link(w.parent, w.name, n);
    return 0;
  },

  path_unlink_file(k, p, [fd, path]) {
    const d = dirOf(p, fd);
    writable(d);
    const w = k.vfs.walkAt(d.node, path, false);
    if (w.name === null) return E.ISDIR;
    if (!w.node) return E.NOENT;
    if (w.node.type === 'dir') return E.ISDIR;
    checkRw(w.path);
    k.vfs.unlink(w.parent, w.name);
    return 0;
  },

  /**
   * poll_oneoff with at least one fd subscription (clock-only polls are
   * answered in the guest). As crates/core/src/abi.rs: fds 0-2 wait on the
   * process's stdio, other fds are always ready.
   */
  poll_oneoff(k, p, [nsubs], raw) {
    const v = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
    const subs = [];
    const now = epochMs();
    for (let i = 0; i < nsubs; i++) {
      const o = i * 48;
      const tag = v.getUint8(o + 8);
      if (tag === 0) {
        const deadline = clockDeadline(v.getUint32(o + 16, true), v.getBigUint64(o + 24, true), v.getUint16(o + 40, true) & 1, now);
        if (deadline === null) return E.INVAL;
        subs.push({ o, tag, deadline });
      } else if (tag === 1 || tag === 2) {
        subs.push({ o, tag, fd: v.getUint32(o + 16, true) });
      } else {
        return E.INVAL;
      }
    }
    const next = Math.min(...subs.filter((s) => s.tag === 0).map((s) => s.deadline));
    if (Number.isFinite(next)) k.timer(p, next - now);
    return () => {
      const t = epochMs();
      const events = [];
      for (const s of subs) {
        let ready = null;
        if (s.tag === 0) ready = s.deadline <= t ? [0, 0] : null;
        else ready = s.fd <= 2 ? pollReady(p.stdio[s.fd], s.tag === 1) : [0, 0];
        if (ready) events.push([s, ready]);
      }
      if (!events.length) return BLOCK;
      const out = new Uint8Array(events.length * 32);
      const ov = new DataView(out.buffer);
      events.forEach(([s, [nbytes, flags]], j) => {
        out.set(raw.subarray(s.o, s.o + 8), j * 32);
        ov.setUint8(j * 32 + 10, s.tag);
        ov.setBigUint64(j * 32 + 16, BigInt(nbytes), true);
        ov.setUint16(j * 32 + 24, flags, true);
      });
      return { data: out };
    };
  },
};

/** Milliseconds since the epoch, sub-millisecond: the time base of both WASI clocks here. */
export const epochMs = () => performance.timeOrigin + performance.now();

/**
 * When a clock subscription fires, in epochMs; Infinity if never, null for
 * an unknown clock. Realtime and monotonic share one time base here.
 */
export function clockDeadline(clock, timeout, abstime, now) {
  if (clock > 3) return null;
  const ms = Number(timeout) / 1e6;
  return abstime ? ms : now + ms;
}
