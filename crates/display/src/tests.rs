//! Host tests: window lifecycle, event routing, terminals, key encoding and
//! golden images (tests/golden/*.png; written when missing or with
//! UPDATE_GOLDEN=1, compared otherwise).

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wlx_api::{
    Compositor, Errno, FrameBuffer, GuestEvent, InputEvent, Mode, Pid, ProcessControl, ShellEvent,
    TtyPort, WIN_FIXED_SIZE, WIN_RESIZABLE, WindowHost, WindowId, WindowInfo, ev,
};

use crate::draw::{DARK, Rect, rgb};
use crate::term;
use crate::{Display, lock};

fn display() -> Arc<Display> {
    Display::with_clock(|| "12:34".to_string())
}

fn events(d: &Display, owner: Pid) -> Vec<GuestEvent> {
    let mut v = Vec::new();
    while let Some(e) = d.poll_event(owner, Some(Duration::ZERO)) {
        v.push(e);
    }
    v
}

fn kinds(evs: &[GuestEvent]) -> Vec<u32> {
    evs.iter().map(|e| e.kind).collect()
}

fn resize(window: WindowId, w: i32, h: i32) -> GuestEvent {
    GuestEvent { kind: ev::RESIZE, window, x: w, y: h, ..Default::default() }
}

fn client(d: &Display, id: WindowId) -> Rect {
    lock(&d.state).win(id).unwrap().client
}

fn focused(d: &Display) -> Vec<WindowId> {
    d.windows().iter().filter(|w| w.focused).map(|w| w.id).collect()
}

fn click(d: &Display, x: i32, y: i32) {
    let (x, y) = (x as f32, y as f32);
    d.input(InputEvent::MouseButton { button: 1, down: true, x, y });
    d.input(InputEvent::MouseButton { button: 1, down: false, x, y });
}

fn drag(d: &Display, from: (i32, i32), to: (i32, i32)) {
    let (x, y) = (from.0 as f32, from.1 as f32);
    d.input(InputEvent::MouseButton { button: 1, down: true, x, y });
    let (x, y) = (to.0 as f32, to.1 as f32);
    d.input(InputEvent::MouseMove { x, y });
    d.input(InputEvent::MouseButton { button: 1, down: false, x, y });
}

fn tap(d: &Display, x: f32, y: f32) {
    d.input(InputEvent::TouchDown { pointer: 0, x, y });
    d.input(InputEvent::TouchUp { pointer: 0, x, y });
}

/// RGBA bytes of a `w` x `h` frame.
fn pattern(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            v.extend_from_slice(&f(x, y));
        }
    }
    v
}

fn gradient(w: u32, h: u32) -> Vec<u8> {
    pattern(w, h, |x, y| [(x * 255 / w) as u8, (y * 255 / h) as u8, 160, 255])
}

fn render(d: &Display, w: u32, h: u32, force: bool) -> (bool, Vec<u32>) {
    let mut px = vec![0u32; (w * h) as usize];
    let mut fb = FrameBuffer { pixels: &mut px, width: w, height: h, stride: w };
    let drew = d.render(&mut fb, force);
    (drew, px)
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(rgba).unwrap();
    writer.finish().unwrap();
}

fn read_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn golden(name: &str, d: &Display) {
    let info = d.display_info();
    let (w, h) = (info.width, info.height);
    let (drew, px) = render(d, w, h, true);
    assert!(drew);
    let rgba: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let path = dir.join(format!("{name}.png"));
    let update = std::env::var_os("UPDATE_GOLDEN").is_some_and(|v| v == "1");
    if update || !path.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        write_png(&path, w, h, &rgba);
        return;
    }
    let (gw, gh, gold) = read_png(&path);
    if (gw, gh) != (w, h) || gold != rgba {
        let actual = dir.join(format!("{name}.actual.png"));
        write_png(&actual, w, h, &rgba);
        panic!("{name}: rendering differs from {} (see {})", path.display(), actual.display());
    }
}

#[derive(Default, Debug)]
struct PortLog {
    input: Vec<u8>,
    resizes: Vec<(u16, u16)>,
    closed: bool,
}

#[derive(Default)]
struct FakePort {
    log: Mutex<PortLog>,
    cv: Condvar,
}

impl TtyPort for FakePort {
    fn input(&self, bytes: &[u8]) {
        lock(&self.log).input.extend_from_slice(bytes);
        self.cv.notify_all();
    }
    fn resize(&self, cols: u16, rows: u16) {
        lock(&self.log).resizes.push((cols, rows));
        self.cv.notify_all();
    }
    fn close(&self) {
        lock(&self.log).closed = true;
        self.cv.notify_all();
    }
}

