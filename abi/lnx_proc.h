/*
 * lnx_proc: process control for wlinux guests (import module "lnx_proc").
 *
 * Guests are WASI preview1 core modules (wasm32-wasip1). WASI p1 cannot
 * start processes, so the host adds these imports. Pointers are offsets into
 * the caller's exported memory "memory"; lengths are in bytes. Functions
 * return a WASI preview1 errno (0 = success), unless documented otherwise.
 *
 * Pipes are HOST HANDLES, not WASI file descriptors: the caller can read and
 * write them with lnx_proc.handle_read/handle_write, pass them to a child as
 * stdio, and must close them with handle_close. Handles are private to the
 * process that owns them; they are never inherited.
 *
 * Changes to this file go through the head; bump LNX_PROC_ABI on any change.
 */
#ifndef LNX_PROC_H
#define LNX_PROC_H
#include <stdint.h>

#define LNX_PROC_ABI 1

#define LNX_IMPORT(name) __attribute__((import_module("lnx_proc"), import_name(name)))

/* WASI preview1 errno values used by wlinux host calls. */
#define LNX_ESUCCESS     0
#define LNX_EBADF        8   /* unknown handle or pid */
#define LNX_ECHILD      12   /* no such child to wait for */
#define LNX_EAGAIN       6   /* WNOHANG and the child is still running */
#define LNX_EFAULT      21   /* pointer/length outside guest memory */
#define LNX_EINVAL      28
#define LNX_EIO         29
#define LNX_ENOENT      44   /* program not found */
#define LNX_ENOEXEC     45   /* file is not a runnable wasm32-wasip1 module */
#define LNX_ENOTTY      59
#define LNX_EPERM       63   /* manifest does not grant this (e.g. no "proc") */
#define LNX_EPIPE       64   /* write to a pipe with no reader */
#define LNX_ENOTCAPABLE 76   /* path outside the caller's sandbox */

/* One stdio slot of a child (stdin, stdout or stderr). 20 bytes, all fields
 * little-endian u32. */
#define LNX_STDIO_INHERIT 0  /* same stream as the parent's slot */
#define LNX_STDIO_HANDLE  1  /* a pipe end from lnx_pipe; field: handle */
#define LNX_STDIO_NULL    2  /* /dev/null */
#define LNX_STDIO_FILE    3  /* open path (relative to the child's cwd); fields: path_ptr, path_len, flags */

#define LNX_FILE_READ     1
#define LNX_FILE_WRITE    2
#define LNX_FILE_CREATE   4
#define LNX_FILE_TRUNC    8
#define LNX_FILE_APPEND  16

typedef struct {
  uint32_t kind;      /* LNX_STDIO_* */
  uint32_t handle;    /* LNX_STDIO_HANDLE */
  uint32_t path_ptr;  /* LNX_STDIO_FILE */
  uint32_t path_len;  /* LNX_STDIO_FILE */
  uint32_t flags;     /* LNX_STDIO_FILE: LNX_FILE_* */
} lnx_stdio_t;

/*
 * Start a program.
 *   path:     absolute or cwd-relative path of a module in the caller's view,
 *             normally "/bin/<name>"; symlinks are followed.
 *   argv_buf: argc NUL-terminated strings back to back (argv[0] included).
 *   env_buf:  envc "KEY=VALUE" NUL-terminated strings back to back.
 *   cwd:      the child's working directory (must lie inside its sandbox).
 *   stdio:    pointer to 3 lnx_stdio_t (stdin, stdout, stderr).
 * Writes the child's pid to *ret_pid.
 *
 * Sandbox rule: the child gets the grants of ITS OWN manifest, intersected
 * with the parent's grants. A child never has more access than its parent.
 * Requires the "proc" grant.
 */
LNX_IMPORT("spawn")
uint32_t lnx_spawn(const char *path, uint32_t path_len,
                   const char *argv_buf, uint32_t argv_buf_len, uint32_t argc,
                   const char *env_buf, uint32_t env_buf_len, uint32_t envc,
                   const char *cwd, uint32_t cwd_len,
                   const lnx_stdio_t *stdio,
                   int32_t *ret_pid);

#define LNX_WNOHANG 1

/*
 * Wait for a child to exit. pid -1 = any child. With LNX_WNOHANG returns
 * LNX_EAGAIN if no child has exited yet. Writes the pid that exited and its
 * status: exit code 0..255, or 128 + signal if it was killed.
 */
LNX_IMPORT("wait")
uint32_t lnx_wait(int32_t pid, uint32_t flags, int32_t *ret_pid, int32_t *ret_status);

#define LNX_SIGHUP   1
#define LNX_SIGINT   2
#define LNX_SIGKILL  9
#define LNX_SIGTERM 15

/* Terminate a process (all signals terminate in v1; exit status 128 + sig).
 * Allowed only on the caller's own descendants. */
LNX_IMPORT("kill")
uint32_t lnx_kill(int32_t pid, uint32_t sig);

/* Returns the caller's pid (always > 0). Pid 1 is the first process. */
LNX_IMPORT("getpid")
int32_t lnx_getpid(void);

/* Create a pipe. Writes two handles: [0] = read end, [1] = write end.
 * Pipes buffer up to 64 KiB; writers block when full, readers block when
 * empty. Reading returns 0 bytes (EOF) once every write end is closed,
 * including the ones held by children's stdio. */
LNX_IMPORT("pipe")
uint32_t lnx_pipe(uint32_t ret_handles[2]);

/* Blocking read/write on a handle. *ret_n = bytes moved; 0 on read = EOF. */
LNX_IMPORT("handle_read")
uint32_t lnx_handle_read(uint32_t handle, void *buf, uint32_t len, uint32_t *ret_n);
LNX_IMPORT("handle_write")
uint32_t lnx_handle_write(uint32_t handle, const void *buf, uint32_t len, uint32_t *ret_n);

/* Close the caller's copy of a handle. Spawning with LNX_STDIO_HANDLE gives
 * the child its own reference, so close yours after spawn. */
LNX_IMPORT("handle_close")
uint32_t lnx_handle_close(uint32_t handle);

/*
 * List processes visible to the caller (its own descendants, or all for
 * apps with the "system" grant) as text, one per line:
 *   "<pid> <ppid> <state> <name>\n"   state: R (running) or Z (exited, not yet waited)
 * If the buffer is too small, writes nothing, sets *ret_len to the size
 * needed and returns LNX_EINVAL.
 */
LNX_IMPORT("proc_list")
uint32_t lnx_proc_list(char *buf, uint32_t buf_len, uint32_t *ret_len);

#undef LNX_IMPORT
#endif
