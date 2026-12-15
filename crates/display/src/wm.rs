//! Window manager state: windows, focus, z-order, layout for both modes,
//! input routing and the per-owner event queues. Pure logic under the
//! display lock; side effects that must happen outside it go to `fx`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use wlx_api::{Errno, GuestEvent, InputEvent, Mode, Pid, ShellEvent, TtyPort, WindowId, ev};

use crate::draw::{DARK, Frame, Look, Metrics, Rect, clampi, fit};
use crate::font;
use crate::term::{Terminal, text_area};

const MAX_QUEUE: usize = 1024;
const MAX_WINDOWS_PER_OWNER: usize = 64;
const MAX_TITLE: usize = 256;
const MAX_SURFACE: u32 = 16384;
const MAX_TERM_SCALE: i32 = 8;

/// A call into the runtime's tty, made by the display's tty thread so that
/// no display lock is ever held while the runtime runs.
pub enum TtyCmd {
    Input(Arc<dyn TtyPort>, Vec<u8>),
    Resize(Arc<dyn TtyPort>, u16, u16),
    Close(Arc<dyn TtyPort>),
}

impl TtyCmd {
    pub fn run(self) {
        match self {
            TtyCmd::Input(p, bytes) => p.input(&bytes),
            TtyCmd::Resize(p, cols, rows) => p.resize(cols, rows),
            TtyCmd::Close(p) => p.close(),
        }
    }
}

/// Work for the display to do after releasing the state lock.
#[derive(Default)]
pub struct Effects {
    pub tty: Vec<TtyCmd>,
    /// Owners to SIGKILL (a second close of an unresponsive window).
    pub kill: Vec<Pid>,
    pub events: bool,
    pub shell: bool,
    pub dirty: bool,
}

pub enum Kind {
    App { frame: Option<Frame> },
    Term(Arc<Terminal>),
}

pub struct Win {
    pub id: WindowId,
    /// 0 for terminal windows (owned by the compositor).
    pub owner: Pid,
    pub title: String,
    pub fixed: bool,
    pub kind: Kind,
    /// Desktop client rect when not maximized.
    pub float: Rect,
    pub maximized: bool,
    /// Where the content is on the surface now.
    pub client: Rect,
    pub close_asked: bool,
}

impl Win {
    fn is_app(&self) -> bool {
        matches!(self.kind, Kind::App { .. })
    }
}

#[derive(Default)]
pub struct Queue {
    events: VecDeque<GuestEvent>,
    woken: bool,
}

pub enum Polled {
    Event(GuestEvent),
    Woken,
    Empty,
}

#[derive(Clone, Copy)]
enum Grab {
    /// Pointer pressed in an app's content: moves and releases go there.
    App { win: WindowId, buttons: u32 },
    Move { win: WindowId, dx: i32, dy: i32 },
    Resize { win: WindowId, x0: i32, y0: i32, w0: i32, h0: i32 },
    /// Drag on a terminal scrolls its history. `tap` while the pointer is
    /// still close to where it went down, (x0, y0).
    Scroll { win: WindowId, last_y: i32, acc: i32, x0: i32, y0: i32, tap: bool },
    /// After a long press on a terminal ([`State::select`]): drag selects more.
    Select { win: WindowId },
}