impl FakePort {
    /// Calls arrive on the display's tty thread: wait for them.
    fn wait(&self, done: impl Fn(&PortLog) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut g = lock(&self.log);
        while !done(&g) {
            let now = Instant::now();
            assert!(now < deadline, "timed out; port saw {:?}", *g);
            g = self.cv.wait_timeout(g, deadline - now).unwrap().0;
        }
    }
}

#[derive(Default)]
struct Killer(Mutex<Vec<(Pid, u32)>>);

impl ProcessControl for Killer {
    fn kill(&self, pid: Pid, sig: u32) {
        lock(&self.0).push((pid, sig));
    }
}

#[test]
fn window_lifecycle() {
    let d = display();
    d.set_surface(360, 640, 160);
    let id = d.create_window(7, "One", 100, 80, WIN_RESIZABLE).unwrap();
    let evs = events(&d, 7);
    // Phone mode: full width, below the 24 px status bar.
    assert_eq!(evs[0], resize(id, 360, 616));
    assert_eq!(kinds(&evs[1..]), [ev::FOCUS_IN]);
    assert_eq!(d.window_size(7, id), Ok((360, 616)));
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::WindowsChanged));
    assert_eq!(d.wait_shell_event(Duration::ZERO), None);
    assert_eq!(d.windows(), [WindowInfo { id, owner: 7, title: "One".into(), focused: true }]);

    d.set_title(7, id, "Renamed").unwrap();
    assert_eq!(d.windows()[0].title, "Renamed");
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::WindowsChanged));

    // Other processes cannot touch it.
    assert_eq!(d.destroy_window(8, id), Err(Errno::Badf));
    assert_eq!(d.set_title(8, id, "x"), Err(Errno::Badf));
    assert_eq!(d.window_size(8, id), Err(Errno::Badf));
    assert_eq!(d.present(8, id, &[0; 4], 1, 1, 4), Err(Errno::Badf));

    let id2 = d.create_window(7, "Two", 0, 0, 0).unwrap();
    assert_eq!(focused(&d), [id2]);
    let evs = events(&d, 7);
    assert_eq!(kinds(&evs), [ev::RESIZE, ev::FOCUS_OUT, ev::FOCUS_IN]);
    assert_eq!((evs[1].window, evs[2].window), (id, id2));

    d.destroy_window(7, id2).unwrap();
    assert_eq!(focused(&d), [id]);
    assert_eq!(kinds(&events(&d, 7)), [ev::FOCUS_IN]);

    // Close asks the app; asking again kills it.
    let killer = Arc::new(Killer::default());
    d.set_process_control(killer.clone());
    d.close(id);
    assert_eq!(events(&d, 7), [GuestEvent { kind: ev::CLOSE, window: id, ..Default::default() }]);
    assert!(lock(&killer.0).is_empty());
    d.close(id);
    assert_eq!(*lock(&killer.0), [(7, 9)]);

    d.process_exited(7);
    assert!(d.windows().is_empty());
    assert_eq!(d.window_size(7, id), Err(Errno::Badf));
}

#[test]
fn mode_switch_keeps_windows_and_resizes() {
    let d = display();
    d.set_surface(800, 500, 160);
    let id = d.create_window(3, "App", 300, 200, WIN_RESIZABLE).unwrap();
    assert_eq!(events(&d, 3)[0], resize(id, 800, 476));

    d.set_mode(Mode::Desktop);
    assert_eq!(d.mode(), Mode::Desktop);
    assert_eq!(d.display_info().mode, Mode::Desktop);
    assert_eq!(events(&d, 3), [resize(id, 300, 200)]);
    assert_eq!(d.windows().len(), 1);

    d.set_mode(Mode::Phone);
    assert_eq!(events(&d, 3), [resize(id, 800, 476)]);
    d.set_surface(500, 800, 320);
    // 320 dpi: the status bar is 48 px.
    assert_eq!(events(&d, 3), [resize(id, 500, 752)]);
    d.set_surface(500, 800, 320);
    assert!(events(&d, 3).is_empty());
    assert_eq!(d.windows().len(), 1);
}

