//! wlx-display: the one wlinux display server (B2). See docs/ARCHITECTURE.md.
//!
//! # Wiring (for wlx-jni)
//!
//! ```ignore
//! let display = wlx_display::new();                 // Arc<Display>
//! let kernel = Kernel::new(KernelConfig { windows: display.clone(), .. })?;
//! display.set_process_control(Arc::new(kernel.clone()));  // optional, see below
//! let compositor: Arc<dyn Compositor> = display.clone();
//! ```
//!
//! [`Display`] implements [`WindowHost`] (guest windows, called from guest
//! threads) and [`Compositor`] (surface, input, rendering, terminals).
//! Every method is thread-safe and never panics on bad input.
//!
//! - Render loop: `while running { if display.wait_dirty(1s) { lock the
//!   ANativeWindow; display.render(&mut fb, false); post } }`. `render`
//!   returns false (and draws nothing) when nothing changed; pass
//!   `force = true` after a fresh surface. The clock makes the scene dirty
//!   once a minute.
//! - Terminals: `let (id, sink) = display.create_terminal("Terminal");`
//!   `let (cols, rows) = display.terminal_size(id).unwrap();`
//!   `let (pid, port) = kernel.spawn_on_tty(&argv, sink, cols, rows)?;`
//!   `display.attach_tty(id, port);`. The window disappears when the tty
//!   hangs up (all its processes exited) or the user closes it (which calls
//!   `TtyPort::close`). All `TtyPort` calls are made from one display-owned
//!   thread, never while a display lock is held, so the tty may call
//!   `TtySink::output` from inside them. Terminal windows report owner 0.
//! - Input conventions: touch pointer ids are Android's; guests see them +1
//!   (0 is the mouse). `InputEvent::Scroll` deltas are in surface pixels,
//!   y > 0 = scroll down (towards newer content), like `LNX_EV_SCROLL`.
//!   Terminals encode non-printing keys (Enter, Backspace, Tab, Esc,
//!   arrows, Home/End, PgUp/PgDn, Insert/Delete, F1-F12) and any key with
//!   Ctrl or Alt from `InputEvent::Key`; printable keys without Ctrl/Alt are
//!   expected as `InputEvent::Text` (so send Text for them, and no Text when
//!   Ctrl or Alt is held). Text "\n" is sent to a terminal as "\r".
//! - Closing: `close(id)` sends LNX_EV_CLOSE to an app; closing the same
//!   app window again kills its process with SIGKILL through the
//!   [`ProcessControl`] given to [`Display::set_process_control`] (without
//!   one, the second close does nothing more).

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
#[cfg(not(target_family = "wasm"))]
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wlx_api::{
    Compositor, DisplayInfo, Errno, FrameBuffer, GuestEvent, InputEvent, Mode, Pid, ProcessControl,
    ShellEvent, TtyPort, TtySink, WIN_FIXED_SIZE, WindowHost, WindowId, WindowInfo,
};

mod draw;
mod font;
mod render;
mod term;
mod wm;
#[cfg(test)]
mod tests;

use draw::{Canvas, Frame};
use term::Terminal;
use wm::{Kind, Polled, State, TtyCmd};

/// Largest guest frame side accepted by `present`.
const MAX_FRAME: u32 = 4096;
/// Frame pixels one owner may keep across all its windows (64 MiB), so a
/// guest cannot multiply host memory by presenting to many windows.
const MAX_OWNER_PIXELS: usize = (MAX_FRAME * MAX_FRAME) as usize;
/// On the web all guests' frames share display.wasm's one memory (at most
/// 4 GiB, often far less in a phone's browser, and it never shrinks); running
/// out aborts the display. So frames of all owners together are capped too.
#[cfg(target_family = "wasm")]
const MAX_TOTAL_PIXELS: usize = 4 * MAX_OWNER_PIXELS;
const SIGKILL: u32 = 9;

/// Lock, ignoring poisoning: a panic elsewhere must not take the display down.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Create the display server.
pub fn new() -> Arc<Display> {
    Display::with_clock(local_clock)
}

pub struct Display {
    me: Weak<Display>,
    state: Mutex<State>,
    /// Guest event queues changed (waits on `state`).
    events: Condvar,
    /// Shell events queued (waits on `state`).
    shell: Condvar,
    redraw: Mutex<Redraw>,
    redraw_cv: Condvar,
    tty: Sender<TtyCmd>,
    /// No threads on the web: tty commands wait here for `run_tty_commands`.
    #[cfg(target_family = "wasm")]
    tty_queue: Mutex<mpsc::Receiver<TtyCmd>>,
    procs: Mutex<Option<Arc<dyn ProcessControl>>>,
    clock: fn() -> String,
}

