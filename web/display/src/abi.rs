//! The C ABI display.js calls. Rules:
//!
//! - Bytes in: `wlx_alloc(len)`, copy them there, pass `(ptr, len)`, then
//!   `wlx_free(ptr, len)`. Strings are UTF-8.
//! - Bytes out: a function that returns a list writes it to one shared out
//!   buffer and returns its length; read it at `wlx_out_ptr()` before the
//!   next call. Numbers are little-endian.
//! - Negative `i32` results are `-errno` (abi/lnx_proc.h).
//! - Nothing blocks: there is one thread, so after every call this glue
//!   runs the tty commands the display's tty thread runs elsewhere, and
//!   queues for display.js what the runtime would be told directly
//!   (`TtyPort`, `ProcessControl`, wakes).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use wlx_api::{
    Compositor, Errno, FrameBuffer, InputEvent, Mode, Pid, ProcessControl, ShellEvent, TtyPort, TtySink,
    WindowHost, WindowId,
};
use wlx_display::Display;

use crate::keymap;

/// What the kernel worker drains with the `take*` calls.
#[derive(Default)]
struct Queues {
    tty_input: Vec<(WindowId, Vec<u8>)>,
    tty_resize: Vec<(WindowId, u16, u16)>,
    tty_close: Vec<WindowId>,
    kills: Vec<(Pid, u32)>,
    wakes: Vec<Pid>,
}

struct Glue {
    display: Arc<Display>,
    queues: Arc<Mutex<Queues>>,
    /// Each terminal's screen side, for `termOutput` and `termHangup`.
    sinks: Mutex<HashMap<WindowId, Arc<dyn TtySink>>>,
    frame: Mutex<Vec<u32>>,
    out: Mutex<Vec<u8>>,
}

static GLUE: LazyLock<Glue> = LazyLock::new(|| {
    let display = Display::new_with_clock(clock);
    let queues = Arc::new(Mutex::new(Queues::default()));
    display.set_process_control(Arc::new(Kills(queues.clone())));
    Glue {
        display,
        queues,
        sinks: Mutex::new(HashMap::new()),
        frame: Mutex::new(Vec::new()),
        out: Mutex::new(Vec::new()),
    }
});

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Glue {
    /// After a call into the display: run its tty commands and, when guests
    /// may have new events, ask the kernel to re-poll every owner with a
    /// window (events only ever go to owners of existing windows).
    fn after(&self, events: bool) {
        self.display.run_tty_commands();
        if events {
            let owners: Vec<Pid> = self.display.windows().iter().map(|w| w.owner).filter(|&o| o > 0).collect();
            let wakes = &mut lock(&self.queues).wakes;
            for o in owners {
                if !wakes.contains(&o) {
                    wakes.push(o);
                }
            }
        }
    }

    /// Replace the out buffer with what `f` writes; returns its length.
    fn out(&self, f: impl FnOnce(&mut Vec<u8>)) -> u32 {
        let mut out = lock(&self.out);
        out.clear();
        f(&mut out);
        out.len() as u32
    }
}

/// Minutes east of UTC, set by display.js (WASI has no time zone).
static UTC_OFFSET: AtomicI32 = AtomicI32::new(0);

/// Local time as HH:MM for the status bar and taskbar.
fn clock() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let mins = (secs / 60 + UTC_OFFSET.load(Ordering::Relaxed) as i64).rem_euclid(24 * 60);
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

/// Closing an app window twice: the kernel kills it.
struct Kills(Arc<Mutex<Queues>>);

impl ProcessControl for Kills {
    fn kill(&self, pid: Pid, sig: u32) {
        lock(&self.0).kills.push((pid, sig));
    }
}

/// A terminal's input side: everything goes to the kernel's tty, by window id.
struct Port {
    id: WindowId,
    queues: Arc<Mutex<Queues>>,
}