#[test]
fn phone_input_goes_to_the_focused_window() {
    let d = display();
    d.set_surface(360, 640, 160);
    let id = d.create_window(1, "A", 0, 0, WIN_RESIZABLE).unwrap();
    events(&d, 1);

    d.input(InputEvent::TouchDown { pointer: 0, x: 10.0, y: 50.0 });
    d.input(InputEvent::TouchMove { pointer: 0, x: 20.5, y: 60.0 });
    d.input(InputEvent::TouchUp { pointer: 0, x: 20.0, y: 60.0 });
    let p = |kind, x, y| GuestEvent { kind, window: id, x, y, key: 1, pointer: 1, ..Default::default() };
    assert_eq!(events(&d, 1), [
        p(ev::POINTER_DOWN, 10, 26),
        p(ev::POINTER_MOVE, 20, 36),
        p(ev::POINTER_UP, 20, 36),
    ]);

    // The status bar is the compositor's.
    tap(&d, 10.0, 5.0);
    assert!(events(&d, 1).is_empty());

    d.input(InputEvent::Key { key: 30, down: true, mods: ev::MOD_SHIFT });
    d.input(InputEvent::Key { key: 30, down: false, mods: 0 });
    d.input(InputEvent::Text("h\u{e9}".into()));
    d.input(InputEvent::Scroll { dx: 0.0, dy: 40.0, x: 100.0, y: 100.0 });
    let evs = events(&d, 1);
    assert_eq!(kinds(&evs), [ev::KEY_DOWN, ev::KEY_UP, ev::TEXT, ev::TEXT, ev::SCROLL]);
    assert_eq!((evs[0].key, evs[0].mods, evs[0].window), (30, ev::MOD_SHIFT, id));
    assert_eq!(evs[3].codepoint, 0xE9);
    assert_eq!((evs[4].x, evs[4].y), (0, 40));
}

#[test]
fn desktop_focus_decorations_and_taskbar() {
    let d = display();
    d.set_surface(800, 500, 160);
    d.set_mode(Mode::Desktop);
    let a = d.create_window(1, "A", 300, 200, WIN_RESIZABLE).unwrap();
    let b = d.create_window(2, "B", 300, 200, WIN_RESIZABLE).unwrap();
    events(&d, 1);
    events(&d, 2);
    let ca = client(&d, a);
    assert_eq!(ca, Rect::new(24, 36, 300, 200));
    assert_eq!(client(&d, b), Rect::new(48, 60, 300, 200));

    // A click on the part of A not under B focuses and raises A.
    click(&d, ca.x + 5, ca.y + 5);
    assert_eq!(focused(&d), [a]);
    assert_eq!(lock(&d.state).wins.last().unwrap().id, a);
    let evs = events(&d, 1);
    assert_eq!(kinds(&evs), [ev::FOCUS_IN, ev::POINTER_DOWN, ev::POINTER_UP]);
    assert_eq!((evs[1].x, evs[1].y, evs[1].pointer), (5, 5, 0));
    assert_eq!(kinds(&events(&d, 2)), [ev::FOCUS_OUT]);

    // Dragging the title bar moves without resizing.
    drag(&d, (ca.x + 50, ca.y - 10), (ca.x + 150, ca.y + 30));
    assert_eq!(client(&d, a), Rect::new(ca.x + 100, ca.y + 40, 300, 200));
    assert!(events(&d, 1).is_empty());

    // Dragging the corner resizes.
    let ca = client(&d, a);
    drag(&d, (ca.x + ca.w - 4, ca.y + ca.h - 4), (ca.x + ca.w + 46, ca.y + ca.h + 26));
    assert_eq!(events(&d, 1), [resize(a, 350, 230)]);

    // Maximize, then close (LNX_EV_CLOSE).
    let ca = client(&d, a);
    click(&d, ca.x + ca.w - 42, ca.y - 14);
    assert_eq!(client(&d, a), Rect::new(0, 28, 800, 432));
    assert_eq!(events(&d, 1), [resize(a, 800, 432)]);
    click(&d, 786, 14);
    assert_eq!(kinds(&events(&d, 1)), [ev::CLOSE]);

    // Taskbar: the apps button opens the launcher, the "+" asks for a
    // terminal, a window button focuses.
    while d.wait_shell_event(Duration::ZERO).is_some() {}
    click(&d, 20, 480);
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::OpenLauncher));
    click(&d, 60, 480);
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::NewTerminal));
    click(&d, 300, 480);
    assert_eq!(focused(&d), [b]);
}

#[test]
fn phone_tabs_switch_windows_and_the_plus_asks_for_a_terminal() {
    let d = display();
    d.set_surface(480, 320, 160);
    let (a, _sink_a) = d.create_terminal("Terminal");
    let (b, _sink_b) = d.create_terminal("Terminal 2");
    assert_eq!(focused(&d), [b]);
    // The status bar, 24 high: tabs 160 wide, then the "+", 48 wide.
    tap(&d, 100.0, 12.0);
    assert_eq!(focused(&d), [a]);
    while d.wait_shell_event(Duration::ZERO).is_some() {}
    tap(&d, 340.0, 12.0);
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::NewTerminal));
    tap(&d, 400.0, 12.0);
    assert_eq!(d.wait_shell_event(Duration::ZERO), None);
    assert_eq!(focused(&d), [a]);
}