struct Redraw {
    dirty: bool,
    /// The clock text last drawn.
    clock: String,
}

impl Display {
    fn with_clock(clock: fn() -> String) -> Arc<Display> {
        let (tx, rx) = mpsc::channel::<TtyCmd>();
        #[cfg(not(target_family = "wasm"))]
        {
            let spawned = thread::Builder::new().name("wlx-tty".into()).spawn(move || {
                for cmd in rx {
                    cmd.run();
                }
            });
            if let Err(e) = spawned {
                log::error!("wlx-display: cannot start the tty thread: {e}");
            }
        }
        Arc::new_cyclic(|me| Display {
            me: me.clone(),
            state: Mutex::new(State::new()),
            events: Condvar::new(),
            shell: Condvar::new(),
            redraw: Mutex::new(Redraw { dirty: true, clock: String::new() }),
            redraw_cv: Condvar::new(),
            tty: tx,
            #[cfg(target_family = "wasm")]
            tty_queue: Mutex::new(rx),
            procs: Mutex::new(None),
            clock,
        })
    }

    /// The web host's display: it supplies the local time, which WASI lacks.
    #[cfg(target_family = "wasm")]
    pub fn new_with_clock(clock: fn() -> String) -> Arc<Display> {
        Display::with_clock(clock)
    }

    /// The web host's stand-in for the tty thread: it calls this after every
    /// call into the display. Runs the queued `TtyPort` calls with no
    /// display lock held.
    #[cfg(target_family = "wasm")]
    pub fn run_tty_commands(&self) {
        loop {
            let next = lock(&self.tty_queue).try_recv();
            let Ok(cmd) = next else { break };
            cmd.run();
        }
    }

    /// Lets the display kill an app that ignores a second close request.
    pub fn set_process_control(&self, procs: Arc<dyn ProcessControl>) {
        *lock(&self.procs) = Some(procs);
    }

    // Copy, paste and text size in terminals, for the host's menu and gestures.

    /// Select the word at a surface point; the finger there can then select
    /// more by moving. False if there is no terminal.
    pub fn select(&self, x: f32, y: f32) -> bool {
        self.update(|st| st.select(x, y))
    }

    /// Select everything in the focused terminal, its history too.
    pub fn select_all(&self) {
        self.update(|st| {
            if let Some(t) = st.focused_terminal() {
                t.select_all();
            }
            st.fx.dirty = true;
        });
    }

    /// The text selected in the focused terminal.
    pub fn selection(&self) -> String {
        lock(&self.state).focused_terminal().map(|t| t.selection()).unwrap_or_default()
    }

    pub fn clear_selection(&self) {
        self.update(State::clear_selection);
    }

    /// Type `text` into the focused terminal as a paste.
    pub fn paste(&self, text: &str) {
        self.update(|st| st.paste(text));
    }

    /// Make terminal text `zoom` steps bigger than normal. Returns the zoom
    /// that has, which is less if that would be too big or too small.
    pub fn zoom_text(&self, zoom: i32) -> i32 {
        self.update(|st| st.zoom_text(zoom))
    }

    pub fn terminal_focused(&self) -> bool {
        lock(&self.state).focused_terminal().is_some()
    }

    /// Run `f` on the state, then carry out its effects with no lock held.
    fn update<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let (r, fx) = {
            let mut st = lock(&self.state);
            let r = f(&mut st);
            (r, std::mem::take(&mut st.fx))
        };
        for cmd in fx.tty {
            let _ = self.tty.send(cmd);
        }
        if fx.events {
            self.events.notify_all();
        }
        if fx.shell {
            self.shell.notify_all();
        }
        if fx.dirty {
            self.mark_dirty();
        }
        if !fx.kill.is_empty() {
            let procs = lock(&self.procs).clone();
            for pid in fx.kill {
                if let Some(p) = &procs {
                    p.kill(pid, SIGKILL);
                }
            }
        }
        r
    }

    fn mark_dirty(&self) {
        lock(&self.redraw).dirty = true;
        self.redraw_cv.notify_all();
    }
}

/// Local time as HH:MM.
fn local_clock() -> String {
    // SAFETY: time(NULL) reads the clock; localtime_r writes only into `tm`,
    // which we own, and returns null on failure.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return String::new();
        }
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// Time until the wall clock reaches the next minute (plus a little).
fn until_next_minute() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Duration::from_secs(60 - now.as_secs() % 60) - Duration::from_nanos(now.subsec_nanos() as u64)
        + Duration::from_millis(20)
}