impl TtyPort for Port {
    fn input(&self, bytes: &[u8]) {
        lock(&self.queues).tty_input.push((self.id, bytes.to_vec()));
    }
    fn resize(&self, cols: u16, rows: u16) {
        lock(&self.queues).tty_resize.push((self.id, cols, rows));
    }
    fn close(&self) {
        lock(&self.queues).tty_close.push(self.id);
    }
}

fn errno(e: Errno) -> i32 {
    -(e as i32)
}

fn status(r: Result<(), Errno>) -> i32 {
    r.map_or_else(errno, |()| 0)
}

/// # Safety
/// `ptr` must point to `len` readable bytes (from `wlx_alloc`) or `len` be 0.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        return &[];
    }
    // SAFETY: per this function's contract.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// # Safety
/// As for [`bytes`].
unsafe fn string(ptr: *const u8, len: usize) -> String {
    // SAFETY: per this function's contract.
    String::from_utf8_lossy(unsafe { bytes(ptr, len) }).into_owned()
}

fn input(ev: InputEvent) {
    GLUE.display.input(ev);
    GLUE.after(true);
}

// ------------------------------------------------------------ memory

#[unsafe(no_mangle)]
pub extern "C" fn wlx_alloc(len: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(len);
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `ptr` and `len` must come from one `wlx_alloc(len)` call, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_free(ptr: *mut u8, len: usize) {
    // SAFETY: per this function's contract, this is the Vec wlx_alloc forgot.
    drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_out_ptr() -> *const u8 {
    lock(&GLUE.out).as_ptr()
}

// ------------------------------------------------------------ surface

#[unsafe(no_mangle)]
pub extern "C" fn wlx_set_surface(width: u32, height: u32, dpi: u32) {
    GLUE.display.set_surface(width, height, dpi);
    GLUE.after(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_set_mode(desktop: u32) {
    GLUE.display.set_mode(if desktop != 0 { Mode::Desktop } else { Mode::Phone });
    GLUE.after(true);
}

/// 0 phone, 1 desktop (LNX_MODE_*).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_mode() -> u32 {
    (GLUE.display.mode() == Mode::Desktop) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_set_utc_offset(minutes: i32) {
    UTC_OFFSET.store(minutes, Ordering::Relaxed);
}

/// Out: width, height, dpi, mode (u32 each; mode as LNX_MODE_*).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_display_info() -> u32 {
    let i = GLUE.display.display_info();
    let mode = (i.mode == Mode::Desktop) as u32;
    GLUE.out(|o| {
        for v in [i.width, i.height, i.dpi, mode] {
            o.extend_from_slice(&v.to_le_bytes());
        }
    })
}

/// Draws the scene if it changed (or `force`); returns the RGBA pixels
/// (`display_info` width × height) or null when nothing was drawn.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_render(force: u32) -> *const u8 {
    let i = GLUE.display.display_info();
    let mut frame = lock(&GLUE.frame);
    let n = i.width as usize * i.height as usize;
    let fresh = frame.len() != n;
    if fresh {
        frame.clear();
        frame.resize(n, 0);
    }
    let mut fb = FrameBuffer { pixels: &mut frame, width: i.width, height: i.height, stride: i.width };
    if GLUE.display.render(&mut fb, force != 0 || fresh) { frame.as_ptr().cast() } else { std::ptr::null() }
}

// ------------------------------------------------------------ input

/// # Safety
/// `code` is `KeyboardEvent.code` as UTF-8 (see [`bytes`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_key(code: *const u8, len: usize, down: u32, mods: u32) {
    // SAFETY: per this function's contract.
    let code = unsafe { bytes(code, len) };
    if let Some(key) = std::str::from_utf8(code).ok().and_then(keymap::evdev) {
        input(InputEvent::Key { key, down: down != 0, mods });
    }
}

/// # Safety
/// UTF-8 text (see [`bytes`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_text(ptr: *const u8, len: usize) {
    // SAFETY: per this function's contract.
    input(InputEvent::Text(unsafe { string(ptr, len) }));
}