#[test]
fn fixed_size_window_maps_pointer_to_frame_pixels() {
    let d = display();
    d.set_surface(360, 640, 160);
    let id = d.create_window(5, "Game", 64, 48, WIN_FIXED_SIZE).unwrap();
    d.present(5, id, &[255; 64 * 48 * 4], 64, 48, 256).unwrap();
    events(&d, 5);
    // Client 360x616 at y 24; the frame scales to 360x270 at y 24 + 173.
    for ((x, y), want) in [((180, 332), (32, 24)), ((0, 197), (0, 0)), ((359, 466), (63, 47))] {
        tap(&d, x as f32, y as f32);
        let evs = events(&d, 5);
        assert_eq!((evs[0].x, evs[0].y), want, "tap at {x},{y}");
    }
}

#[test]
fn stale_resizable_frame_is_drawn_at_top_left() {
    let d = display();
    d.set_surface(200, 200, 160);
    let id = d.create_window(1, "w", 0, 0, WIN_RESIZABLE).unwrap();
    d.present(1, id, &pattern(10, 10, |_, _| [255, 0, 0, 7]), 10, 10, 40).unwrap();
    let (_, px) = render(&d, 200, 200, true);
    let red = rgb(0xFF0000);
    assert_eq!((px[24 * 200], px[24 * 200 + 9], px[33 * 200]), (red, red, red));
    assert_eq!((px[24 * 200 + 10], px[34 * 200]), (DARK.surface, DARK.surface));
}

#[test]
fn poll_event_timeout_and_wake() {
    let d = display();
    let t0 = Instant::now();
    assert_eq!(d.poll_event(9, Some(Duration::from_millis(50))), None);
    assert!(t0.elapsed() >= Duration::from_millis(50));

    // A blocked poll returns when woken.
    let d2 = d.clone();
    let h = thread::spawn(move || d2.poll_event(9, None));
    thread::sleep(Duration::from_millis(30));
    d.wake(9);
    assert_eq!(h.join().unwrap(), None);

    // A wake that comes first is not lost.
    d.wake(9);
    assert_eq!(d.poll_event(9, None), None);
    d.wake(9);
    assert_eq!(d.poll_event(9, Some(Duration::MAX)), None);

    // An event wakes a waiting poll.
    let d2 = d.clone();
    let h = thread::spawn(move || d2.poll_event(9, Some(Duration::from_secs(5))));
    thread::sleep(Duration::from_millis(30));
    let id = d.create_window(9, "w", 0, 0, 0).unwrap();
    assert_eq!(h.join().unwrap().map(|e| (e.kind, e.window)), Some((ev::RESIZE, id)));
}

#[test]
fn render_only_when_dirty() {
    let d = display();
    d.set_surface(64, 64, 160);
    assert!(render(&d, 64, 64, false).0);
    assert!(!render(&d, 64, 64, false).0);
    assert!(!d.wait_dirty(Duration::from_millis(20)));
    assert!(render(&d, 64, 64, true).0);

    let d2 = d.clone();
    let h = thread::spawn(move || d2.wait_dirty(Duration::from_secs(5)));
    thread::sleep(Duration::from_millis(30));
    let (_, sink) = d.create_terminal("t");
    assert!(h.join().unwrap());
    assert!(render(&d, 64, 64, false).0);
    sink.output(b"x");
    assert!(d.wait_dirty(Duration::ZERO));
}

