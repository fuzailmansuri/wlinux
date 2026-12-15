//! Terminal windows: VT state from alacritty_terminal, drawn with the
//! built-in font, and key -> byte encoding for the runtime's tty.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Processor, Rgb, Timeout};
use wlx_api::{TtyPort, ev};

use crate::draw::{Canvas, Look, Rect, rgb};
use crate::{font, lock};

const SCROLLBACK: usize = 2000;
/// What ends a word for [`Terminal::select`]: not ':', so that links are one word.
const WORD_ENDS: &str = ",│`|\"' ()[]{}<>\t";

/// What a feed produced that the display must act on outside the terminal lock.
pub struct Fed {
    /// Replies to terminal queries (e.g. cursor position), for the tty input.
    pub replies: Vec<u8>,
    pub port: Option<Arc<dyn TtyPort>>,
    /// `Some(None)` = reset to the original title.
    pub title: Option<Option<String>>,
}

#[derive(Default)]
struct Pending {
    replies: Vec<u8>,
    title: Option<Option<String>>,
}

struct Listener(Arc<Mutex<Pending>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut p = lock(&self.0);
        match event {
            Event::PtyWrite(s) if p.replies.len() < 4096 => p.replies.extend_from_slice(s.as_bytes()),
            Event::Title(t) => p.title = Some(Some(t)),
            Event::ResetTitle => p.title = Some(None),
            _ => {}
        }
    }
}

/// Synchronized updates (DEC 2026) are ignored: output is applied at once,
/// so nothing needs a timer to flush a pending update.
#[derive(Default)]
struct NoSync;

impl Timeout for NoSync {
    fn set_timeout(&mut self, _: std::time::Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

struct Size(usize, usize);

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn columns(&self) -> usize {
        self.0
    }
}

struct Inner {
    term: Term<Listener>,
    parser: Processor<NoSync>,
    pending: Arc<Mutex<Pending>>,
    port: Option<Arc<dyn TtyPort>>,
    closed: bool,
}

/// One terminal's screen state. Locked on its own so guest output never
/// waits for the window manager.
pub struct Terminal {
    inner: Mutex<Inner>,
}

impl Terminal {
    pub fn new() -> Terminal {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let config = Config {
            scrolling_history: SCROLLBACK,
            semantic_escape_chars: WORD_ENDS.into(),
            ..Config::default()
        };
        let term = Term::new(config, &Size(80, 24), Listener(pending.clone()));
        let inner = Inner { term, parser: Processor::new(), pending, port: None, closed: false };
        Terminal { inner: Mutex::new(inner) }
    }

    pub fn feed(&self, bytes: &[u8]) -> Fed {
        let mut g = lock(&self.inner);
        let Inner { term, parser, pending, port, .. } = &mut *g;
        parser.advance(term, bytes);
        let p = std::mem::take(&mut *lock(pending));
        let port = if p.replies.is_empty() { None } else { port.clone() };
        Fed { replies: p.replies, port, title: p.title }
    }

    pub fn size(&self) -> (u16, u16) {
        let g = lock(&self.inner);
        (g.term.columns() as u16, g.term.screen_lines() as u16)
    }

    /// Returns the port to notify when the size changed.
    pub fn resize(&self, cols: u16, rows: u16) -> Option<Arc<dyn TtyPort>> {
        let mut g = lock(&self.inner);
        if (g.term.columns(), g.term.screen_lines()) == (cols as usize, rows as usize) {
            return None;
        }
        let (cols, rows) = (cols as usize, rows as usize);
        let history = g.term.history_size();
        g.term.resize(Size(cols, rows));
        // Lines that need more rows now pushed the top ones into the history,
        // even if there is room below the cursor: get those back.
        let room = rows - 1 - g.term.grid().cursor.point.line.0 as usize;
        let back = g.term.history_size().saturating_sub(history).min(room);
        if back > 0 {
            g.term.resize(Size(cols, rows + back));
            g.term.resize(Size(cols, rows));
        }
        g.port.clone()
    }

    /// Connect the runtime's tty. `None` if the window was already closed.
    pub fn attach(&self, port: Arc<dyn TtyPort>) -> Option<(u16, u16)> {
        let mut g = lock(&self.inner);
        if g.closed {
            return None;
        }
        g.port = Some(port);
        Some((g.term.columns() as u16, g.term.screen_lines() as u16))
    }

    /// The window is gone: returns the port to hang up, if any.
    pub fn close(&self) -> Option<Arc<dyn TtyPort>> {
        let mut g = lock(&self.inner);
        g.closed = true;
        g.port.take()
    }

