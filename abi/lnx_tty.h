/*
 * lnx_tty: terminal control for wlinux guests (import module "lnx_tty").
 *
 * A terminal window gives its session a host-side tty with a line
 * discipline. fds 0/1/2 of a process started on a terminal (and of children
 * that inherit them) are that tty; WASI fd_fdstat_get reports them as
 * character devices, so isatty() works.
 *
 * Cooked mode (default): the host echoes input, handles Backspace/DEL (erase
 * char), Ctrl-U (erase line), and delivers whole lines on Enter. Ctrl-D on an
 * empty line is end of file. Ctrl-C sends LNX_SIGINT to the foreground
 * process (see set_foreground); if the foreground is the session leader
 * itself, Ctrl-C discards the pending line and echoes "^C\n".
 * Raw mode: no echo, no line buffering, no signal keys: every byte
 * (including 0x03 for Ctrl-C) is delivered as typed.
 *
 * Returns WASI preview1 errno values (see lnx_proc.h); LNX_ENOTTY when fd is
 * not a terminal.
 */
#ifndef LNX_TTY_H
#define LNX_TTY_H
#include <stdint.h>

#define LNX_TTY_ABI 1

#define LNX_IMPORT(name) __attribute__((import_module("lnx_tty"), import_name(name)))

/* Terminal size in character cells. Apps poll it to notice resizes. */
LNX_IMPORT("get_size")
uint32_t lnx_tty_get_size(uint32_t fd, uint32_t *ret_cols, uint32_t *ret_rows);

#define LNX_TTY_COOKED 0
#define LNX_TTY_RAW    1

/* Switch the terminal behind fd between cooked and raw mode. The mode
 * belongs to the terminal, not the process: restore it before exiting. The
 * host restores cooked mode when the foreground process exits. */
LNX_IMPORT("set_mode")
uint32_t lnx_tty_set_mode(uint32_t fd, uint32_t mode);

/* Name the terminal's foreground process: the target of Ctrl-C, and the
 * reader that gets input. pid 0 = the caller itself (the shell, between
 * jobs). Only the session leader (the process the terminal started) or its
 * descendants may call it; the pid must be the caller or its descendant. */
LNX_IMPORT("set_foreground")
uint32_t lnx_tty_set_foreground(int32_t pid);

#undef LNX_IMPORT
#endif