#[test]
fn terminal_io() {
    let d = display();
    d.set_surface(480, 320, 160);
    let (id, sink) = d.create_terminal("Terminal");
    // 480 x 296 px of 8 x 16 cells, with a margin of 4 px.
    assert_eq!(d.terminal_size(id), Some((59, 18)));
    let port = Arc::new(FakePort::default());
    d.attach_tty(id, port.clone());
    port.wait(|l| l.resizes == [(59, 18)]);

    d.input(InputEvent::Key { key: term::KEY_UP, down: true, mods: 0 });
    d.input(InputEvent::Key { key: term::KEY_UP, down: false, mods: 0 });
    d.input(InputEvent::Key { key: 46, down: true, mods: ev::MOD_CTRL });
    d.input(InputEvent::Key { key: 30, down: true, mods: 0 });
    d.input(InputEvent::Text("ls\n".into()));
    port.wait(|l| l.input == b"\x1b[A\x03ls\r");

    // Replies to terminal queries go back to the tty.
    sink.output(b"ab\x1b[6n");
    port.wait(|l| l.input.ends_with(b"\x1b[1;3R"));

    sink.output(b"\x1b]0;vi notes\x07");
    assert_eq!(d.windows()[0].title, "vi notes");

    d.set_surface(320, 320, 160);
    port.wait(|l| l.resizes.last() == Some(&(39, 18)));
    assert_eq!(d.terminal_size(id), Some((39, 18)));

    // Closing hangs up the tty and the window goes at once.
    d.close(id);
    port.wait(|l| l.closed);
    assert!(d.windows().is_empty());
    sink.output(b"late output is harmless");
    sink.hangup();

    // All processes exiting closes the window.
    let (_, sink2) = d.create_terminal("T2");
    assert_eq!(d.windows().len(), 1);
    sink2.hangup();
    assert!(d.windows().is_empty());

    // A tty attached to a window that is gone is hung up.
    let late = Arc::new(FakePort::default());
    d.attach_tty(id, late.clone());
    late.wait(|l| l.closed);
}

#[test]
fn tapping_a_terminal_asks_for_the_keyboard() {
    let d = display();
    d.set_surface(480, 320, 160);
    let (id, _sink) = d.create_terminal("Terminal");
    while d.wait_shell_event(Duration::ZERO).is_some() {}
    let r = client(&d, id);
    let (x, y) = ((r.x + 10) as f32, (r.y + 10) as f32);
    d.input(InputEvent::MouseButton { button: 1, down: true, x, y });
    d.input(InputEvent::MouseButton { button: 1, down: false, x, y });
    assert_eq!(d.wait_shell_event(Duration::ZERO), None, "a mouse click needs no soft keyboard");
    tap(&d, x, y);
    assert_eq!(d.wait_shell_event(Duration::ZERO), Some(ShellEvent::ShowKeyboard));

    // Not when scrolling, nor when the tap ends a selection.
    d.input(InputEvent::TouchDown { pointer: 0, x, y });
    d.input(InputEvent::TouchMove { pointer: 0, x, y: y + 20.0 });
    d.input(InputEvent::TouchUp { pointer: 0, x, y });
    assert!(d.select(x, y));
    tap(&d, x, y);
    assert_eq!(d.wait_shell_event(Duration::ZERO), None);
}

#[test]
fn selecting_in_a_terminal() {
    let d = display();
    d.set_surface(480, 320, 160);
    let (id, sink) = d.create_terminal("Terminal");
    for i in 0..30 {
        sink.output(format!("line {i}\r\n").as_bytes());
    }
    sink.output(b"see https://example.org/a?b=1 now  \r\nlast one");
    let r = client(&d, id);
    // The 18 rows end with those two.
    let at = |col: i32, row: i32| ((r.x + col * 8 + 4) as f32, (r.y + row * 16 + 8) as f32);

    // A long press takes the word, a link in one piece.
    let (x, y) = at(10, 16);
    d.input(InputEvent::TouchDown { pointer: 0, x, y });
    assert!(d.select(x, y));
    assert_eq!(d.selection(), "https://example.org/a?b=1");
    // Moving on takes more words, without the spaces at the end of a line.
    let (x, y) = at(1, 17);
    d.input(InputEvent::TouchMove { pointer: 0, x, y });
    assert_eq!(d.selection(), "https://example.org/a?b=1 now\nlast");
    // Above the window it goes on into the history.
    let (x, y) = at(0, 0);
    d.input(InputEvent::TouchMove { pointer: 0, x, y: y - 100.0 });
    d.input(InputEvent::TouchMove { pointer: 0, x, y: y - 100.0 });
    assert!(d.selection().starts_with("line 12\nline 13\n"), "{}", d.selection());
    d.input(InputEvent::TouchUp { pointer: 0, x, y });

    d.select_all();
    let all = d.selection();
    assert!(all.starts_with("line 0\nline 1\n") && all.ends_with(" now\nlast one"), "{all}");
    d.clear_selection();
    assert_eq!(d.selection(), "");

    // App windows have no text to select.
    let app = d.create_window(1, "App", 0, 0, 0).unwrap();
    let r = client(&d, app);
    assert!(!d.select((r.x + 5) as f32, (r.y + 5) as f32));
    assert!(!d.terminal_focused());
}