    pub fn key(&self, key: u32, mods: u32) -> Option<(Arc<dyn TtyPort>, Vec<u8>)> {
        let mut g = lock(&self.inner);
        let bytes = encode_key(key, mods, g.term.mode().contains(TermMode::APP_CURSOR))?;
        g.term.scroll_display(Scroll::Bottom);
        Some((g.port.clone()?, bytes))
    }

    pub fn text(&self, s: &str) -> Option<(Arc<dyn TtyPort>, Vec<u8>)> {
        let mut g = lock(&self.inner);
        g.term.scroll_display(Scroll::Bottom);
        Some((g.port.clone()?, s.replace('\n', "\r").into_bytes()))
    }

    /// Pasted text. Only characters, tabs and new lines get through: an escape
    /// sequence in it could end the bracketed paste or press keys.
    pub fn paste(&self, s: &str) -> Option<(Arc<dyn TtyPort>, Vec<u8>)> {
        let mut g = lock(&self.inner);
        g.term.scroll_display(Scroll::Bottom);
        let mut s = s.replace("\r\n", "\r").replace('\n', "\r");
        s.retain(|c| !c.is_control() || matches!(c, '\r' | '\t'));
        if g.term.mode().contains(TermMode::BRACKETED_PASTE) {
            s = format!("\x1b[200~{s}\x1b[201~");
        }
        Some((g.port.clone()?, s.into_bytes()))
    }

    /// Select the word at a pixel of the content.
    pub fn select(&self, x: i32, y: i32, s: i32) {
        let term = &mut lock(&self.inner).term;
        let word = Selection::new(SelectionType::Semantic, cell_at(term, x, y, s), Side::Left);
        term.selection = Some(word);
    }

    /// Extend the selection to the word at a pixel. Above or below the content
    /// this scrolls too.
    pub fn extend(&self, x: i32, y: i32, s: i32) {
        let term = &mut lock(&self.inner).term;
        if y < 0 {
            term.scroll_display(Scroll::Delta(1));
        } else if y >= term.screen_lines() as i32 * font::H * s {
            term.scroll_display(Scroll::Delta(-1));
        }
        let point = cell_at(term, x, y, s);
        if let Some(selection) = &mut term.selection {
            selection.update(point, Side::Left);
        }
    }

    pub fn select_all(&self) {
        let term = &mut lock(&self.inner).term;
        let start = Point::new(term.topmost_line(), Column(0));
        let end = Point::new(term.bottommost_line(), term.last_column());
        let mut all = Selection::new(SelectionType::Simple, start, Side::Left);
        all.update(end, Side::Right);
        term.selection = Some(all);
    }

    pub fn selected(&self) -> bool {
        lock(&self.inner).term.selection.is_some()
    }

    pub fn selection(&self) -> String {
        let text = lock(&self.inner).term.selection_to_string().unwrap_or_default();
        text.trim_end().to_string()
    }

    pub fn clear_selection(&self) {
        lock(&self.inner).term.selection = None;
    }

    /// Positive = back into the scrollback.
    pub fn scroll(&self, lines: i32) {
        lock(&self.inner).term.scroll_display(Scroll::Delta(lines));
    }

