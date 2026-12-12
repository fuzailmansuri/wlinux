// The guest worker: runs one process's wasm32-wasip1 module. Calls that
// need the kernel (files, pipes, terminals, processes, windows) are posted
// to the kernel worker and answered through the process's SharedArrayBuffer
// channel (abi.js) while this worker blocks in Atomics.wait. Guest memory is
// not shared: data is copied in, and answers come back in 64 KiB chunks.
// Args, environment, clocks, random, sleep and exit are answered here.
//
// Every pointer and length comes from the guest and is hostile: each is
// range-checked (EFAULT), never trusted.

import { CHUNK, E, HEADER, KILL, LEN, NVALS, RET, STATE, TOTAL, VALS } from './abi.js';

const PATH_MAX = 4096;
const TITLE_MAX = 1024;
const ARGS_MAX = 1 << 20;
// Linux's IOV_MAX, and a bound on poll_oneoff subscriptions (wasi-libc's
// poll makes at most two per fd, plus a timeout): past them EINVAL, so a
// guest cannot make this worker or the kernel build arrays of millions.
const IOV_MAX = 1024;
const SUBS_MAX = 4096;

/** proc_exit unwinds the guest with this. */
class Exit {
  constructor(code) { this.code = code; }
}
/** Thrown at any call once the process was killed. */
const KILLED = new Error('killed');

let ch, chData, mem, pid, gfx;
/** @type {Uint8Array[]} */
let args = [], env = [];
const enc = new TextEncoder();
const utf8 = new TextDecoder('utf-8', { fatal: true });

/** This file's build, which must be the kernel's (proc.js; scripts/web build writes build.js). */
const BUILD = import('./build.js').then((m) => m.BUILD, () => 'dev');

let started = false;
self.onmessage = (e) => {
  if (e.data?.t !== 'start' || (started && !e.data.bytes)) return;
  started = true;
  run(e.data);
};
// A module that arrived as a clone this browser cannot read: ask for bytes.
self.onmessageerror = () => self.postMessage({ t: 'nobytes' });

async function run(m) {
  if (m.build !== (await BUILD)) {
    // A page left open across a deploy: the kernel is older code than this file.
    self.postMessage({ t: 'stale' });
    self.close();
    return;
  }
  ch = new Int32Array(m.sab, 0, HEADER / 4);
  chData = new Uint8Array(m.sab, HEADER, CHUNK);
  pid = m.pid;
  gfx = m.gfx;
  args = m.argv.map((s) => enc.encode(s));
  env = m.env.map((s) => enc.encode(s));
  let instance;
  try {
    const module = m.module ?? (await WebAssembly.compile(m.bytes));
    instance = await WebAssembly.instantiate(module, imports());
    mem = instance.exports.memory;
    if (!(mem instanceof WebAssembly.Memory) || typeof instance.exports._start !== 'function') {
      throw new Error('no memory or _start export');
    }
  } catch (err) {
    self.postMessage({ t: 'fail', error: String(err?.message ?? err) });
    self.close();
    return;
  }
  let result;
  try {
    rpc({ t: 'ready' });
    instance.exports._start();
    result = { t: 'exit', code: 0 };
  } catch (err) {
    if (err instanceof Exit) result = { t: 'exit', code: err.code };
    else if (err === KILLED) result = { t: 'exit', killed: true };
    else result = { t: 'exit', trap: String(err?.stack ?? err) };
  }
  if (Atomics.load(ch, KILL)) result = { t: 'exit', killed: true };
  self.postMessage(result);
  self.close();
}

// ------------------------------------------------------------ the channel

function checkKill() {
  if (Atomics.load(ch, KILL)) throw KILLED;
}

/** Posts `msg` and blocks until the kernel answers (or kills us). */
function rpc(msg, transfer) {
  checkKill();
  Atomics.store(ch, STATE, 0);
  self.postMessage(msg, transfer);
  for (;;) {
    Atomics.wait(ch, STATE, 0);
    checkKill();
    if (Atomics.load(ch, STATE) === 1) return;
  }
}

/**
 * A kernel call: op name, plain arguments, optional input bytes.
 * @returns {{ret: number, vals: Int32Array, data: Uint8Array}}
 */