/// `action`: 0 down, 1 move, 2 up (as the JNI `touch`).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_touch(action: u32, pointer: u32, x: f32, y: f32) {
    match action {
        0 => input(InputEvent::TouchDown { pointer, x, y }),
        1 => input(InputEvent::TouchMove { pointer, x, y }),
        2 => input(InputEvent::TouchUp { pointer, x, y }),
        _ => {}
    }
}

/// `action`: 0 move, 1 down, 2 up (as the JNI `mouse`).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_mouse(action: u32, button: u32, x: f32, y: f32) {
    match action {
        0 => input(InputEvent::MouseMove { x, y }),
        1 => input(InputEvent::MouseButton { button, down: true, x, y }),
        2 => input(InputEvent::MouseButton { button, down: false, x, y }),
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_scroll(dx: f32, dy: f32, x: f32, y: f32) {
    input(InputEvent::Scroll { dx, dy, x, y });
}

// ------------------------------------------------------------ guest windows

/// Window id (> 0) or -errno.
///
/// # Safety
/// UTF-8 title (see [`bytes`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_create_window(owner: Pid, title: *const u8, len: usize, width: u32, height: u32, flags: u32)
    -> i32 {
    // SAFETY: per this function's contract.
    let title = unsafe { string(title, len) };
    let r = GLUE.display.create_window(owner, &title, width, height, flags);
    GLUE.after(true);
    r.map_or_else(errno, |id| id as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_destroy_window(owner: Pid, id: WindowId) -> i32 {
    let r = GLUE.display.destroy_window(owner, id);
    GLUE.after(true);
    status(r)
}

/// # Safety
/// UTF-8 title (see [`bytes`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_set_title(owner: Pid, id: WindowId, title: *const u8, len: usize) -> i32 {
    // SAFETY: per this function's contract.
    let title = unsafe { string(title, len) };
    let r = GLUE.display.set_title(owner, id, &title);
    GLUE.after(false);
    status(r)
}

/// 0 with out = width, height (u32 each), or -errno.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_window_size(owner: Pid, id: WindowId) -> i32 {
    match GLUE.display.window_size(owner, id) {
        Ok((w, h)) => {
            GLUE.out(|o| {
                o.extend_from_slice(&w.to_le_bytes());
                o.extend_from_slice(&h.to_le_bytes());
            });
            0
        }
        Err(e) => errno(e),
    }
}

/// # Safety
/// `pixels` as for [`bytes`]; their sizes are checked by the display.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_present(owner: Pid, id: WindowId, pixels: *const u8, len: usize, width: u32, height: u32,
    stride: u32) -> i32 {
    // SAFETY: per this function's contract.
    let pixels = unsafe { bytes(pixels, len) };
    status(GLUE.display.present(owner, id, pixels, width, height, stride))
}

/// 1 with out = the 32-byte lnx_event_t, or 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_poll_event(owner: Pid) -> u32 {
    match GLUE.display.poll_event(owner, Some(std::time::Duration::ZERO)) {
        Some(e) => {
            GLUE.out(|o| o.extend_from_slice(&e.to_bytes()));
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_process_exited(owner: Pid) {
    GLUE.display.process_exited(owner);
    GLUE.after(true);
}

// ------------------------------------------------------------ terminals

/// A terminal window, already connected to the kernel through the queues.
///
/// # Safety
/// UTF-8 title (see [`bytes`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_create_terminal(title: *const u8, len: usize) -> WindowId {
    // SAFETY: per this function's contract.
    let title = unsafe { string(title, len) };
    let (id, sink) = GLUE.display.create_terminal(&title);
    lock(&GLUE.sinks).insert(id, sink);
    GLUE.display.attach_tty(id, Arc::new(Port { id, queues: GLUE.queues.clone() }));
    GLUE.after(true);
    id
}

/// 1 with out = cols, rows (u16 each), or 0 if `id` is not a terminal.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_terminal_size(id: WindowId) -> u32 {
    match GLUE.display.terminal_size(id) {
        Some((cols, rows)) => {
            GLUE.out(|o| {
                o.extend_from_slice(&cols.to_le_bytes());
                o.extend_from_slice(&rows.to_le_bytes());
            });
            1
        }
        None => 0,
    }
}

