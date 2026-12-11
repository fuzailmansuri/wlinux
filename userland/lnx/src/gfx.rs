//! Windows on the wlinux display server (`lnx_gfx`). Requires the "gfx" grant.

use crate::Errno;
use crate::draw::Canvas;
use crate::sys::{self, RawDisplayInfo, RawEvent};

/// The app redraws at whatever size it is given.
pub const RESIZABLE: u32 = 1;
/// The compositor scales the app's frame to fit (letterboxed); pointer
/// coordinates arrive in frame pixels.
pub const FIXED_SIZE: u32 = 2;

pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;
pub const MOD_META: u32 = 8;

/// Linux evdev key codes used by the bundled apps.
pub mod key {
    pub const ESC: u32 = 1;
    pub const N1: u32 = 2;
    pub const N0: u32 = 11;
    pub const MINUS: u32 = 12;
    pub const EQUAL: u32 = 13;
    pub const BACKSPACE: u32 = 14;
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const R: u32 = 19;
    pub const P: u32 = 25;
    pub const ENTER: u32 = 28;
    pub const A: u32 = 30;
    pub const S: u32 = 31;
    pub const D: u32 = 32;
    pub const F: u32 = 33;
    pub const Z: u32 = 44;
    pub const C: u32 = 46;
    pub const N: u32 = 49;
    pub const SPACE: u32 = 57;
    pub const KP_MINUS: u32 = 74;
    pub const KP_PLUS: u32 = 78;
    pub const HOME: u32 = 102;
    pub const UP: u32 = 103;
    pub const PAGE_UP: u32 = 104;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const END: u32 = 107;
    pub const DOWN: u32 = 108;
    pub const PAGE_DOWN: u32 = 109;
    pub const DELETE: u32 = 111;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    KeyDown { key: u32, mods: u32 },
    KeyUp { key: u32, mods: u32 },
    Text(char),
    /// button: 1 left/touch, 2 middle, 3 right; pointer: touch id, 0 = mouse.
    PointerDown { x: i32, y: i32, button: u32, pointer: u32 },
    PointerUp { x: i32, y: i32, button: u32, pointer: u32 },
    PointerMove { x: i32, y: i32, button: u32, pointer: u32 },
    /// Scroll delta in pixels (dy > 0 scrolls down).
    Scroll { dx: i32, dy: i32 },
    Resize { width: u32, height: u32 },
    /// The user asked to close the window.
    Close,
    FocusIn,
    FocusOut,
    Unknown(u32),
}

impl Event {
    pub fn from_raw(e: &RawEvent) -> Event {
        let (x, y, button, pointer) = (e.x, e.y, e.key, e.pointer);
        match e.kind {
            1 => Event::KeyDown { key: e.key, mods: e.mods },
            2 => Event::KeyUp { key: e.key, mods: e.mods },
            3 => Event::Text(char::from_u32(e.codepoint).unwrap_or('\u{FFFD}')),
            4 => Event::PointerDown { x, y, button, pointer },
            5 => Event::PointerUp { x, y, button, pointer },
            6 => Event::PointerMove { x, y, button, pointer },
            7 => Event::Scroll { dx: x, dy: y },
            8 => Event::Resize { width: x.max(0) as u32, height: y.max(0) as u32 },
            9 => Event::Close,
            10 => Event::FocusIn,
            11 => Event::FocusOut,
            k => Event::Unknown(k),
        }
    }
}

/// Next event for any of the caller's windows: (window id, event).
/// `timeout_ms`: 0 = return at once, -1 = wait forever.
pub fn poll(timeout_ms: i32) -> Option<(u32, Event)> {
    let mut raw = RawEvent::default();
    // SAFETY: out-pointer to a local of the declared layout.
    let n = unsafe { sys::gfx::poll_event(timeout_ms, &mut raw) };
    (n == 1).then(|| (raw.window, Event::from_raw(&raw)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    /// True in desktop mode (floating windows), false in phone mode.
    pub desktop: bool,
}

impl DisplayInfo {
    /// Integer UI scale: 1 at 160 dpi and below, 3 on a typical phone.
    pub fn scale(&self) -> i32 {
        ((self.dpi + 80) / 160).max(1) as i32
    }
}

pub fn display_info() -> Result<DisplayInfo, Errno> {
    let mut raw = RawDisplayInfo::default();
    // SAFETY: out-pointer to a local of the declared layout.
    Errno::check(unsafe { sys::gfx::display_info(&mut raw) })?;
    Ok(DisplayInfo { width: raw.width, height: raw.height, dpi: raw.dpi, desktop: raw.mode == 1 })
}

/// A window, destroyed on drop.
#[derive(Debug)]
pub struct Window {
    id: u32,
}

impl Window {
    /// Create a window with a preferred size; the real size arrives in the
    /// `Resize` event queued right after creation.
    pub fn new(title: &str, width: u32, height: u32, flags: u32) -> Result<Window, Errno> {
        let mut id = 0;
        // SAFETY: title is a live buffer; out-pointer to a local.
        let rc = unsafe {
            sys::gfx::window_create(title.as_ptr(), title.len() as u32, width, height, flags, &mut id)
        };
        Errno::check(rc).map(|()| Window { id })
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn set_title(&self, title: &str) -> Result<(), Errno> {
        // SAFETY: title is a live buffer.
        Errno::check(unsafe { sys::gfx::window_set_title(self.id, title.as_ptr(), title.len() as u32) })
    }

    /// Current size in pixels.
    pub fn size(&self) -> Result<(u32, u32), Errno> {
        let (mut w, mut h) = (0, 0);
        // SAFETY: out-pointers to locals.
        Errno::check(unsafe { sys::gfx::window_size(self.id, &mut w, &mut h) })?;
        Ok((w, h))
    }

    /// Show the canvas (the host copies it). FIXED_SIZE windows scale it to
    /// fit; RESIZABLE windows show it unscaled, so present the window's size.
    pub fn present(&self, c: &Canvas) -> Result<(), Errno> {
        let bytes = c.as_bytes();
        // SAFETY: bytes covers height rows of width * 4 bytes.
        Errno::check(unsafe {
            sys::gfx::window_present(self.id, bytes.as_ptr(), c.width(), c.height(), c.width() * 4)
        })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: plain value.
        unsafe { sys::gfx::window_destroy(self.id) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events() {
        let raw = RawEvent { kind: 8, window: 3, x: 640, y: 480, ..Default::default() };
        assert_eq!(Event::from_raw(&raw), Event::Resize { width: 640, height: 480 });
        let raw = RawEvent { kind: 4, x: 5, y: 6, key: 1, pointer: 2, ..Default::default() };
        assert_eq!(Event::from_raw(&raw), Event::PointerDown { x: 5, y: 6, button: 1, pointer: 2 });
        let raw = RawEvent { kind: 3, codepoint: 'é' as u32, ..Default::default() };
        assert_eq!(Event::from_raw(&raw), Event::Text('é'));
        assert_eq!(DisplayInfo { width: 1, height: 1, dpi: 440, desktop: false }.scale(), 3);
        assert_eq!(DisplayInfo { width: 1, height: 1, dpi: 96, desktop: true }.scale(), 1);
    }
}