function call(op, a, d) {
  rpc({ t: 'call', op, a, d }, d ? [d.buffer] : undefined);
  const ret = ch[RET];
  const vals = ch.slice(VALS, VALS + NVALS);
  const total = ch[TOTAL];
  const data = new Uint8Array(total);
  let got = ch[LEN];
  data.set(chData.subarray(0, got));
  while (got < total) {
    rpc({ t: 'more' });
    const n = ch[LEN];
    if (n === 0) break;
    data.set(chData.subarray(0, n), got);
    got += n;
  }
  return { ret, vals, data };
}

// ------------------------------------------------------------ guest memory

const U = (x) => x >>> 0;
const u8 = () => new Uint8Array(mem.buffer);
const dv = () => new DataView(mem.buffer);

/** EFAULT unless [ptr, ptr+len) lies inside guest memory. */
function chk(ptr, len) {
  if (ptr + len > mem.buffer.byteLength) throw E.FAULT;
}

function put(ptr, bytes) {
  chk(ptr, bytes.length);
  u8().set(bytes, ptr);
}

function putU32(ptr, v) {
  chk(ptr, 4);
  dv().setUint32(ptr, v >>> 0, true);
}

/** A WASI path argument: EILSEQ if not UTF-8. */
function path(ptr, len) {
  ptr = U(ptr);
  len = U(len);
  if (len > PATH_MAX) throw E.NAMETOOLONG;
  chk(ptr, len);
  try {
    return utf8.decode(u8().subarray(ptr, ptr + len));
  } catch {
    throw E.ILSEQ;
  }
}

/** An lnx_* string argument (crates/core abi.rs `text`). */
function text(ptr, len, max) {
  ptr = U(ptr);
  len = U(len);
  if (len > max) throw E.INVAL;
  chk(ptr, len);
  let s;
  try {
    s = utf8.decode(u8().subarray(ptr, ptr + len));
  } catch {
    throw E.INVAL;
  }
  if (s.includes('\0')) throw E.INVAL;
  return s;
}

/** `count` NUL-terminated UTF-8 strings back to back (abi.rs `strings`). */
function strings(ptr, len, count) {
  ptr = U(ptr);
  len = U(len);
  count = U(count);
  if (len > ARGS_MAX) throw E.INVAL;
  chk(ptr, len);
  const b = u8().slice(ptr, ptr + len);
  const out = [];
  let at = 0;
  for (let i = 0; i < count; i++) {
    const end = b.indexOf(0, at);
    if (end < 0) throw E.INVAL;
    try {
      out.push(utf8.decode(b.subarray(at, end)));
    } catch {
      throw E.INVAL;
    }
    at = end + 1;
  }
  return out;
}

/** The iovecs at `iovs` as [ptr, len] pairs (EFAULT if any is out of range). */
function iovecs(iovs, n) {
  iovs = U(iovs);
  n = U(n);
  if (n > IOV_MAX) throw E.INVAL;
  chk(iovs, n * 8);
  const v = dv();
  const out = [];
  for (let i = 0; i < n; i++) {
    const p = v.getUint32(iovs + i * 8, true);
    const l = v.getUint32(iovs + i * 8 + 4, true);
    chk(p, l);
    out.push([p, l]);
  }
  return out;
}

/** Up to one chunk of the bytes the iovecs point at. */
function gather(vecs) {
  let total = 0;
  for (const [, l] of vecs) total += l;
  const out = new Uint8Array(Math.min(total, CHUNK));
  const m = u8();
  let at = 0;
  for (const [p, l] of vecs) {
    const take = Math.min(l, out.length - at);
    out.set(m.subarray(p, p + take), at);
    at += take;
    if (at === out.length) break;
  }
  return out;
}

function scatter(vecs, data) {
  const m = u8();
  let at = 0;
  for (const [p, l] of vecs) {
    if (at >= data.length) break;
    const take = Math.min(l, data.length - at);
    m.set(data.subarray(at, at + take), p);
    at += take;
  }
}

const capacity = (vecs) => Math.min(CHUNK, vecs.reduce((n, [, l]) => n + l, 0));

// ------------------------------------------------------------ clocks

let lastMono = 0;
/** Both clocks count nanoseconds since the epoch (one time base for poll_oneoff deadlines). */
function nowNs(clock) {
  let ms = performance.timeOrigin + performance.now();
  if (clock !== 0) {
    ms = Math.max(ms, lastMono);
    lastMono = ms;
  }
  return BigInt(Math.round(ms * 1e6));
}