/// # Safety
/// As for [`bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wlx_term_output(id: WindowId, ptr: *const u8, len: usize) {
    let sink = lock(&GLUE.sinks).get(&id).cloned();
    if let Some(sink) = sink {
        // SAFETY: per this function's contract.
        sink.output(unsafe { bytes(ptr, len) });
        GLUE.after(false);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_term_hangup(id: WindowId) {
    let sink = lock(&GLUE.sinks).remove(&id);
    if let Some(sink) = sink {
        sink.hangup();
        GLUE.after(true);
    }
}

// ------------------------------------------------------------ queues

/// Out: records of window id (u32), length (u32), bytes.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_tty_input() -> u32 {
    let list = std::mem::take(&mut lock(&GLUE.queues).tty_input);
    GLUE.out(|o| {
        for (id, b) in list {
            o.extend_from_slice(&id.to_le_bytes());
            o.extend_from_slice(&(b.len() as u32).to_le_bytes());
            o.extend_from_slice(&b);
        }
    })
}

/// Out: records of window id (u32), cols (u16), rows (u16).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_tty_resize() -> u32 {
    let list = std::mem::take(&mut lock(&GLUE.queues).tty_resize);
    GLUE.out(|o| {
        for (id, cols, rows) in list {
            o.extend_from_slice(&id.to_le_bytes());
            o.extend_from_slice(&cols.to_le_bytes());
            o.extend_from_slice(&rows.to_le_bytes());
        }
    })
}

/// Out: window ids (u32). Their terminals are gone: output to them is dropped.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_tty_close() -> u32 {
    let list = std::mem::take(&mut lock(&GLUE.queues).tty_close);
    let mut sinks = lock(&GLUE.sinks);
    GLUE.out(|o| {
        for id in list {
            sinks.remove(&id);
            o.extend_from_slice(&id.to_le_bytes());
        }
    })
}

/// Out: records of pid (i32), signal (u32).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_kills() -> u32 {
    let list = std::mem::take(&mut lock(&GLUE.queues).kills);
    GLUE.out(|o| {
        for (pid, sig) in list {
            o.extend_from_slice(&pid.to_le_bytes());
            o.extend_from_slice(&sig.to_le_bytes());
        }
    })
}

/// Out: one byte per event: 1 open_launcher, 2 windows_changed, 3 show_keyboard.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_shell_events() -> u32 {
    let mut list = Vec::new();
    while let Some(e) = GLUE.display.wait_shell_event(std::time::Duration::ZERO) {
        list.push(match e {
            ShellEvent::OpenLauncher => 1u8,
            ShellEvent::WindowsChanged => 2,
            ShellEvent::ShowKeyboard => 3,
        });
    }
    GLUE.out(|o| o.extend_from_slice(&list))
}

/// Out: owners (i32) that may have new events (possibly none: re-polling is cheap).
#[unsafe(no_mangle)]
pub extern "C" fn wlx_take_wakes() -> u32 {
    let list = std::mem::take(&mut lock(&GLUE.queues).wakes);
    GLUE.out(|o| {
        for owner in list {
            o.extend_from_slice(&owner.to_le_bytes());
        }
    })
}

// ------------------------------------------------------------ window list

/// Out: records of id (u32), owner (i32), focused (u32), title length (u32), UTF-8 title.
#[unsafe(no_mangle)]
pub extern "C" fn wlx_windows() -> u32 {
    let list = GLUE.display.windows();
    GLUE.out(|o| {
        for w in list {
            o.extend_from_slice(&w.id.to_le_bytes());
            o.extend_from_slice(&w.owner.to_le_bytes());
            o.extend_from_slice(&(w.focused as u32).to_le_bytes());
            o.extend_from_slice(&(w.title.len() as u32).to_le_bytes());
            o.extend_from_slice(w.title.as_bytes());
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_focus(id: WindowId) {
    GLUE.display.focus(id);
    GLUE.after(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn wlx_close(id: WindowId) {
    GLUE.display.close(id);
    GLUE.after(true);
}
