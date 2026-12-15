//! Host-side contracts between the wlinux crates.
//!
//! - `wlx-core` (runtime) implements [`TtyPort`] and [`ProcessControl`], and
//!   calls a [`WindowHost`] to serve the guest `lnx_gfx` imports.
//! - `wlx-display` (compositor) implements [`WindowHost`], [`Compositor`] and
//!   the terminal side ([`TtySink`]).
//! - `wlx-jni` wires them together and feeds Android surfaces and input in.
//!
//! Owned by the head: change only through the head, updating every user.

use std::sync::Arc;
use std::time::Duration;

pub type Pid = i32;
pub type WindowId = u32;

/// WASI preview1 errno values (see abi/lnx_proc.h and abi/lnx_net.h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Errno {
    Again = 6,
    Badf = 8,
    Child = 12,
    Connrefused = 14,
    Connreset = 15,
    Fault = 21,
    Hostunreach = 23,
    Inval = 28,
    Io = 29,
    Netunreach = 40,
    Noent = 44,
    Noexec = 45,
    Notty = 59,
    Perm = 63,
    Pipe = 64,
    Timedout = 73,
    Notcapable = 76,
}

// ---------------------------------------------------------------- display

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The focused window fills the screen.
    Phone,
    /// Floating, resizable windows above a taskbar.
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub mode: Mode,
}

/// Window flags from abi/lnx_gfx.h.
pub const WIN_RESIZABLE: u32 = 1;
pub const WIN_FIXED_SIZE: u32 = 2;

/// A guest-visible event, laid out exactly like `lnx_event_t` (32 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct GuestEvent {
    pub kind: u32,
    pub window: u32,
    pub x: i32,
    pub y: i32,
    pub key: u32,
    pub mods: u32,
    pub codepoint: u32,
    pub pointer: u32,
}

impl GuestEvent {
    /// The 32 little-endian bytes the guest reads.
    pub fn to_bytes(&self) -> [u8; 32] {
        let f = [
            self.kind, self.window, self.x as u32, self.y as u32,
            self.key, self.mods, self.codepoint, self.pointer,
        ];
        let mut out = [0u8; 32];
        for (i, v) in f.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// Event kinds and modifier bits from abi/lnx_gfx.h.
pub mod ev {
    pub const KEY_DOWN: u32 = 1;
    pub const KEY_UP: u32 = 2;
    pub const TEXT: u32 = 3;
    pub const POINTER_DOWN: u32 = 4;
    pub const POINTER_UP: u32 = 5;
    pub const POINTER_MOVE: u32 = 6;
    pub const SCROLL: u32 = 7;
    pub const RESIZE: u32 = 8;
    pub const CLOSE: u32 = 9;
    pub const FOCUS_IN: u32 = 10;
    pub const FOCUS_OUT: u32 = 11;

    pub const MOD_SHIFT: u32 = 1;
    pub const MOD_CTRL: u32 = 2;
    pub const MOD_ALT: u32 = 4;
    pub const MOD_META: u32 = 8;
}

/// What the runtime needs from the display server to serve `lnx_gfx`.
/// Implemented by `wlx-display`. All methods are called from guest threads.
pub trait WindowHost: Send + Sync {
    fn create_window(&self, owner: Pid, title: &str, width: u32, height: u32, flags: u32)
        -> Result<WindowId, Errno>;
    /// `Badf` if the window does not exist or is not owned by `owner`.
    fn destroy_window(&self, owner: Pid, id: WindowId) -> Result<(), Errno>;
    fn set_title(&self, owner: Pid, id: WindowId, title: &str) -> Result<(), Errno>;
    fn window_size(&self, owner: Pid, id: WindowId) -> Result<(u32, u32), Errno>;
    /// `pixels` is RGBA8888 rows of `stride` bytes; already bounds-checked
    /// against guest memory by the runtime (`pixels.len() >= stride * height`).
    fn present(&self, owner: Pid, id: WindowId, pixels: &[u8], width: u32, height: u32, stride: u32)
        -> Result<(), Errno>;
    /// Next event for any window of `owner`. `None` timeout = wait forever.
    /// Must return early (with `None`) when `owner` is being killed: see
    /// [`WindowHost::wake`].
    fn poll_event(&self, owner: Pid, timeout: Option<Duration>) -> Option<GuestEvent>;
    /// Wake a `poll_event` blocked for `owner` (used when killing it).
    fn wake(&self, owner: Pid);
    fn display_info(&self) -> DisplayInfo;
    /// The process exited: close all its windows.
    fn process_exited(&self, owner: Pid);
}

/// What the display server needs from the runtime.
pub trait ProcessControl: Send + Sync {
    /// Signal a process and all its descendants (signal numbers from
    /// abi/lnx_proc.h): closing an app also stops what it started.
    fn kill(&self, pid: Pid, sig: u32);
}

// ---------------------------------------------------------------- terminals

/// The screen side of a terminal (a compositor terminal window).
/// Implemented by `wlx-display`; called by the runtime's tty.
pub trait TtySink: Send + Sync {
    /// Bytes the guest wrote to the terminal (VT100/xterm sequences).
    fn output(&self, bytes: &[u8]);
    /// Every process on the terminal has exited.
    fn hangup(&self);
}

/// The input side of a terminal (the runtime's tty + line discipline).
/// Implemented by `wlx-core`; called by the terminal window.
pub trait TtyPort: Send + Sync {
    /// Bytes typed by the user, already encoded as a terminal would send
    /// them (e.g. "\x1b[A" for Up, 0x03 for Ctrl-C).
    fn input(&self, bytes: &[u8]);
    fn resize(&self, cols: u16, rows: u16);
    /// The user closed the terminal window: SIGHUP its processes.
    fn close(&self);
}

// ---------------------------------------------------------------- compositor

/// Input from Android, in surface pixels.
///
/// Keys vs text: a printable key pressed WITHOUT Ctrl/Alt must be sent as
/// `Text` (plus, optionally, its `Key` events, which terminals ignore for
/// printable keys). With Ctrl or Alt held, send only `Key`, never `Text`:
/// terminals encode Ctrl/Alt combinations from `Key`. Otherwise characters
/// appear twice or not at all.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    /// Touch: `pointer` is the Android pointer id. Guests see it as
    /// `pointer + 1`, because the ABI reserves pointer 0 for the mouse.
    TouchDown { pointer: u32, x: f32, y: f32 },
    TouchMove { pointer: u32, x: f32, y: f32 },
    TouchUp { pointer: u32, x: f32, y: f32 },
    MouseMove { x: f32, y: f32 },
    /// button: 1 left, 2 middle, 3 right.
    MouseButton { button: u32, down: bool, x: f32, y: f32 },
    /// Scroll delta in surface pixels; `dy > 0` scrolls DOWN (content moves
    /// up), like LNX_EV_SCROLL. Android's AXIS_VSCROLL is positive for UP and
    /// counts notches: send `dy = -vscroll * notch_px`, `dx = hscroll * notch_px`.
    Scroll { dx: f32, dy: f32, x: f32, y: f32 },
    /// `key` is a Linux evdev KEY_* code, `mods` uses `ev::MOD_*`.
    Key { key: u32, down: bool, mods: u32 },
    /// Committed text from the soft keyboard / IME, or a printable key.
    Text(String),
}

/// A CPU frame buffer to draw into (an Android `ANativeWindow` buffer).
/// RGBA8888, `stride` in pixels.
pub struct FrameBuffer<'a> {
    pub pixels: &'a mut [u32],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

/// A window as the Android UI lists it (task switcher, taskbar mirror).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: WindowId,
    /// The owning process; 0 for terminal windows (owned by the system).
    pub owner: Pid,
    pub title: String,
    pub focused: bool,
}