#[test]
fn pasting_into_a_terminal() {
    let d = display();
    let (id, sink) = d.create_terminal("Terminal");
    let port = Arc::new(FakePort::default());
    d.attach_tty(id, port.clone());
    d.paste("a\tb\r\nc\x1b[201~\x03\nd");
    port.wait(|l| l.input == b"a\tb\rc[201~\rd");
    // For programs that ask to be told what is pasted, such as bash.
    sink.output(b"\x1b[?2004h");
    d.paste("ls\n");
    port.wait(|l| l.input.ends_with(b"d\x1b[200~ls\r\x1b[201~"));
}

#[test]
fn text_size_and_pinching() {
    let d = display();
    d.set_surface(480, 320, 160);
    let (id, sink) = d.create_terminal("Terminal");
    sink.output(&b"line\r\n".repeat(40));
    while d.wait_shell_event(Duration::ZERO).is_some() {}
    assert_eq!(d.zoom_text(1), 1);
    assert_eq!(d.terminal_size(id), Some((29, 8)));
    // Already the smallest; and a limit to the biggest.
    assert_eq!(d.zoom_text(-1), 0);
    assert_eq!(d.terminal_size(id), Some((59, 18)));
    assert_eq!(d.zoom_text(i32::MAX), 7);
    assert_eq!(d.zoom_text(0), 0);

    // Bigger text takes more rows, but stays in view while there is room.
    sink.output(b"\x1b[H\x1b[2J\x1b[3J");
    sink.output(format!("top\r\n{}\r\n{}\r\n$ ", "a".repeat(50), "b".repeat(50)).as_bytes());
    d.zoom_text(1);
    assert!(d.select(9.0, (client(&d, id).y + 9) as f32));
    assert_eq!(d.selection(), "top");
    d.clear_selection();
    d.zoom_text(0);
    sink.output(&b"line\r\n".repeat(40));

    // Two fingers neither scroll nor open the keyboard.
    let r = client(&d, id);
    let (x, y) = ((r.x + 100) as f32, (r.y + 100) as f32);
    let before = render(&d, 480, 320, true).1;
    d.input(InputEvent::TouchDown { pointer: 0, x, y });
    d.input(InputEvent::TouchDown { pointer: 1, x, y: y + 50.0 });
    d.input(InputEvent::TouchMove { pointer: 0, x, y: y + 90.0 });
    d.input(InputEvent::TouchMove { pointer: 1, x, y: y + 150.0 });
    d.input(InputEvent::TouchUp { pointer: 1, x, y });
    d.input(InputEvent::TouchUp { pointer: 0, x, y });
    assert!(render(&d, 480, 320, true).1 == before, "the terminal scrolled");
    assert_eq!(d.wait_shell_event(Duration::ZERO), None);
}

#[test]
fn key_encoding_table() {
    use term::*;
    let (s, c, a) = (ev::MOD_SHIFT, ev::MOD_CTRL, ev::MOD_ALT);
    let cases: &[(u32, u32, bool, Option<&str>)] = &[
        (KEY_UP, 0, false, Some("\x1b[A")),
        (KEY_DOWN, 0, false, Some("\x1b[B")),
        (KEY_RIGHT, 0, false, Some("\x1b[C")),
        (KEY_LEFT, 0, false, Some("\x1b[D")),
        (KEY_UP, 0, true, Some("\x1bOA")),
        (KEY_LEFT, c, false, Some("\x1b[1;5D")),
        (KEY_RIGHT, s, true, Some("\x1b[1;2C")),
        (KEY_HOME, 0, false, Some("\x1b[H")),
        (KEY_END, 0, false, Some("\x1b[F")),
        (KEY_HOME, 0, true, Some("\x1bOH")),
        (KEY_PAGEUP, 0, false, Some("\x1b[5~")),
        (KEY_PAGEDOWN, 0, false, Some("\x1b[6~")),
        (KEY_PAGEUP, s, false, Some("\x1b[5;2~")),
        (KEY_INSERT, 0, false, Some("\x1b[2~")),
        (KEY_DELETE, 0, false, Some("\x1b[3~")),
        (KEY_F1, 0, false, Some("\x1bOP")),
        (KEY_F1 + 3, 0, false, Some("\x1bOS")),
        (KEY_F1 + 4, 0, false, Some("\x1b[15~")),
        (KEY_F10, 0, false, Some("\x1b[21~")),
        (KEY_F11, 0, false, Some("\x1b[23~")),
        (KEY_F12, c, false, Some("\x1b[24;5~")),
        (KEY_ENTER, 0, false, Some("\r")),
        (KEY_KPENTER, 0, false, Some("\r")),
        (KEY_BACKSPACE, 0, false, Some("\x7f")),
        (KEY_BACKSPACE, a, false, Some("\x1b\x7f")),
        (KEY_TAB, 0, false, Some("\t")),
        (KEY_TAB, s, false, Some("\x1b[Z")),
        (KEY_ESC, 0, false, Some("\x1b")),
        (30, c, false, Some("\x01")),       // Ctrl-A
        (46, c, false, Some("\x03")),       // Ctrl-C
        (44, c | s, false, Some("\x1a")),   // Ctrl-Shift-Z
        (26, c, false, Some("\x1b")),       // Ctrl-[
        (57, c, false, Some("\x00")),       // Ctrl-Space
        (45, a, false, Some("\x1bx")),      // Alt-x
        (45, a | s, false, Some("\x1bX")),
        (2, a, false, Some("\x1b1")),
        (30, 0, false, None),               // printable keys arrive as text
        (30, s, false, None),
        (57, 0, false, None),
        (42, s, false, None),               // modifiers alone
        (29, c, false, None),
        (u32::MAX, u32::MAX, false, None),
    ];
    for &(key, mods, app, want) in cases {
        let got = encode_key(key, mods, app);
        assert_eq!(got.as_deref(), want.map(str::as_bytes), "key {key} mods {mods} app {app}");
    }
}