/// Wait on `cv` until `deadline` (`None` = forever). Returns the guard and
/// whether the deadline has passed.
fn wait_until<'a, T>(cv: &Condvar, g: MutexGuard<'a, T>, deadline: Option<Instant>)
    -> (MutexGuard<'a, T>, bool) {
    match deadline {
        None => (cv.wait(g).unwrap_or_else(|e| e.into_inner()), false),
        Some(d) => {
            let now = Instant::now();
            if now >= d {
                return (g, true);
            }
            (cv.wait_timeout(g, d - now).unwrap_or_else(|e| e.into_inner()).0, false)
        }
    }
}

impl WindowHost for Display {
    fn create_window(&self, owner: Pid, title: &str, width: u32, height: u32, flags: u32)
        -> Result<WindowId, Errno> {
        if owner <= 0 {
            return Err(Errno::Inval);
        }
        let fixed = flags & WIN_FIXED_SIZE != 0;
        self.update(|st| st.add_window(owner, title, (width, height), fixed, Kind::App { frame: None }))
    }

    fn destroy_window(&self, owner: Pid, id: WindowId) -> Result<(), Errno> {
        self.update(|st| {
            st.app_mut(owner, id)?;
            st.remove_window(id);
            Ok(())
        })
    }

    fn set_title(&self, owner: Pid, id: WindowId, title: &str) -> Result<(), Errno> {
        self.update(|st| {
            st.app_mut(owner, id)?;
            st.set_title(id, title);
            Ok(())
        })
    }

    fn window_size(&self, owner: Pid, id: WindowId) -> Result<(u32, u32), Errno> {
        let mut st = lock(&self.state);
        let w = st.app_mut(owner, id)?;
        Ok((w.client.w as u32, w.client.h as u32))
    }

    fn present(&self, owner: Pid, id: WindowId, pixels: &[u8], width: u32, height: u32, stride: u32)
        -> Result<(), Errno> {
        if width == 0 || height == 0 || width > MAX_FRAME || height > MAX_FRAME {
            return Err(Errno::Inval);
        }
        let (w, h, stride) = (width as usize, height as usize, stride as usize);
        let row = w * 4;
        let need = stride.checked_mul(h - 1).and_then(|n| n.checked_add(row));
        if stride < row || need.is_none_or(|n| pixels.len() < n) {
            return Err(Errno::Inval);
        }
        // Convert before taking the lock; alpha is forced opaque.
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let line = &pixels[y * stride..y * stride + row];
            px.extend(line.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0xFF])));
        }
        let frame = Frame { w: width, h: height, px };
        self.update(|st| {
            st.app_mut(owner, id)?;
            let others: usize = st
                .wins
                .iter()
                .filter(|w| w.owner == owner && w.id != id)
                .map(|w| match &w.kind {
                    Kind::App { frame: Some(f) } => f.px.len(),
                    _ => 0,
                })
                .sum();
            if others + frame.px.len() > MAX_OWNER_PIXELS {
                return Err(Errno::Inval);
            }
            #[cfg(target_family = "wasm")]
            {
                let all: usize = st
                    .wins
                    .iter()
                    .filter(|w| w.id != id)
                    .map(|w| match &w.kind {
                        Kind::App { frame: Some(f) } => f.px.len(),
                        _ => 0,
                    })
                    .sum();
                if all + frame.px.len() > MAX_TOTAL_PIXELS {
                    return Err(Errno::Inval);
                }
            }
            let win = st.app_mut(owner, id)?;
            win.kind = Kind::App { frame: Some(frame) };
            st.fx.dirty = true;
            Ok(())
        })
    }

    fn poll_event(&self, owner: Pid, timeout: Option<Duration>) -> Option<GuestEvent> {
        // No timeout, or one too large to represent, waits forever.
        let deadline = timeout.and_then(|t| Instant::now().checked_add(t));
        let mut st = lock(&self.state);
        loop {
            match st.take_event(owner) {
                Polled::Event(e) => return Some(e),
                Polled::Woken => return None,
                Polled::Empty => {}
            }
            let (g, timed_out) = wait_until(&self.events, st, deadline);
            st = g;
            if timed_out {
                return None;
            }
        }
    }

    fn wake(&self, owner: Pid) {
        self.update(|st| st.wake(owner));
    }

    fn display_info(&self) -> DisplayInfo {
        let st = lock(&self.state);
        DisplayInfo { width: st.width, height: st.height, dpi: st.dpi, mode: st.mode }
    }

    fn process_exited(&self, owner: Pid) {
        if owner > 0 {
            self.update(|st| st.process_exited(owner));
        }
    }
}