function epochMs() {
  return performance.timeOrigin + performance.now();
}

// ------------------------------------------------------------ imports

/** A kernel call that returns only an errno. */
const errnoOf = (r) => r.ret;

/** Wraps an implementation: kill check first; errnos thrown as numbers are returned. */
function sys(f) {
  return (...a) => {
    checkKill();
    try {
      return f(...a);
    } catch (e) {
      if (typeof e === 'number') return e;
      throw e;
    }
  };
}

/** Writes a fixed-size answer (fdstat, filestat, offsets) to `ptr`. */
function callInto(ptr, size, op, a) {
  ptr = U(ptr);
  chk(ptr, size);
  const r = call(op, a);
  if (r.ret) return r.ret;
  put(ptr, r.data.subarray(0, size));
  return 0;
}

function imports() {
  const wasi = {
    args_sizes_get: (argc, size) => {
      putU32(U(argc), args.length);
      putU32(U(size), args.reduce((n, a) => n + a.length + 1, 0));
      return 0;
    },
    args_get: (argv, buf) => listGet(args, U(argv), U(buf)),
    environ_sizes_get: (count, size) => {
      putU32(U(count), env.length);
      putU32(U(size), env.reduce((n, a) => n + a.length + 1, 0));
      return 0;
    },
    environ_get: (ptrs, buf) => listGet(env, U(ptrs), U(buf)),
    clock_res_get: (id, ret) => {
      if (U(id) > 3) return E.INVAL;
      chk(U(ret), 8);
      dv().setBigUint64(U(ret), 1000n, true);
      return 0;
    },
    clock_time_get: (id, _precision, ret) => {
      if (U(id) > 3) return E.INVAL;
      chk(U(ret), 8);
      dv().setBigUint64(U(ret), nowNs(U(id)), true);
      return 0;
    },
    random_get: (buf, len) => {
      buf = U(buf);
      len = U(len);
      chk(buf, len);
      const m = u8();
      for (let i = 0; i < len; i += 65536) crypto.getRandomValues(m.subarray(buf + i, buf + Math.min(len, i + 65536)));
      return 0;
    },
    proc_exit: (code) => {
      throw new Exit(code & 0xff);
    },
    proc_raise: () => E.NOSYS,
    sched_yield: () => 0,

    fd_write: (fd, iovs, n, ret) => {
      chk(U(ret), 4);
      const data = gather(iovecs(iovs, n));
      const r = call('fd_write', [U(fd)], data);
      if (r.ret) return r.ret;
      putU32(U(ret), r.vals[0]);
      return 0;
    },
    fd_pwrite: (fd, iovs, n, offset, ret) => {
      chk(U(ret), 4);
      const data = gather(iovecs(iovs, n));
      const r = call('fd_pwrite', [U(fd), offset], data);
      if (r.ret) return r.ret;
      putU32(U(ret), r.vals[0]);
      return 0;
    },
    fd_read: (fd, iovs, n, ret) => {
      chk(U(ret), 4);
      const vecs = iovecs(iovs, n);
      const r = call('fd_read', [U(fd), capacity(vecs)]);
      if (r.ret) return r.ret;
      scatter(vecs, r.data);
      putU32(U(ret), r.data.length);
      return 0;
    },
    fd_pread: (fd, iovs, n, offset, ret) => {
      chk(U(ret), 4);
      const vecs = iovecs(iovs, n);
      const r = call('fd_pread', [U(fd), capacity(vecs), offset]);
      if (r.ret) return r.ret;
      scatter(vecs, r.data);
      putU32(U(ret), r.data.length);
      return 0;
    },
    fd_close: (fd) => errnoOf(call('fd_close', [U(fd)])),
    fd_renumber: (from, to) => errnoOf(call('fd_renumber', [U(from), U(to)])),
    fd_fdstat_get: (fd, ret) => callInto(ret, 24, 'fd_fdstat_get', [U(fd)]),
    fd_fdstat_set_flags: (fd, flags) => errnoOf(call('fd_fdstat_set_flags', [U(fd), flags & 0xffff])),
    fd_fdstat_set_rights: () => E.NOTSUP,
    fd_filestat_get: (fd, ret) => callInto(ret, 64, 'fd_filestat_get', [U(fd)]),
    fd_filestat_set_size: (fd, size) => errnoOf(call('fd_filestat_set_size', [U(fd), size])),
    fd_filestat_set_times: (fd, atim, mtim, fst) => errnoOf(call('fd_filestat_set_times', [U(fd), atim, mtim, fst & 0xffff])),
    fd_seek: (fd, offset, whence, ret) => callInto(ret, 8, 'fd_seek', [U(fd), offset, whence & 0xff]),
    fd_tell: (fd, ret) => callInto(ret, 8, 'fd_tell', [U(fd)]),
    fd_sync: (fd) => errnoOf(call('fd_sync', [U(fd)])),
    fd_datasync: (fd) => errnoOf(call('fd_datasync', [U(fd)])),
    fd_advise: (fd) => errnoOf(call('fd_advise', [U(fd)])),
    fd_allocate: (fd, offset, len) => errnoOf(call('fd_allocate', [U(fd), offset, len])),
    fd_prestat_get: (fd, ret) => callInto(ret, 8, 'fd_prestat_get', [U(fd)]),
    fd_prestat_dir_name: (fd, buf, len) => {
      buf = U(buf);
      len = U(len);
      chk(buf, len);
      const r = call('fd_prestat_dir_name', [U(fd), len]);
      if (r.ret) return r.ret;
      put(buf, r.data);
      return 0;
    },
    fd_readdir: (fd, buf, len, cookie, ret) => {
      buf = U(buf);
      len = U(len);
      chk(buf, len);
      chk(U(ret), 4);
      const r = call('fd_readdir', [U(fd), len, cookie]);
      if (r.ret) return r.ret;
      put(buf, r.data);
      putU32(U(ret), r.data.length);
      return 0;
    },

    path_create_directory: (fd, p, l) => errnoOf(call('path_create_directory', [U(fd), path(p, l)])),
    path_filestat_get: (fd, flags, p, l, ret) => {
      ret = U(ret);
      chk(ret, 64);
      return callInto(ret, 64, 'path_filestat_get', [U(fd), U(flags), path(p, l)]);
    },
    path_filestat_set_times: (fd, flags, p, l, atim, mtim, fst) =>
      errnoOf(call('path_filestat_set_times', [U(fd), U(flags), path(p, l), atim, mtim, fst & 0xffff])),
    path_link: (ofd, oflags, op, ol, nfd, np, nl) =>
      errnoOf(call('path_link', [U(ofd), U(oflags), path(op, ol), U(nfd), path(np, nl)])),
    path_open: (fd, dirflags, p, l, oflags, rights, _inheriting, fdflags, ret) => {
      ret = U(ret);
      chk(ret, 4);
      const r = call('path_open', [U(fd), U(dirflags), path(p, l), oflags & 0xffff, rights, fdflags & 0xffff]);
      if (r.ret) return r.ret;
      putU32(ret, r.vals[0]);
      return 0;
    },
    path_readlink: (fd, p, l, buf, len, ret) => {
      buf = U(buf);
      len = U(len);
      chk(buf, len);
      chk(U(ret), 4);
      const r = call('path_readlink', [U(fd), path(p, l), len]);
      if (r.ret) return r.ret;
      put(buf, r.data);
      putU32(U(ret), r.data.length);
      return 0;
    },
    path_remove_directory: (fd, p, l) => errnoOf(call('path_remove_directory', [U(fd), path(p, l)])),
    path_rename: (fd, op, ol, nfd, np, nl) => errnoOf(call('path_rename', [U(fd), path(op, ol), U(nfd), path(np, nl)])),
    path_symlink: (op, ol, fd, np, nl) => errnoOf(call('path_symlink', [path(op, ol), U(fd), path(np, nl)])),
    path_unlink_file: (fd, p, l) => errnoOf(call('path_unlink_file', [U(fd), path(p, l)])),

    poll_oneoff,

    sock_accept: () => E.NOTSUP,
    sock_recv: () => E.NOTSUP,
    sock_send: () => E.NOTSUP,
    sock_shutdown: () => E.NOTSUP,
  };

  const proc = {
    spawn: (p, pl, argv, argvLen, argc, envp, envLen, envc, cwd, cwdLen, stdio, retPid) => {
      retPid = U(retPid);
      chk(retPid, 4);
      const file = text(p, pl, PATH_MAX);
      if (!file) return E.NOENT;
      const av = strings(argv, argvLen, argc);
      const ev = strings(envp, envLen, envc).map((s) => {
        const i = s.indexOf('=');
        if (i <= 0) throw E.INVAL;
        return [s.slice(0, i), s.slice(i + 1)];
      });
      const dir = text(cwd, cwdLen, PATH_MAX);
      stdio = U(stdio);
      chk(stdio, 60);
      const v = dv();
      const slots = [0, 1, 2].map((i) => {
        const f = (j) => v.getUint32(stdio + i * 20 + j * 4, true);
        const kind = f(0);
        if (kind > 3) throw E.INVAL;
        return { kind, handle: f(1), path: kind === 3 ? text(f(2), f(3), PATH_MAX) : '', flags: f(4) };
      });
      const r = call('spawn', [{ path: file, argv: av, env: ev, cwd: dir, stdio: slots }]);
      if (r.ret) return r.ret;
      putU32(retPid, r.vals[0]);
      return 0;
    },
    wait: (wpid, flags, retPid, retStatus) => {
      if (U(flags) & ~1 || (wpid !== -1 && wpid <= 0)) return E.INVAL;
      chk(U(retPid), 4);
      chk(U(retStatus), 4);
      const r = call('wait', [wpid, U(flags)]);
      if (r.ret) return r.ret;
      putU32(U(retPid), r.vals[0]);
      putU32(U(retStatus), r.vals[1]);
      return 0;
    },
    kill: (kpid, sig) => {
      if (U(sig) > 64 || kpid <= 0) return E.INVAL;
      return errnoOf(call('kill', [kpid, U(sig)]));
    },
    getpid: () => pid,
    pipe: (ret) => {
      chk(U(ret), 8);
      const r = call('pipe', []);
      if (r.ret) return r.ret;
      putU32(U(ret), r.vals[0]);
      putU32(U(ret) + 4, r.vals[1]);
      return 0;
    },
    handle_read: (h, buf, len, ret) => {
      buf = U(buf);
      len = U(len);
      chk(buf, len);
      chk(U(ret), 4);
      const r = call('handle_read', [U(h), Math.min(len, CHUNK)]);
      if (r.ret) return r.ret;
      put(buf, r.data);
      putU32(U(ret), r.data.length);
      return 0;
    },
    handle_write: (h, buf, len, ret) => {
      buf = U(buf);
      len = U(len);
      chk(U(ret), 4);
      chk(buf, len);
      // In chunks; all of it, like write_blocking (fewer only if the reader goes away).
      let done = 0;
      do {
        const n = Math.min(CHUNK, len - done);
        const r = call('handle_write', [U(h)], u8().slice(buf + done, buf + done + n));
        if (r.ret) {
          if (done === 0) return r.ret;
          break;
        }
        done += r.vals[0];
        if (r.vals[0] < n) break;
      } while (done < len);
      putU32(U(ret), done);
      return 0;
    },
    handle_close: (h) => errnoOf(call('handle_close', [U(h)])),
    proc_list: (buf, len, ret) => {
      const r = call('proc_list', []);
      if (r.ret) return r.ret;
      putU32(U(ret), r.data.length);
      if (r.data.length > U(len)) return E.INVAL;
      put(U(buf), r.data);
      return 0;
    },
  };

  const tty = {
    get_size: (fd, retCols, retRows) => {
      const r = call('tty_get_size', [U(fd)]);
      if (r.ret) return r.ret;
      chk(U(retCols), 4);
      chk(U(retRows), 4);
      putU32(U(retCols), r.vals[0]);
      putU32(U(retRows), r.vals[1]);
      return 0;
    },
    set_mode: (fd, mode) => errnoOf(call('tty_set_mode', [U(fd), U(mode)])),
    set_foreground: (fpid) => errnoOf(call('tty_set_foreground', [fpid])),
  };

  const needGfx = () => {
    if (!gfx) throw E.PERM;
  };
  const gfxImports = {
    window_create: (t, tl, w, h, flags, ret) => {
      needGfx();
      const title = text(t, tl, TITLE_MAX);
      chk(U(ret), 4);
      const r = call('window_create', [title, U(w), U(h), U(flags)]);
      if (r.ret) return r.ret;
      putU32(U(ret), r.vals[0]);
      return 0;
    },
    window_destroy: (id) => {
      needGfx();
      return errnoOf(call('window_destroy', [U(id)]));
    },
    window_set_title: (id, t, tl) => {
      needGfx();
      return errnoOf(call('window_set_title', [U(id), text(t, tl, TITLE_MAX)]));
    },
    window_size: (id, rw, rh) => {
      needGfx();
      chk(U(rw), 4);
      chk(U(rh), 4);
      const r = call('window_size', [U(id)]);
      if (r.ret) return r.ret;
      putU32(U(rw), r.vals[0]);
      putU32(U(rh), r.vals[1]);
      return 0;
    },
    window_present: (id, px, w, h, stride) => {
      needGfx();
      [px, w, h, stride] = [U(px), U(w), U(h), U(stride)];
      if (stride < w * 4) return E.INVAL;
      chk(px, stride * h);
      return errnoOf(call('window_present', [U(id), w, h, stride], u8().slice(px, px + stride * h)));
    },
    /** Returns a count (1 = event written), not an errno. */
    poll_event: (timeout, ret) => {
      ret = U(ret);
      if (!gfx || ret + 32 > mem.buffer.byteLength) return 0;
      const r = call('poll_event', [timeout]);
      if (r.ret !== 1) return 0;
      put(ret, r.data.subarray(0, 32));
      return 1;
    },
    display_info: (ret) => {
      needGfx();
      return callInto(ret, 16, 'display_info', []);
    },
  };

  const wrap = (o) => Object.fromEntries(Object.entries(o).map(([k, f]) => [k, sys(f)]));
  return {
    wasi_snapshot_preview1: wrap(wasi),
    lnx_proc: wrap(proc),
    lnx_tty: wrap(tty),
    lnx_gfx: wrap(gfxImports),
  };
}

