/*
 * lnx_net: TCP client connections for wlinux guests (import module "lnx_net").
 * Android only: the web version cannot open TCP connections and does not
 * provide this module.
 *
 * Every call needs the "net" grant (else LNX_EPERM). It covers any host,
 * including the local network and the device itself. Names are resolved by
 * the host.
 *
 * A connection is a host handle in the same table as lnx_proc's pipes: close
 * it with lnx_proc.handle_close. Handles are private to the process and
 * closed when it exits. lnx_proc.handle_read/handle_write and LNX_STDIO_HANDLE
 * do not accept them (LNX_EBADF, LNX_EINVAL).
 *
 * Functions return a WASI preview1 errno (0 = success); see lnx_proc.h.
 * Changes to this file go through the head; bump LNX_NET_ABI on any change.
 */
#ifndef LNX_NET_H
#define LNX_NET_H
#include <stdint.h>

#define LNX_NET_ABI 1

#define LNX_IMPORT(name) __attribute__((import_module("lnx_net"), import_name(name)))

/* Errnos beyond those in lnx_proc.h. */
#define LNX_ECONNREFUSED 14
#define LNX_ECONNRESET   15
#define LNX_EHOSTUNREACH 23
#define LNX_ENETUNREACH  40
#define LNX_ETIMEDOUT    73

/*
 * Connect to host:port, trying every address the name resolves to. host is a
 * name or a literal IPv4/IPv6 address (no brackets), UTF-8, not terminated.
 * Blocks for at most timeout_ms (1..120000), name lookup included.
 * LNX_ENOENT: no such host. LNX_EAGAIN: too many connects in progress.
 */
LNX_IMPORT("connect")
uint32_t lnx_net_connect(const char *host, uint32_t host_len, uint32_t port,
                         uint32_t timeout_ms, uint32_t *ret_handle);

/* Receive up to len bytes. Never blocks: LNX_EAGAIN when nothing has arrived.
 * *ret_n = 0 (for len > 0) means the peer closed its side. */
LNX_IMPORT("recv")
uint32_t lnx_net_recv(uint32_t handle, void *buf, uint32_t len, uint32_t *ret_n);

/* Send up to len bytes; *ret_n may be less than len. Never blocks:
 * LNX_EAGAIN when the send buffer is full. LNX_EPIPE: the connection is gone. */
LNX_IMPORT("send")
uint32_t lnx_net_send(uint32_t handle, const void *buf, uint32_t len, uint32_t *ret_n);

#define LNX_POLL_STDIO  0   /* id is fd 0, 1 or 2 */
#define LNX_POLL_HANDLE 1   /* id is a connection */

#define LNX_POLL_IN  1      /* readable, or at end of file */
#define LNX_POLL_OUT 2      /* writable */
#define LNX_POLL_HUP 4      /* closed or failed; only in revents */

typedef struct {
  uint32_t kind;     /* LNX_POLL_STDIO or LNX_POLL_HANDLE */
  uint32_t id;
  uint32_t events;   /* LNX_POLL_IN | LNX_POLL_OUT; 0 = skip this entry */
  uint32_t revents;  /* written by the host */
} lnx_pollfd_t;

/*
 * Wait until an entry is ready, for at most timeout_ms (-1 = forever, 0 = only
 * check). Covers stdio as well as connections, so a program can wait for the
 * keyboard and the network at once. count is 1..64. *ret_n = entries with
 * revents set, 0 on timeout.
 */
LNX_IMPORT("poll")
uint32_t lnx_net_poll(lnx_pollfd_t *fds, uint32_t count, int32_t timeout_ms, uint32_t *ret_n);

#undef LNX_IMPORT
#endif