#[test]
fn hostile_input_never_panics() {
    let d = display();
    let id = d.create_window(1, "x\u{7}\n", u32::MAX, u32::MAX, u32::MAX).unwrap();
    assert_eq!(d.windows()[0].title, "x");
    assert_eq!(d.present(1, id, &[0; 16], 2, 2, 8), Ok(()));
    assert_eq!(d.present(1, id, &[0; 15], 2, 2, 8), Err(Errno::Inval));
    assert_eq!(d.present(1, id, &[0; 16], 2, 2, 7), Err(Errno::Inval));
    assert_eq!(d.present(1, id, &[0; 16], 0, 2, 8), Err(Errno::Inval));
    assert_eq!(d.present(1, id, &[], 1, 0, 4), Err(Errno::Inval));
    assert_eq!(d.present(1, id, &[0; 64], 1, 2, u32::MAX), Err(Errno::Inval));
    assert_eq!(d.present(1, id, &[0; 64], 5000, 1, 20000), Err(Errno::Inval));
    assert_eq!(d.destroy_window(1, 999), Err(Errno::Badf));
    assert_eq!(d.create_window(0, "x", 1, 1, 0), Err(Errno::Inval));
    assert_eq!(d.create_window(-3, "x", 1, 1, 0), Err(Errno::Inval));
    for _ in 0..64 {
        d.create_window(2, "many", 1, 1, 0).unwrap();
    }
    assert!(d.create_window(2, "too many", 1, 1, 0).is_err());
    d.focus(999);
    d.close(999);
    assert_eq!(d.terminal_size(999), None);
    assert_eq!(d.terminal_size(id), None);
    d.process_exited(12345);
    d.process_exited(-1);
    d.wake(-1);

    let (tid, _sink) = d.create_terminal("t");
    d.set_surface(0, 0, 0);
    d.set_surface(u32::MAX, 1, u32::MAX);
    d.set_surface(3, 3, 1);
    assert_eq!(d.terminal_size(tid), Some((2, 1)));
    let mut px = vec![0u32; 10];
    for (w, h, stride) in [(0, 0, 0), (10, 10, 10), (4, 2, 3), (u32::MAX, u32::MAX, u32::MAX), (5, 9, 5)] {
        let mut fb = FrameBuffer { pixels: &mut px, width: w, height: h, stride };
        d.render(&mut fb, true);
    }
    for mode in [Mode::Desktop, Mode::Phone, Mode::Desktop] {
        d.set_mode(mode);
        d.set_surface(300, 200, 480);
        for (x, y) in [(f32::NAN, f32::NAN), (f32::INFINITY, f32::NEG_INFINITY), (1e30, -1e30), (5.0, 3.0)] {
            d.input(InputEvent::TouchDown { pointer: u32::MAX, x, y });
            d.input(InputEvent::TouchMove { pointer: u32::MAX, x, y });
            d.input(InputEvent::TouchUp { pointer: u32::MAX, x, y });
            d.input(InputEvent::MouseButton { button: u32::MAX, down: true, x, y });
            d.input(InputEvent::MouseMove { x, y });
            d.input(InputEvent::MouseButton { button: 77, down: false, x, y });
            d.input(InputEvent::Scroll { dx: x, dy: y, x: 150.0, y: 100.0 });
        }
        d.input(InputEvent::Key { key: u32::MAX, down: true, mods: u32::MAX });
        d.input(InputEvent::Text(String::new()));
        assert!(render(&d, 300, 200, true).0);
    }
}