/// Something the Android UI must react to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    /// The taskbar's apps button was pressed (desktop mode): show the app grid.
    OpenLauncher,
    /// A window opened, closed, or changed title or focus. When none are
    /// left, phone mode returns to the home screen.
    WindowsChanged,
    /// A terminal window was tapped (touch, not mouse; not a drag or a long
    /// press): show the soft keyboard.
    ShowKeyboard,
    /// The "+" after the phone's tabs or the taskbar's apps button was
    /// pressed: open another terminal.
    NewTerminal,
}

/// The display server as seen by `wlx-jni`. Implemented by `wlx-display`.
pub trait Compositor: Send + Sync {
    /// The Android surface (re)appeared or changed size. Lays windows out
    /// again; never restarts apps.
    fn set_surface(&self, width: u32, height: u32, dpi: u32);
    fn set_mode(&self, mode: Mode);
    fn mode(&self) -> Mode;
    /// Light colours, or dark ones (as at first).
    fn set_light(&self, light: bool);
    fn input(&self, ev: InputEvent);
    /// Draw the scene if anything changed since the last call (or `force`).
    /// Returns whether it drew.
    fn render(&self, fb: &mut FrameBuffer<'_>, force: bool) -> bool;
    /// Block until a redraw is needed or the timeout passes. Returns true if dirty.
    fn wait_dirty(&self, timeout: Duration) -> bool;
    /// Create a terminal window. The caller connects the returned sink to a
    /// runtime tty, then hands the tty's port back with `attach_tty`.
    fn create_terminal(&self, title: &str) -> (WindowId, Arc<dyn TtySink>);
    fn attach_tty(&self, id: WindowId, port: Arc<dyn TtyPort>);
    /// The terminal's size in cells (for the runtime's tty).
    fn terminal_size(&self, id: WindowId) -> Option<(u16, u16)>;
    fn windows(&self) -> Vec<WindowInfo>;
    fn focus(&self, id: WindowId);
    /// Ask a window to close (sends LNX_EV_CLOSE / hangs up a terminal).
    fn close(&self, id: WindowId);
    /// Next event for the Android UI, waiting up to `timeout`.
    /// JNI strings: "open_launcher", "windows_changed", "show_keyboard".
    fn wait_shell_event(&self, timeout: Duration) -> Option<ShellEvent>;
}
