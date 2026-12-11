// Constants shared by the kernel worker and the guest workers:
// WASI preview1 errno values and the per-process call channel layout.

/** WASI preview1 errno values (abi/lnx_proc.h uses the same numbers). */
export const E = Object.freeze({
  SUCCESS: 0, TOOBIG: 1, ACCES: 2, AGAIN: 6, BADF: 8, CHILD: 12, EXIST: 20,
  FAULT: 21, FBIG: 22, ILSEQ: 25, INVAL: 28, IO: 29, ISDIR: 31, LOOP: 32,
  MFILE: 33, NAMETOOLONG: 37, NOENT: 44, NOEXEC: 45, NOSYS: 52, NOTDIR: 54,
  NOTEMPTY: 55, NOTSUP: 58, NOTTY: 59, PERM: 63, PIPE: 64, SPIPE: 70,
  XDEV: 75, NOTCAPABLE: 76,
});

export const SIGHUP = 1;
export const SIGINT = 2;
export const SIGKILL = 9;

/** WASI filetype values. */
export const FT = Object.freeze({ UNKNOWN: 0, CHAR: 2, DIR: 3, FILE: 4, SYMLINK: 7 });

/*
 * The call channel: one SharedArrayBuffer per process. The guest posts a
 * request message to the kernel worker, then blocks in Atomics.wait on
 * STATE until the kernel writes the answer here (or sets KILL).
 *
 *   i32[STATE]  0 = waiting, 1 = answer ready
 *   i32[KILL]   signal number once killed (0 = alive)
 *   i32[RET]    errno (or count, for calls documented so)
 *   i32[LEN]    data bytes in this answer
 *   i32[TOTAL]  data bytes in the whole answer (more than LEN: ask for "more")
 *   i32[VALS..VALS+7]  small results (fd, pid, sizes)
 *   bytes HEADER..HEADER+CHUNK: data
 */
export const STATE = 0, KILL = 1, RET = 2, LEN = 3, TOTAL = 4, VALS = 5, NVALS = 8;
export const HEADER = 64;
export const CHUNK = 64 * 1024;
export const CHANNEL_BYTES = HEADER + CHUNK;
