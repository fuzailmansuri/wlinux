/*
 * lnx_gfx: windows on the wlinux display server (import module "lnx_gfx").
 *
 * There is ONE display server (the compositor in the host). In phone mode the
 * focused window fills the screen; in desktop mode windows float, can be
 * resized and sit above a taskbar. Switching modes never restarts an app: it
 * only sends LNX_EV_RESIZE. Requires the "gfx" grant (LNX_EPERM otherwise).
 *
 * Pixels: 32 bits per pixel, bytes in memory order R, G, B, A
 * (a little-endian u32 reads 0xAABBGGRR). Alpha is ignored: windows are opaque.
 *
 * Returns WASI preview1 errno values (see lnx_proc.h) unless documented.
 */
#ifndef LNX_GFX_H
#define LNX_GFX_H
#include <stdint.h>

#define LNX_GFX_ABI 1

#define LNX_IMPORT(name) __attribute__((import_module("lnx_gfx"), import_name(name)))

/* Window flags */
#define LNX_WIN_RESIZABLE  1  /* app redraws at whatever size it is given */
#define LNX_WIN_FIXED_SIZE 2  /* app always presents width x height; the
                                 compositor scales it to fit, keeping aspect
                                 ratio (letterboxed). Good for games. */

/*
 * Create a window. width/height are the preferred size in pixels; the actual
 * size is decided by the compositor (fullscreen in phone mode) and announced
 * by an LNX_EV_RESIZE event that is always queued right after creation.
 * Writes the window id (> 0) to *ret_id.
 */
LNX_IMPORT("window_create")
uint32_t lnx_window_create(const char *title, uint32_t title_len,
                           uint32_t width, uint32_t height, uint32_t flags,
                           uint32_t *ret_id);

LNX_IMPORT("window_destroy")
uint32_t lnx_window_destroy(uint32_t id);

LNX_IMPORT("window_set_title")
uint32_t lnx_window_set_title(uint32_t id, const char *title, uint32_t title_len);

/* The window's current size in pixels. */
LNX_IMPORT("window_size")
uint32_t lnx_window_size(uint32_t id, uint32_t *ret_width, uint32_t *ret_height);

/*
 * Show a frame. The host copies the pixels, so the app may reuse the buffer
 * immediately. stride is bytes per row (>= width * 4). LNX_WIN_FIXED_SIZE
 * windows: the frame is scaled to fit (letterboxed). LNX_WIN_RESIZABLE
 * windows: a frame whose size doesn't match the window (e.g. drawn before the
 * app handled LNX_EV_RESIZE) is shown unscaled at the top-left, clipped, until
 * the app presents a frame of the new size.
 * Never blocks; presenting faster than the screen refreshes just replaces the
 * pending frame.
 */
LNX_IMPORT("window_present")
uint32_t lnx_window_present(uint32_t id, const void *pixels,
                            uint32_t width, uint32_t height, uint32_t stride);

/* Event types */
#define LNX_EV_NONE          0
#define LNX_EV_KEY_DOWN      1  /* key: Linux evdev KEY_* code; mods */
#define LNX_EV_KEY_UP        2
#define LNX_EV_TEXT          3  /* codepoint: one Unicode scalar typed (IME/keyboard) */
#define LNX_EV_POINTER_DOWN  4  /* x, y; button (1 left/touch, 2 middle, 3 right); pointer (touch id, 0 = mouse) */
#define LNX_EV_POINTER_UP    5
#define LNX_EV_POINTER_MOVE  6
#define LNX_EV_SCROLL        7  /* x, y = scroll delta in pixels (y > 0 scrolls down) */
#define LNX_EV_RESIZE        8  /* x, y = new width, height in pixels */
#define LNX_EV_CLOSE         9  /* user asked to close the window: destroy it or exit */
#define LNX_EV_FOCUS_IN     10
#define LNX_EV_FOCUS_OUT    11

/* Modifier bits */
#define LNX_MOD_SHIFT 1
#define LNX_MOD_CTRL  2
#define LNX_MOD_ALT   4
#define LNX_MOD_META  8

/* 32 bytes, all fields little-endian. Pointer coordinates are in window
 * pixels (for LNX_WIN_FIXED_SIZE windows: in the app's own frame pixels). */
typedef struct {
  uint32_t type;      /* LNX_EV_* */
  uint32_t window;    /* window id */
  int32_t  x;
  int32_t  y;
  uint32_t key;       /* evdev key code, or pointer button */
  uint32_t mods;      /* LNX_MOD_* */
  uint32_t codepoint; /* LNX_EV_TEXT */
  uint32_t pointer;   /* touch pointer id; 0 = mouse */
} lnx_event_t;

/*
 * Take the next event for any of the caller's windows.
 * timeout_ms: 0 = return at once, -1 = wait forever, else wait up to that long.
 * Returns 1 if an event was written to *ret_event, 0 if the timeout passed.
 * (This function returns a count, not an errno.)
 */
LNX_IMPORT("poll_event")
uint32_t lnx_poll_event(int32_t timeout_ms, lnx_event_t *ret_event);

#define LNX_MODE_PHONE   0
#define LNX_MODE_DESKTOP 1

typedef struct {
  uint32_t width;   /* display size in pixels */
  uint32_t height;
  uint32_t dpi;     /* density, e.g. 160 = mdpi, 440 = typical phone */
  uint32_t mode;    /* LNX_MODE_* */
} lnx_display_info_t;

LNX_IMPORT("display_info")
uint32_t lnx_display_info(lnx_display_info_t *ret_info);

#undef LNX_IMPORT
#endif