    pub fn draw(&self, c: &mut Canvas, rect: Rect, s: i32, focused: bool, look: &Look) {
        let g = lock(&self.inner);
        c.fill(rect, look.background);
        let rect = text_area(rect, s);
        let (cw, ch) = (font::W * s, font::H * s);
        let content = g.term.renderable_content();
        let colors = content.colors;
        let offset = content.display_offset as i32;
        let selection = content.selection;
        for cell in content.display_iter {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let x = rect.x + cell.point.column.0 as i32 * cw;
            let y = rect.y + (cell.point.line.0 + offset) * ch;
            let (fg, bg) = if selection.is_some_and(|s| s.contains(cell.point)) {
                (look.text, look.selected)
            } else {
                cell_colors(cell.fg, cell.bg, cell.flags, colors, look)
            };
            let w = if cell.flags.contains(Flags::WIDE_CHAR) { 2 * cw } else { cw };
            if bg != look.background {
                c.fill(Rect::new(x, y, w, ch), bg);
            }
            if cell.c != ' ' && !cell.flags.contains(Flags::HIDDEN) {
                c.glyph(x, y, cell.c, s, fg, cell.flags.contains(Flags::BOLD));
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                c.fill(Rect::new(x, y + ch - 2 * s, w, s), fg);
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                c.fill(Rect::new(x, y + ch / 2, w, s), fg);
            }
        }

        let cur = content.cursor;
        let row = cur.point.line.0 + offset;
        if cur.shape == CursorShape::Hidden || row < 0 || row >= g.term.screen_lines() as i32 {
            return;
        }
        let x = rect.x + cur.point.column.0 as i32 * cw;
        let y = rect.y + row * ch;
        let t = s + 1;
        match cur.shape {
            CursorShape::Beam => c.fill(Rect::new(x, y, t, ch), look.text),
            CursorShape::Underline => c.fill(Rect::new(x, y + ch - t, cw, t), look.text),
            CursorShape::Block if focused => {
                let cell = &g.term.grid()[cur.point];
                c.fill(Rect::new(x, y, cw, ch), look.text);
                if cell.c != ' ' {
                    c.glyph(x, y, cell.c, s, look.background, cell.flags.contains(Flags::BOLD));
                }
            }
            _ => c.outline(Rect::new(x, y, cw, ch), s, look.text),
        }
    }
}

/// A terminal's window without the small margin around its text.
pub fn text_area(r: Rect, s: i32) -> Rect {
    let pad = font::W / 2 * s;
    Rect::new(r.x + pad, r.y + pad, r.w - 2 * pad, r.h - 2 * pad)
}

/// The cell at a pixel of the text area, or the nearest one if it is outside.
fn cell_at(term: &Term<Listener>, x: i32, y: i32, s: i32) -> Point {
    let col = (x / (font::W * s)).clamp(0, term.columns() as i32 - 1);
    let row = (y / (font::H * s)).clamp(0, term.screen_lines() as i32 - 1);
    Point::new(Line(row - term.grid().display_offset() as i32), Column(col as usize))
}

fn from_rgb(c: Rgb) -> u32 {
    0xFF00_0000 | (c.b as u32) << 16 | (c.g as u32) << 8 | c.r as u32
}

/// A third of the way to the background.
fn dim(c: u32, look: &Look) -> u32 {
    let ch = |shift: u32| (((c >> shift & 0xFF) * 2 + (look.background >> shift & 0xFF)) / 3) << shift;
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

/// xterm's 256-colour palette, with our own first 16.
fn palette(i: usize, look: &Look) -> u32 {
    const LEVELS: [u32; 6] = [0, 0x5F, 0x87, 0xAF, 0xD7, 0xFF];
    match i {
        0..16 => look.ansi[i],
        16..232 => {
            let i = i - 16;
            rgb(LEVELS[i / 36] << 16 | LEVELS[i / 6 % 6] << 8 | LEVELS[i % 6])
        }
        _ => {
            let v = 8 + 10 * (i.min(255) as u32 - 232);
            rgb(v << 16 | v << 8 | v)
        }
    }
}

fn resolve(c: Color, colors: &Colors, look: &Look) -> u32 {
    let i = match c {
        Color::Spec(rgb) => return from_rgb(rgb),
        Color::Indexed(i) => i as usize,
        Color::Named(n) => n as usize,
    };
    if let Some(rgb) = colors[i] {
        return from_rgb(rgb);
    }
    match i {
        0..256 => palette(i, look),
        256 | 267 => look.text,
        257 => look.background,
        258 => look.text,
        259..267 => dim(look.ansi[i - 259], look),
        _ => dim(look.text, look),
    }
}

fn cell_colors(fg: Color, bg: Color, flags: Flags, colors: &Colors, look: &Look) -> (u32, u32) {
    // Bold text in one of the first 8 colours is drawn in its bright variant.
    let fg = match fg {
        Color::Named(n) if flags.contains(Flags::BOLD) && (n as usize) < 8 => {
            Color::Indexed((n as usize + 8) as u8)
        }
        Color::Indexed(i) if flags.contains(Flags::BOLD) && i < 8 => Color::Indexed(i + 8),
        c => c,
    };
    let mut fg = resolve(fg, colors, look);
    let mut bg = resolve(bg, colors, look);
    if flags.contains(Flags::DIM) {
        fg = dim(fg, look);
    }
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if flags.contains(Flags::HIDDEN) {
        fg = bg;
    }
    (fg, bg)
}

// Linux evdev key codes (linux/input-event-codes.h).
pub const KEY_ESC: u32 = 1;
pub const KEY_BACKSPACE: u32 = 14;
pub const KEY_TAB: u32 = 15;
pub const KEY_ENTER: u32 = 28;
pub const KEY_F1: u32 = 59;
pub const KEY_F10: u32 = 68;
pub const KEY_F11: u32 = 87;
pub const KEY_F12: u32 = 88;
pub const KEY_KPENTER: u32 = 96;
pub const KEY_HOME: u32 = 102;
pub const KEY_UP: u32 = 103;
pub const KEY_PAGEUP: u32 = 104;
pub const KEY_LEFT: u32 = 105;
pub const KEY_RIGHT: u32 = 106;
pub const KEY_END: u32 = 107;
pub const KEY_DOWN: u32 = 108;
pub const KEY_PAGEDOWN: u32 = 109;
pub const KEY_INSERT: u32 = 110;
pub const KEY_DELETE: u32 = 111;

/// The character a printable key gives on a US layout, unshifted and shifted.
fn us_char(key: u32) -> Option<(char, char)> {
    const ROWS: [(u32, &str, &str); 4] = [
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    ];
    if key == 57 {
        return Some((' ', ' '));
    }
    ROWS.iter().find_map(|&(first, lo, hi)| {
        let i = key.checked_sub(first)? as usize;
        Some((lo.chars().nth(i)?, hi.chars().nth(i)?))
    })
}

fn ctrl_byte(c: char) -> u8 {
    match c {
        'a'..='z' | 'A'..='Z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
        ' ' | '2' | '@' => 0,
        '[' | '3' | '{' => 0x1b,
        '\\' | '4' | '|' => 0x1c,
        ']' | '5' | '}' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '-' | '/' | '7' | '?' => 0x1f,
        '8' => 0x7f,
        _ => c as u8,
    }
}

/// The bytes a terminal sends for evdev `key` with `mods` (`ev::MOD_*`).
/// `None` for modifier keys and for printable keys typed without Ctrl or
/// Alt: those arrive as `InputEvent::Text`.
pub fn encode_key(key: u32, mods: u32, app_cursor: bool) -> Option<Vec<u8>> {
    let shift = mods & ev::MOD_SHIFT != 0;
    let alt = mods & ev::MOD_ALT != 0;
    let ctrl = mods & ev::MOD_CTRL != 0;
    // xterm's modifier parameter.
    let m = 1 + shift as u32 + 2 * alt as u32 + 4 * ctrl as u32;
    let cursor = |fin: char| {
        if m > 1 {
            format!("\x1b[1;{m}{fin}")
        } else if app_cursor {
            format!("\x1bO{fin}")
        } else {
            format!("\x1b[{fin}")
        }
    };
    let tilde = |n: u32| if m > 1 { format!("\x1b[{n};{m}~") } else { format!("\x1b[{n}~") };
    let seq = match key {
        KEY_UP => cursor('A'),
        KEY_DOWN => cursor('B'),
        KEY_RIGHT => cursor('C'),
        KEY_LEFT => cursor('D'),
        KEY_HOME => cursor('H'),
        KEY_END => cursor('F'),
        KEY_INSERT => tilde(2),
        KEY_DELETE => tilde(3),
        KEY_PAGEUP => tilde(5),
        KEY_PAGEDOWN => tilde(6),
        KEY_F1..=KEY_F10 | KEY_F11 | KEY_F12 => {
            let n = match key {
                KEY_F11 => 23,
                KEY_F12 => 24,
                _ => key - KEY_F1 + 1,
            };
            if n <= 4 {
                let fin = (b'P' + n as u8 - 1) as char;
                if m > 1 { format!("\x1b[1;{m}{fin}") } else { format!("\x1bO{fin}") }
            } else {
                // F5.. use 15, 17, 18, 19, 20, 21 (16 and 22 are skipped).
                tilde([15, 17, 18, 19, 20, 21].get(n as usize - 5).copied().unwrap_or(n))
            }
        }
        _ => {
            let b: Vec<u8> = match key {
                KEY_ENTER | KEY_KPENTER => vec![b'\r'],
                KEY_BACKSPACE => vec![if ctrl { 0x08 } else { 0x7f }],
                KEY_TAB if shift => b"\x1b[Z".to_vec(),
                KEY_TAB => vec![b'\t'],
                KEY_ESC => vec![0x1b],
                _ => {
                    let (lo, hi) = us_char(key)?;
                    let c = if shift { hi } else { lo };
                    if ctrl {
                        vec![ctrl_byte(c)]
                    } else if alt {
                        c.to_string().into_bytes()
                    } else {
                        return None;
                    }
                }
            };
            return Some(if alt { [&[0x1b][..], &b].concat() } else { b });
        }
    };
    Some(seq.into_bytes())
}