impl Grab {
    fn win(&self) -> WindowId {
        match *self {
            Grab::App { win, .. }
            | Grab::Move { win, .. }
            | Grab::Resize { win, .. }
            | Grab::Scroll { win, .. }
            | Grab::Select { win } => win,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Hit {
    Nothing,
    AppsButton,
    NewTerminal,
    TaskButton(WindowId),
    Close(WindowId),
    Maximize(WindowId),
    Title(WindowId),
    Grip(WindowId),
    Client(WindowId),
}

pub struct State {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    /// Steps by which terminal text is bigger than normal.
    zoom: i32,
    pub mode: Mode,
    pub look: &'static Look,
    /// Bottom to top.
    pub wins: Vec<Win>,
    pub focus: Option<WindowId>,
    next_id: WindowId,
    queues: HashMap<Pid, Queue>,
    shell: VecDeque<ShellEvent>,
    /// Pointer key (0 = mouse, touch id + 1) to what it is dragging.
    grabs: HashMap<u32, Grab>,
    pub fx: Effects,
}

fn clean_title(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect()
}

/// Surface coordinates from Android floats (NaN = 0, far values clamped).
fn pt(x: f32, y: f32) -> (i32, i32) {
    const LIM: i32 = 1 << 20;
    ((x as i32).clamp(-LIM, LIM), (y as i32).clamp(-LIM, LIM))
}

impl State {
    pub fn new() -> State {
        State {
            width: 1280,
            height: 800,
            dpi: 160,
            zoom: 0,
            mode: Mode::Phone,
            look: &DARK,
            wins: Vec::new(),
            focus: None,
            next_id: 1,
            queues: HashMap::new(),
            shell: VecDeque::new(),
            grabs: HashMap::new(),
            fx: Effects::default(),
        }
    }

    pub fn metrics(&self) -> Metrics {
        Metrics::new(self.dpi)
    }

    /// Surface pixels per font pixel in terminals.
    pub fn term_scale(&self) -> i32 {
        self.metrics().s.saturating_add(self.zoom).clamp(1, MAX_TERM_SCALE)
    }

    fn index(&self, id: WindowId) -> Option<usize> {
        self.wins.iter().position(|w| w.id == id)
    }

    pub fn win(&self, id: WindowId) -> Option<&Win> {
        self.wins.iter().find(|w| w.id == id)
    }

    fn win_mut(&mut self, id: WindowId) -> Option<&mut Win> {
        self.wins.iter_mut().find(|w| w.id == id)
    }

    pub fn focused(&self) -> Option<&Win> {
        self.focus.and_then(|id| self.win(id))
    }

    /// An app window of `owner`, or `Badf`.
    pub fn app_mut(&mut self, owner: Pid, id: WindowId) -> Result<&mut Win, Errno> {
        match self.win_mut(id) {
            Some(w) if w.owner == owner && w.is_app() => Ok(w),
            _ => Err(Errno::Badf),
        }
    }

    pub fn terminal(&self, id: WindowId) -> Option<&Arc<Terminal>> {
        match &self.win(id)?.kind {
            Kind::Term(t) => Some(t),
            Kind::App { .. } => None,
        }
    }

    pub fn focused_terminal(&self) -> Option<&Arc<Terminal>> {
        self.terminal(self.focus?)
    }

    // ------------------------------------------------------------ events

    fn post(&mut self, owner: Pid, ev: GuestEvent) {
        let q = self.queues.entry(owner).or_default();
        if q.events.len() >= MAX_QUEUE {
            q.events.pop_front();
        }
        q.events.push_back(ev);
        self.fx.events = true;
    }

    /// Queue an event for window `id` if it is an app window.
    fn post_to(&mut self, id: WindowId, ev: GuestEvent) {
        if let Some(w) = self.win(id).filter(|w| w.is_app()) {
            let owner = w.owner;
            self.post(owner, GuestEvent { window: id, ..ev });
        }
    }

    pub fn take_event(&mut self, owner: Pid) -> Polled {
        let q = self.queues.entry(owner).or_default();
        if let Some(ev) = q.events.pop_front() {
            Polled::Event(ev)
        } else if std::mem::take(&mut q.woken) {
            Polled::Woken
        } else {
            Polled::Empty
        }
    }

    pub fn wake(&mut self, owner: Pid) {
        self.queues.entry(owner).or_default().woken = true;
        self.fx.events = true;
    }

    pub fn shell_event(&mut self, e: ShellEvent) {
        if !self.shell.contains(&e) {
            self.shell.push_back(e);
            self.fx.shell = true;
        }
    }

    pub fn take_shell_event(&mut self) -> Option<ShellEvent> {
        self.shell.pop_front()
    }

    fn changed(&mut self) {
        self.shell_event(ShellEvent::WindowsChanged);
        self.fx.dirty = true;
    }

    // ------------------------------------------------------------ windows

    pub fn add_window(&mut self, owner: Pid, title: &str, pref: (u32, u32), fixed: bool, kind: Kind)
        -> Result<WindowId, Errno> {
        if owner != 0 && self.wins.iter().filter(|w| w.owner == owner).count() >= MAX_WINDOWS_PER_OWNER {
            return Err(Errno::Again);
        }
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        let float = self.initial_float(pref);
        self.wins.push(Win {
            id,
            owner,
            title: clean_title(title),
            fixed,
            kind,
            float,
            maximized: false,
            client: Rect::default(),
            close_asked: false,
        });
        // The new window's client rect is empty, so this queues its RESIZE.
        self.relayout();
        self.focus_window(id);
        self.changed();
        Ok(id)
    }

    fn initial_float(&self, (pw, ph): (u32, u32)) -> Rect {
        let m = self.metrics();
        let (sw, sh) = (self.width as i32, self.height as i32);
        let work_h = sh - m.task - m.title;
        let w = if pw == 0 { sw * 2 / 3 } else { pw.min(MAX_SURFACE) as i32 };
        let h = if ph == 0 { work_h * 2 / 3 } else { ph.min(MAX_SURFACE) as i32 };
        let n = (self.wins.len() % 6) as i32;
        let step = 3 * m.pad;
        Rect::new(step * (n + 1), m.title + m.pad + step * n, w, h)
    }

    pub fn remove_window(&mut self, id: WindowId) -> Option<Win> {
        let i = self.index(id)?;
        let w = self.wins.remove(i);
        self.grabs.retain(|_, g| g.win() != id);
        if self.focus == Some(id) {
            self.focus = None;
            if let Some(top) = self.wins.last().map(|w| w.id) {
                self.focus_window(top);
            }
        }
        self.changed();
        Some(w)
    }

    /// Raise and focus.
    pub fn focus_window(&mut self, id: WindowId) {
        let Some(i) = self.index(id) else { return };
        if i + 1 != self.wins.len() {
            let w = self.wins.remove(i);
            self.wins.push(w);
            self.fx.dirty = true;
        }
        if self.focus != Some(id) {
            if let Some(old) = self.focus {
                self.post_to(old, GuestEvent { kind: ev::FOCUS_OUT, ..Default::default() });
            }
            self.focus = Some(id);
            self.post_to(id, GuestEvent { kind: ev::FOCUS_IN, ..Default::default() });
            self.changed();
        }
    }

    pub fn set_title(&mut self, id: WindowId, title: &str) {
        let title = clean_title(title);
        if let Some(w) = self.win_mut(id).filter(|w| w.title != title) {
            w.title = title;
            self.changed();
        }
    }

    /// The user asked to close `id`: apps get LNX_EV_CLOSE (and are killed
    /// if asked twice); terminals go away and their tty is hung up.
    pub fn request_close(&mut self, id: WindowId) {
        let Some(w) = self.win_mut(id) else { return };
        if !w.is_app() {
            if let Some(Win { kind: Kind::Term(t), .. }) = self.remove_window(id) {
                if let Some(port) = t.close() {
                    self.fx.tty.push(TtyCmd::Close(port));
                }
            }
        } else if w.close_asked {
            let owner = w.owner;
            self.fx.kill.push(owner);
        } else {
            w.close_asked = true;
            self.post_to(id, GuestEvent { kind: ev::CLOSE, ..Default::default() });
        }
    }

    /// A terminal's processes all exited.
    pub fn terminal_hung_up(&mut self, id: WindowId) {
        if self.terminal(id).is_some() {
            if let Some(Win { kind: Kind::Term(t), .. }) = self.remove_window(id) {
                t.close();
            }
        }
    }

    pub fn attach_tty(&mut self, id: WindowId, port: Arc<dyn TtyPort>) {
        let size = self.terminal(id).and_then(|t| t.attach(port.clone()));
        self.fx.tty.push(match size {
            Some((cols, rows)) => TtyCmd::Resize(port, cols, rows),
            None => TtyCmd::Close(port),
        });
    }

    pub fn process_exited(&mut self, owner: Pid) {
        let ids: Vec<WindowId> =
            self.wins.iter().filter(|w| w.owner == owner && w.is_app()).map(|w| w.id).collect();
        for id in ids {
            self.remove_window(id);
        }
        self.queues.remove(&owner);
    }

    // ------------------------------------------------------------ layout

    pub fn set_surface(&mut self, width: u32, height: u32, dpi: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.width = width.min(MAX_SURFACE);
        self.height = height.min(MAX_SURFACE);
        self.dpi = if dpi == 0 { 160 } else { dpi };
        self.relayout();
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.grabs.clear();
            self.relayout();
        }
    }

    fn work_rect(&self, m: &Metrics) -> Rect {
        let (sw, sh) = (self.width as i32, self.height as i32);
        Rect::new(0, m.title, sw, (sh - m.task - m.title).max(1))
    }

    fn clamp_float(&self, r: Rect, m: &Metrics) -> Rect {
        let sw = self.width as i32;
        let work = self.work_rect(m);
        let w = clampi(r.w, m.min_w.min(work.w), work.w);
        let h = clampi(r.h, m.min_h.min(work.h), work.h);
        // Keep enough of the title bar on screen to grab it again.
        let vis = (2 * m.title).min(w);
        Rect::new(clampi(r.x, vis - w, sw - vis), clampi(r.y, m.title, work.y + work.h), w, h)
    }

    /// Recompute every client rect; RESIZE apps and terminals whose size changed.
    pub fn relayout(&mut self) {
        let m = self.metrics();
        let (sw, sh) = (self.width as i32, self.height as i32);
        let term_s = self.term_scale();
        for i in 0..self.wins.len() {
            let rect = match self.mode {
                Mode::Phone => Rect::new(0, m.bar, sw, (sh - m.bar).max(1)),
                Mode::Desktop if self.wins[i].maximized => self.work_rect(&m),
                Mode::Desktop => {
                    let f = self.clamp_float(self.wins[i].float, &m);
                    self.wins[i].float = f;
                    f
                }
            };
            let w = &mut self.wins[i];
            let resized = (rect.w, rect.h) != (w.client.w, w.client.h);
            w.client = rect;
            match &w.kind {
                Kind::App { .. } => {
                    if resized {
                        let resize = GuestEvent { kind: ev::RESIZE, x: rect.w, y: rect.h, ..Default::default() };
                        let id = w.id;
                        self.post_to(id, resize);
                    }
                }
                Kind::Term(t) => {
                    let rect = text_area(rect, term_s);
                    let cols = clampi(rect.w / (font::W * term_s), 2, 1000) as u16;
                    let rows = clampi(rect.h / (font::H * term_s), 1, 1000) as u16;
                    if let Some(port) = t.resize(cols, rows) {
                        self.fx.tty.push(TtyCmd::Resize(port, cols, rows));
                    }
                }
            }
        }
        self.fx.dirty = true;
    }

    fn toggle_maximize(&mut self, id: WindowId) {
        if let Some(w) = self.win_mut(id) {
            w.maximized = !w.maximized;
            self.relayout();
        }
    }

    // ------------------------------------------------------------ hit testing

    pub fn close_button(&self, w: &Win, m: &Metrics) -> Rect {
        Rect::new(w.client.x + w.client.w - m.title, w.client.y - m.title, m.title, m.title)
    }

    pub fn max_button(&self, w: &Win, m: &Metrics) -> Rect {
        let c = self.close_button(w, m);
        Rect::new(c.x - m.title, c.y, m.title, m.title)
    }

    fn grip(&self, w: &Win, m: &Metrics) -> Rect {
        let c = w.client;
        Rect::new(c.x + c.w - m.grip, c.y + c.h - m.grip, m.grip * 3 / 2, m.grip * 3 / 2)
    }

    pub fn clock_w(&self, m: &Metrics) -> i32 {
        m.text_w(5) + 2 * m.pad
    }

    fn in_opening_order(&self) -> Vec<WindowId> {
        let mut ids: Vec<WindowId> = self.wins.iter().map(|w| w.id).collect();
        ids.sort_unstable();
        ids
    }

    /// Taskbar entries, one per window in opening order, after the apps
    /// button and the "+".
    pub fn task_buttons(&self, m: &Metrics) -> Vec<(WindowId, Rect)> {
        let ids = self.in_opening_order();
        let (sw, sh) = (self.width as i32, self.height as i32);
        let x0 = 2 * m.task + m.gap;
        let avail = sw - x0 - self.clock_w(m);
        let bw = (avail / ids.len().max(1) as i32).min(m.task_btn).max(1);
        let y = sh - m.task + m.gap;
        ids.into_iter()
            .enumerate()
            .map(|(i, id)| (id, Rect::new(x0 + i as i32 * bw, y, bw - m.gap, m.task - 2 * m.gap)))
            .collect()
    }

    /// Phone mode's status bar: a tab for each window in opening order, then
    /// the "+".
    pub fn phone_tabs(&self, m: &Metrics) -> (Vec<(WindowId, Rect)>, Rect) {
        let ids = self.in_opening_order();
        let plus_w = 2 * m.bar;
        let avail = self.width as i32 - plus_w - self.clock_w(m);
        let tw = (avail / ids.len().max(1) as i32).min(m.task_btn).max(1);
        let plus = Rect::new(ids.len() as i32 * tw, 0, plus_w, m.bar);
        let tabs = ids.into_iter().enumerate().map(|(i, id)| (id, Rect::new(i as i32 * tw, 0, tw, m.bar))).collect();
        (tabs, plus)
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        let m = self.metrics();
        if self.mode == Mode::Phone {
            if y < m.bar {
                let (tabs, plus) = self.phone_tabs(&m);
                if plus.contains(x, y) {
                    return Hit::NewTerminal;
                }
                return tabs.into_iter().find(|(_, r)| r.contains(x, y)).map_or(Hit::Nothing, |(id, _)| Hit::TaskButton(id));
            }
            return match self.focused() {
                Some(w) if w.client.contains(x, y) => Hit::Client(w.id),
                _ => Hit::Nothing,
            };
        }
        let sh = self.height as i32;
        if y >= sh - m.task {
            if x < m.task {
                return Hit::AppsButton;
            }
            if x < 2 * m.task {
                return Hit::NewTerminal;
            }
            return self
                .task_buttons(&m)
                .into_iter()
                .find(|(_, r)| r.contains(x, y))
                .map_or(Hit::Nothing, |(id, _)| Hit::TaskButton(id));
        }
        for w in self.wins.iter().rev() {
            let c = w.client;
            if !w.maximized && self.grip(w, &m).contains(x, y) {
                return Hit::Grip(w.id);
            }
            if c.contains(x, y) {
                return Hit::Client(w.id);
            }
            if Rect::new(c.x, c.y - m.title, c.w, m.title).contains(x, y) {
                return if self.close_button(w, &m).contains(x, y) {
                    Hit::Close(w.id)
                } else if self.max_button(w, &m).contains(x, y) {
                    Hit::Maximize(w.id)
                } else {
                    Hit::Title(w.id)
                };
            }
        }
        Hit::Nothing
    }

    /// Surface point to window content coordinates (frame pixels for
    /// letterboxed fixed-size windows).
    fn to_window(&self, w: &Win, x: i32, y: i32) -> (i32, i32) {
        match &w.kind {
            Kind::App { frame: Some(f) } if w.fixed => {
                let d = fit(f.w, f.h, w.client);
                let map = |v: i32, o: i32, n: u32, len: i32| {
                    ((v - o) as i64 * n as i64).div_euclid(len.max(1) as i64) as i32
                };
                (map(x, d.x, f.w, d.w), map(y, d.y, f.h, d.h))
            }
            _ => (x - w.client.x, y - w.client.y),
        }
    }

    fn pointer_event(&mut self, id: WindowId, kind: u32, x: i32, y: i32, button: u32, pointer: u32) {
        let Some(w) = self.win(id) else { return };
        let (x, y) = self.to_window(w, x, y);
        self.post_to(id, GuestEvent { kind, x, y, key: button, pointer, ..Default::default() });
    }

    // ------------------------------------------------------------ input

    pub fn input(&mut self, e: InputEvent) {
        match e {
            InputEvent::TouchDown { pointer, x, y } => self.pointer_down(pointer.saturating_add(1), 1, x, y),
            InputEvent::TouchMove { pointer, x, y } => self.pointer_move(pointer.saturating_add(1), x, y),
            InputEvent::TouchUp { pointer, x, y } => self.pointer_up(pointer.saturating_add(1), 1, x, y),
            InputEvent::MouseMove { x, y } => self.pointer_move(0, x, y),
            InputEvent::MouseButton { button, down: true, x, y } => self.pointer_down(0, button, x, y),
            InputEvent::MouseButton { button, down: false, x, y } => self.pointer_up(0, button, x, y),
            InputEvent::Scroll { dx, dy, x, y } => self.scroll(dx, dy, x, y),
            InputEvent::Key { key, down, mods } => self.key(key, down, mods),
            InputEvent::Text(s) => self.text(&s),
        }
    }

    fn pointer_down(&mut self, pointer: u32, button: u32, x: f32, y: f32) {
        let (x, y) = pt(x, y);
        let bit = 1u32.checked_shl(button).unwrap_or(0);
        // Further buttons of a mouse already pressed in an app go to that app.
        if let Some(Grab::App { win, buttons }) = self.grabs.get(&pointer).copied() {
            self.grabs.insert(pointer, Grab::App { win, buttons: buttons | bit });
            self.pointer_event(win, ev::POINTER_DOWN, x, y, button, pointer);
            return;
        }
        match self.hit(x, y) {
            Hit::Nothing => {}
            Hit::AppsButton => self.shell_event(ShellEvent::OpenLauncher),
            Hit::NewTerminal => self.shell_event(ShellEvent::NewTerminal),
            Hit::TaskButton(id) => self.focus_window(id),
            Hit::Close(id) => {
                self.focus_window(id);
                self.request_close(id);
            }
            Hit::Maximize(id) => {
                self.focus_window(id);
                self.toggle_maximize(id);
            }
            Hit::Title(id) => {
                self.focus_window(id);
                if let Some(w) = self.win(id).filter(|w| !w.maximized) {
                    let grab = Grab::Move { win: id, dx: x - w.float.x, dy: y - w.float.y };
                    self.grabs.insert(pointer, grab);
                }
            }
            Hit::Grip(id) => {
                self.focus_window(id);
                if let Some(w) = self.win(id) {
                    let grab = Grab::Resize { win: id, x0: x, y0: y, w0: w.float.w, h0: w.float.h };
                    self.grabs.insert(pointer, grab);
                }
            }
            Hit::Client(id) => {
                self.focus_window(id);
                if self.terminal(id).is_some() {
                    let fingers = self.grabs.len();
                    self.grabs.retain(|p, g| *p == pointer || g.win() != id);
                    // A second finger makes it a pinch: neither scrolls.
                    if self.grabs.len() == fingers {
                        let grab = Grab::Scroll { win: id, last_y: y, acc: 0, x0: x, y0: y, tap: true };
                        self.grabs.insert(pointer, grab);
                    }
                } else {
                    self.grabs.insert(pointer, Grab::App { win: id, buttons: bit });
                    self.pointer_event(id, ev::POINTER_DOWN, x, y, button, pointer);
                }
            }
        }
    }

    fn pointer_move(&mut self, pointer: u32, x: f32, y: f32) {
        let (x, y) = pt(x, y);
        match self.grabs.get(&pointer).copied() {
            Some(Grab::App { win, buttons }) => {
                let button = (1..32).find(|b| buttons & 1 << b != 0).unwrap_or(0);
                self.pointer_event(win, ev::POINTER_MOVE, x, y, button, pointer);
            }
            Some(Grab::Move { win, dx, dy }) => {
                if let Some(w) = self.win_mut(win) {
                    w.float.x = x - dx;
                    w.float.y = y - dy;
                    self.relayout();
                }
            }
            Some(Grab::Resize { win, x0, y0, w0, h0 }) => {
                if let Some(w) = self.win_mut(win) {
                    w.float.w = w0 + (x - x0);
                    w.float.h = h0 + (y - y0);
                    self.relayout();
                }
            }
            Some(Grab::Scroll { win, last_y, acc, x0, y0, tap }) => {
                let ch = font::H * self.term_scale();
                let tap = tap && (x - x0).abs() < ch && (y - y0).abs() < ch;
                let acc = acc + (y - last_y);
                let lines = acc / ch;
                if lines != 0 {
                    if let Some(t) = self.terminal(win) {
                        t.scroll(lines);
                    }
                    self.fx.dirty = true;
                }
                self.grabs.insert(pointer, Grab::Scroll { win, last_y: y, acc: acc - lines * ch, x0, y0, tap });
            }
            Some(Grab::Select { win }) => {
                let s = self.term_scale();
                if let Some(Win { kind: Kind::Term(t), client, .. }) = self.win(win) {
                    let area = text_area(*client, s);
                    t.extend(x - area.x, y - area.y, s);
                    self.fx.dirty = true;
                }
            }
            None if pointer == 0 => {
                if let Hit::Client(id) = self.hit(x, y) {
                    self.pointer_event(id, ev::POINTER_MOVE, x, y, 0, 0);
                }
            }
            None => {}
        }
    }

    fn pointer_up(&mut self, pointer: u32, button: u32, x: f32, y: f32) {
        let (x, y) = pt(x, y);
        match self.grabs.remove(&pointer) {
            Some(Grab::App { win, buttons }) => {
                let left = buttons & !1u32.checked_shl(button).unwrap_or(0);
                if left != 0 {
                    self.grabs.insert(pointer, Grab::App { win, buttons: left });
                }
                self.pointer_event(win, ev::POINTER_UP, x, y, button, pointer);
            }
            // Touch (mouse is pointer 0): the user wants to type, unless the
            // tap ends a selection.
            Some(Grab::Scroll { win, tap: true, .. }) if pointer != 0 => {
                if self.terminal(win).is_some_and(|t| !t.selected()) {
                    self.shell_event(ShellEvent::ShowKeyboard);
                }
            }
            Some(_) | None => {}
        }
    }

    fn scroll(&mut self, dx: f32, dy: f32, x: f32, y: f32) {
        let (px, py) = pt(x, y);
        let Hit::Client(id) = self.hit(px, py) else { return };
        let (dx, dy) = pt(dx, dy);
        if let Some(t) = self.terminal(id) {
            let ch = font::H * self.term_scale();
            let lines = if dy.abs() >= ch { dy / ch } else { dy.signum() };
            // Scrolling down shows newer lines: less history.
            t.scroll(-lines);
            self.fx.dirty = true;
        } else {
            self.post_to(id, GuestEvent { kind: ev::SCROLL, x: dx, y: dy, ..Default::default() });
        }
    }

    fn key(&mut self, key: u32, down: bool, mods: u32) {
        let Some(id) = self.focus else { return };
        if let Some(t) = self.terminal(id) {
            if down {
                if let Some((port, bytes)) = t.key(key, mods) {
                    self.fx.tty.push(TtyCmd::Input(port, bytes));
                }
                self.fx.dirty = true;
            }
        } else {
            let kind = if down { ev::KEY_DOWN } else { ev::KEY_UP };
            self.post_to(id, GuestEvent { kind, key, mods, ..Default::default() });
        }
    }

    fn text(&mut self, s: &str) {
        let Some(id) = self.focus else { return };
        if let Some(t) = self.terminal(id) {
            if let Some((port, bytes)) = t.text(s) {
                self.fx.tty.push(TtyCmd::Input(port, bytes));
            }
            self.fx.dirty = true;
        } else {
            for c in s.chars() {
                self.post_to(id, GuestEvent { kind: ev::TEXT, codepoint: c as u32, ..Default::default() });
            }
        }
    }

    // ------------------------------------------------------------ copy, paste, text size

    pub fn select(&mut self, x: f32, y: f32) -> bool {
        let (x, y) = pt(x, y);
        let Hit::Client(id) = self.hit(x, y) else { return false };
        let s = self.term_scale();
        let Some(Win { kind: Kind::Term(t), client, .. }) = self.win(id) else { return false };
        let area = text_area(*client, s);
        t.select(x - area.x, y - area.y, s);
        for g in self.grabs.values_mut().filter(|g| matches!(g, Grab::Scroll { win, .. } if *win == id)) {
            *g = Grab::Select { win: id };
        }
        self.fx.dirty = true;
        true
    }

    pub fn clear_selection(&mut self) {
        for w in &self.wins {
            if let Kind::Term(t) = &w.kind {
                t.clear_selection();
            }
        }
        self.fx.dirty = true;
    }

    pub fn paste(&mut self, s: &str) {
        if let Some((port, bytes)) = self.focused_terminal().and_then(|t| t.paste(s)) {
            self.fx.tty.push(TtyCmd::Input(port, bytes));
            self.fx.dirty = true;
        }
    }

    pub fn zoom_text(&mut self, zoom: i32) -> i32 {
        self.zoom = zoom;
        self.zoom = self.term_scale() - self.metrics().s;
        self.relayout();
        self.zoom
    }
}