function listGet(list, ptrs, buf) {
  const size = list.reduce((n, a) => n + a.length + 1, 0);
  chk(ptrs, list.length * 4);
  chk(buf, size);
  const m = u8();
  const v = dv();
  let at = buf;
  list.forEach((s, i) => {
    v.setUint32(ptrs + i * 4, at, true);
    m.set(s, at);
    m[at + s.length] = 0;
    at += s.length + 1;
  });
  return 0;
}

/**
 * poll_oneoff. Clock-only polls (sleep) wait here, on the channel's kill
 * word, so a kill interrupts them; polls with fd subscriptions go to the kernel.
 */
function poll_oneoff(inp, out, nsubs, nevents) {
  [inp, out, nsubs, nevents] = [U(inp), U(out), U(nsubs), U(nevents)];
  if (nsubs === 0 || nsubs > SUBS_MAX) return E.INVAL;
  chk(out, nsubs * 32);
  chk(nevents, 4);
  chk(inp, nsubs * 48);
  const raw = u8().slice(inp, inp + nsubs * 48);
  const v = new DataView(raw.buffer);
  let fds = false;
  const clocks = [];
  const now = epochMs();
  for (let i = 0; i < nsubs; i++) {
    const tag = v.getUint8(i * 48 + 8);
    if (tag === 1 || tag === 2) fds = true;
    else if (tag === 0) {
      const clock = v.getUint32(i * 48 + 16, true);
      if (clock > 3) return E.INVAL;
      const ms = Number(v.getBigUint64(i * 48 + 24, true)) / 1e6;
      clocks.push({ i, deadline: v.getUint16(i * 48 + 40, true) & 1 ? ms : now + ms });
    } else return E.INVAL;
  }
  if (fds) {
    const r = call('poll_oneoff', [nsubs], raw);
    if (r.ret) return r.ret;
    put(out, r.data);
    putU32(nevents, r.data.length / 32);
    return 0;
  }
  for (;;) {
    const t = epochMs();
    const ready = clocks.filter((c) => c.deadline <= t);
    if (ready.length) {
      const ev = new Uint8Array(ready.length * 32);
      ready.forEach((c, j) => {
        ev.set(raw.subarray(c.i * 48, c.i * 48 + 8), j * 32);
      });
      put(out, ev);
      putU32(nevents, ready.length);
      return 0;
    }
    const wait = Math.min(...clocks.map((c) => c.deadline)) - t;
    Atomics.wait(ch, KILL, 0, Number.isFinite(wait) ? Math.max(0, wait) : undefined);
    checkKill();
  }
}