#[test]
fn frame_memory_is_bounded_per_owner() {
    // Without a budget, one guest buffer presented to 64 windows would hold
    // 64 x 64 MiB of host memory.
    let d = display();
    let a = d.create_window(1, "a", 0, 0, WIN_FIXED_SIZE).unwrap();
    let b = d.create_window(1, "b", 0, 0, WIN_FIXED_SIZE).unwrap();
    let big = vec![0u8; 4096 * 4096 * 4];
    assert_eq!(d.present(1, a, &big, 4096, 4096, 4096 * 4), Ok(()));
    assert_eq!(d.present(1, b, &[0; 4], 1, 1, 4), Err(Errno::Inval));
    // Replacing a window's own frame is fine; other owners are unaffected.
    assert_eq!(d.present(1, a, &big, 4096, 4096, 4096 * 4), Ok(()));
    let c = d.create_window(2, "c", 0, 0, WIN_FIXED_SIZE).unwrap();
    assert_eq!(d.present(2, c, &[0; 4], 1, 1, 4), Ok(()));
    d.destroy_window(1, a).unwrap();
    assert_eq!(d.present(1, b, &[0; 4], 1, 1, 4), Ok(()));
}

#[test]
fn golden_phone_window() {
    let d = display();
    d.set_surface(360, 640, 160);
    let id = d.create_window(1, "Paint", 300, 300, WIN_RESIZABLE).unwrap();
    let (w, h) = d.window_size(1, id).unwrap();
    d.present(1, id, &gradient(w, h), w, h, w * 4).unwrap();
    golden("phone_window", &d);
}

#[test]
fn golden_desktop_two_windows() {
    let d = display();
    d.set_surface(800, 500, 160);
    d.set_mode(Mode::Desktop);
    let a = d.create_window(1, "Notes", 360, 220, WIN_RESIZABLE).unwrap();
    let b = d.create_window(2, "Gradient viewer", 300, 200, WIN_RESIZABLE).unwrap();
    d.update(|st| {
        st.wins[0].float = Rect::new(40, 60, 360, 220);
        st.wins[1].float = Rect::new(330, 150, 300, 200);
        st.relayout();
    });
    let checker = |x: u32, y: u32| {
        if (x / 20 + y / 20) % 2 == 0 { [232, 234, 240, 255] } else { [200, 205, 215, 255] }
    };
    d.present(1, a, &pattern(360, 220, checker), 360, 220, 360 * 4).unwrap();
    d.present(2, b, &gradient(300, 200), 300, 200, 300 * 4).unwrap();
    golden("desktop_two_windows", &d);
}

#[test]
fn golden_terminal() {
    let d = display();
    d.set_surface(480, 240, 160);
    let (_, sink) = d.create_terminal("Terminal");
    sink.output(b"\x1b[31mred \x1b[32mgreen \x1b[33myellow \x1b[34mblue \x1b[35mmagenta \x1b[36mcyan\x1b[0m\r\n");
    sink.output(b"\x1b[1;31mbold red\x1b[0m \x1b[7minverse\x1b[0m \x1b[4munderline\x1b[0m \x1b[2mdim\x1b[0m\r\n");
    sink.output(b"\x1b[38;5;208m256-colour orange\x1b[0m \x1b[48;5;24m on blue \x1b[0m\r\n");
    sink.output(b"\x1b[38;2;255;105;180mtruecolor pink\x1b[0m \x1b[48;2;40;90;40m green bg \x1b[0m\r\n");
    sink.output("\u{250c}\u{2500}\u{2500}\u{2510} box \u{2588}\u{2592} caf\u{e9}\r\n\u{2514}\u{2500}\u{2500}\u{2518}\r\n".as_bytes());
    sink.output(b"$ ls");
    golden("terminal", &d);
    d.set_light(true);
    golden("terminal_light", &d);
}

#[test]
fn golden_letterbox() {
    let d = display();
    d.set_surface(360, 640, 160);
    let id = d.create_window(1, "Game", 64, 48, WIN_FIXED_SIZE).unwrap();
    let px = pattern(64, 48, |x, y| {
        if x == 0 || y == 0 || x == 63 || y == 47 {
            [255, 255, 255, 255]
        } else if x == y {
            [224, 108, 117, 255]
        } else {
            [30, 60 + 3 * y as u8, 90, 255]
        }
    });
    d.present(1, id, &px, 64, 48, 256).unwrap();
    golden("letterbox", &d);
}