impl Compositor for Display {
    fn set_surface(&self, width: u32, height: u32, dpi: u32) {
        self.update(|st| st.set_surface(width, height, dpi));
    }

    fn set_mode(&self, mode: Mode) {
        self.update(|st| st.set_mode(mode));
    }

    fn mode(&self) -> Mode {
        lock(&self.state).mode
    }

    fn set_light(&self, light: bool) {
        self.update(|st| {
            st.look = if light { &draw::LIGHT } else { &draw::DARK };
            st.fx.dirty = true;
        });
    }

    fn input(&self, ev: InputEvent) {
        self.update(|st| st.input(ev));
    }

    fn render(&self, fb: &mut FrameBuffer<'_>, force: bool) -> bool {
        let clock = (self.clock)();
        let Some(mut c) = Canvas::new(fb) else { return false };
        {
            let mut r = lock(&self.redraw);
            if !force && !r.dirty && r.clock == clock {
                return false;
            }
            r.dirty = false;
            r.clock = clock.clone();
        }
        lock(&self.state).draw(&mut c, &clock);
        true
    }

    fn wait_dirty(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        let mut r = lock(&self.redraw);
        loop {
            if r.dirty || (self.clock)() != r.clock {
                return true;
            }
            let step = until_next_minute();
            let next = Instant::now().checked_add(step);
            let wake_at = match (deadline, next) {
                (Some(d), Some(n)) => Some(d.min(n)),
                (d, n) => d.or(n),
            };
            let (g, _) = wait_until(&self.redraw_cv, r, wake_at);
            r = g;
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return r.dirty || (self.clock)() != r.clock;
            }
        }
    }

    fn create_terminal(&self, title: &str) -> (WindowId, Arc<dyn TtySink>) {
        let term = Arc::new(Terminal::new());
        let kind = Kind::Term(term.clone());
        // Terminals (owner 0) are not limited, so this cannot fail.
        let id = self.update(|st| st.add_window(0, title, (0, 0), false, kind)).unwrap_or(0);
        let sink = TermSink { display: self.me.clone(), id, term, title: title.to_string() };
        (id, Arc::new(sink))
    }

    fn attach_tty(&self, id: WindowId, port: Arc<dyn TtyPort>) {
        self.update(|st| st.attach_tty(id, port));
    }

    fn terminal_size(&self, id: WindowId) -> Option<(u16, u16)> {
        let st = lock(&self.state);
        st.terminal(id).map(|t| t.size())
    }

    fn windows(&self) -> Vec<WindowInfo> {
        let st = lock(&self.state);
        let mut list: Vec<WindowInfo> = st
            .wins
            .iter()
            .map(|w| WindowInfo {
                id: w.id,
                owner: w.owner,
                title: w.title.clone(),
                focused: st.focus == Some(w.id),
            })
            .collect();
        list.sort_by_key(|w| w.id);
        list
    }

    fn focus(&self, id: WindowId) {
        self.update(|st| st.focus_window(id));
    }

    fn close(&self, id: WindowId) {
        self.update(|st| st.request_close(id));
    }

    fn wait_shell_event(&self, timeout: Duration) -> Option<ShellEvent> {
        let deadline = Instant::now().checked_add(timeout);
        let mut st = lock(&self.state);
        loop {
            if let Some(e) = st.take_shell_event() {
                return Some(e);
            }
            let (g, timed_out) = wait_until(&self.shell, st, deadline);
            st = g;
            if timed_out {
                return None;
            }
        }
    }
}

/// The screen side of a terminal window, handed to the runtime's tty.
struct TermSink {
    display: Weak<Display>,
    id: WindowId,
    term: Arc<Terminal>,
    title: String,
}

impl TtySink for TermSink {
    fn output(&self, bytes: &[u8]) {
        let fed = self.term.feed(bytes);
        let Some(d) = self.display.upgrade() else { return };
        if let Some(title) = fed.title {
            let title = title.unwrap_or_else(|| self.title.clone());
            d.update(|st| {
                if st.terminal(self.id).is_some() {
                    st.set_title(self.id, &title);
                }
            });
        }
        if let Some(port) = fed.port {
            let _ = d.tty.send(TtyCmd::Input(port, fed.replies));
        }
        d.mark_dirty();
    }

    fn hangup(&self) {
        if let Some(d) = self.display.upgrade() {
            d.update(|st| st.terminal_hung_up(self.id));
        }
    }
}
