//! imgview: view PNG and JPEG images. `imgview FILE` opens a file; without an
//! argument it lists the images under /home/user. Zoom with the wheel, +/-,
//! or a two-finger pinch; drag to pan; double-tap or 0 to fit.

use lnx::draw::{Canvas, Color, hex};
use lnx::gfx::{self, Event, Window, key};
use std::time::{Duration, Instant};

const BG: Color = hex(0x15171C);
const BAR: Color = hex(0x20232B);
const BAR2: Color = hex(0x2A2E38);
const TEXT: Color = hex(0xE8EAF0);
const MUTED: Color = hex(0x9AA0AE);
const ROOT: &str = "/home/user";
const MAX_PIXELS: u64 = 40_000_000;
const MAX_FILE: u64 = 64 << 20;

/// Decode a PNG or JPEG file into a canvas (alpha composited over BG).
fn load(path: &str) -> Result<Canvas, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_FILE {
        return Err("file too large".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.starts_with(b"\x89PNG") {
        load_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        load_jpeg(bytes)
    } else {
        Err("not a PNG or JPEG image".into())
    }
}

fn check_size(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
        return Err(format!("unsupported size {w}x{h}"));
    }
    Ok(())
}

/// RGBA from `channels`-per-pixel 8-bit data (1 gray, 2 gray+alpha, 3 RGB, 4 RGBA).
fn to_canvas(w: u32, h: u32, data: &[u8], channels: usize, stride: usize) -> Canvas {
    let mut c = Canvas::new(w, h);
    let (bg_r, bg_g, bg_b) = (0x15u32, 0x17u32, 0x1Cu32);
    let px = c.pixels_mut();
    for y in 0..h as usize {
        let Some(row) = data.get(y * stride..) else { break };
        for x in 0..w as usize {
            let Some(p) = row.get(x * channels..x * channels + channels) else { break };
            let (r, g, b, a) = match channels {
                1 => (p[0], p[0], p[0], 255),
                2 => (p[0], p[0], p[0], p[1]),
                3 => (p[0], p[1], p[2], 255),
                _ => (p[0], p[1], p[2], p[3]),
            };
            let a = a as u32;
            let mix = |v: u8, bg: u32| (v as u32 * a + bg * (255 - a)) / 255;
            px[y * w as usize + x] = 0xFF00_0000 | mix(b, bg_b) << 16 | mix(g, bg_g) << 8 | mix(r, bg_r);
        }
    }
    c
}

fn load_png(bytes: Vec<u8>) -> Result<Canvas, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let (w, h) = (reader.info().width, reader.info().height);
    check_size(w, h)?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let out = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let channels = match out.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("unsupported palette PNG".into()),
    };
    Ok(to_canvas(out.width, out.height, &buf, channels, out.line_size))
}

fn load_jpeg(bytes: Vec<u8>) -> Result<Canvas, String> {
    let mut dec = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    dec.read_info().map_err(|e| e.to_string())?;
    let info = dec.info().ok_or("no image info")?;
    let (w, h) = (info.width as u32, info.height as u32);
    check_size(w, h)?;
    let data = dec.decode().map_err(|e| e.to_string())?;
    let w_us = w as usize;
    Ok(match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => to_canvas(w, h, &data, 1, w_us),
        // 16-bit samples are big-endian: keep the high byte.
        jpeg_decoder::PixelFormat::L16 => {
            let hi: Vec<u8> = data.chunks_exact(2).map(|s| s[0]).collect();
            to_canvas(w, h, &hi, 1, w_us)
        }
        jpeg_decoder::PixelFormat::RGB24 => to_canvas(w, h, &data, 3, w_us * 3),
        jpeg_decoder::PixelFormat::CMYK32 => {
            let rgb: Vec<u8> = data
                .chunks_exact(4)
                .flat_map(|p| {
                    let k = 255 - p[3] as u32;
                    [p[0], p[1], p[2]].map(|c| ((255 - c as u32) * k / 255) as u8)
                })
                .collect();
            to_canvas(w, h, &rgb, 3, w_us * 3)
        }
    })
}

fn is_image(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".png") || n.ends_with(".jpg") || n.ends_with(".jpeg")
}

/// Image files under `dir`, a few levels deep, skipping hidden entries.
fn scan(dir: &str, depth: u32, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<(String, bool)> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir())))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    names.sort();
    for (n, is_dir) in names {
        let p = format!("{dir}/{n}");
        if is_dir && depth > 0 {
            scan(&p, depth - 1, out);
        } else if !is_dir && is_image(&n) && out.len() < 2000 {
            out.push(p);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Back,
    Prev,
    Next,
    Fit,
}

struct App {
    frame: Canvas,
    ui: i32,
    files: Vec<String>,
    list_scroll: i32,
    /// The open image: index into `files`, and the decoded pixels or an error.
    open: Option<(usize, Result<Canvas, String>)>,
    zoom: f32,
    ox: f32,
    oy: f32,
    /// Active pointers: (id, x, y).
    pointers: Vec<(u32, f32, f32)>,
    moved: f32,
    last_tap: Option<Instant>,
    mouse: (f32, f32),
    mouse_down: bool,
}

impl App {
    fn new(ui: i32) -> App {
        App {
            frame: Canvas::new(1, 1),
            ui,
            files: Vec::new(),
            list_scroll: 0,
            open: None,
            zoom: 1.0,
            ox: 0.0,
            oy: 0.0,
            pointers: Vec::new(),
            moved: 0.0,
            last_tap: None,
            mouse: (0.0, 0.0),
            mouse_down: false,
        }
    }

    fn bar_h(&self) -> i32 {
        22 * self.ui
    }

    fn row_h(&self) -> i32 {
        18 * self.ui
    }

    fn buttons(&self) -> Vec<(Btn, &'static str, i32, i32)> {
        let u = self.ui;
        let mut x = 4 * u;
        [(Btn::Back, "Back"), (Btn::Prev, "<"), (Btn::Next, ">"), (Btn::Fit, "Fit")]
            .into_iter()
            .map(|(b, label)| {
                let w = Canvas::text_width(label, u) + 12 * u;
                let r = (b, label, x, w);
                x += w + 4 * u;
                r
            })
            .collect()
    }

    fn open(&mut self, i: usize) {
        if let Some(path) = self.files.get(i) {
            self.open = Some((i, load(path)));
            self.fit();
        }
    }

    fn fit(&mut self) {
        let Some((_, Ok(img))) = &self.open else { return };
        let (w, h) = (self.frame.width() as f32, (self.frame.height() as i32 - self.bar_h()).max(1) as f32);
        let (iw, ih) = (img.width() as f32, img.height() as f32);
        self.zoom = (w / iw).min(h / ih).min(8.0);
        self.ox = (w - iw * self.zoom) / 2.0;
        self.oy = self.bar_h() as f32 + (h - ih * self.zoom) / 2.0;
    }

    fn zoom_at(&mut self, factor: f32, x: f32, y: f32) {
        let z = (self.zoom * factor).clamp(0.02, 32.0);
        let f = z / self.zoom;
        self.ox = x - (x - self.ox) * f;
        self.oy = y - (y - self.oy) * f;
        self.zoom = z;
    }

    fn step(&mut self, d: i32) {
        if let Some((i, _)) = self.open {
            let n = self.files.len() as i32;
            if n > 0 {
                self.open((i as i32 + d).rem_euclid(n) as usize);
            }
        }
    }

    fn press(&mut self, b: Btn) {
        match b {
            Btn::Back => {
                self.open = None;
                if self.files.len() <= 1 {
                    self.files.clear();
                    scan(ROOT, 4, &mut self.files);
                }
            }
            Btn::Prev => self.step(-1),
            Btn::Next => self.step(1),
            Btn::Fit => self.fit(),
        }
    }

    fn draw(&mut self) {
        let u = self.ui;
        let (w, bar) = (self.frame.width() as i32, self.bar_h());
        self.frame.clear(BG);
        let title = match &self.open {
            Some((i, img)) => {
                match img {
                    Ok(c) => self.frame.blit_scaled(c, self.ox, self.oy, self.zoom),
                    Err(e) => {
                        let msg = format!("Cannot open: {e}");
                        self.frame.text(8 * u, bar + 12 * u, &msg, hex(0xE06C75), u);
                    }
                }
                let name = self.files[*i].rsplit('/').next().unwrap_or("").to_string();
                match img {
                    Ok(c) => format!("{name}  {}x{}  {}%", c.width(), c.height(), (self.zoom * 100.0).round()),
                    Err(_) => name,
                }
            }
            None => {
                let rh = self.row_h();
                for (k, f) in self.files.iter().enumerate() {
                    let y = bar + k as i32 * rh - self.list_scroll;
                    if y + rh < bar || y > self.frame.height() as i32 {
                        continue;
                    }
                    if k % 2 == 1 {
                        self.frame.fill_rect(0, y, w, rh, hex(0x1A1D23));
                    }
                    let shown = f.strip_prefix("/home/user/").unwrap_or(f);
                    self.frame.text(8 * u, y + (rh - 8 * u) / 2, shown, TEXT, u);
                }
                if self.files.is_empty() {
                    self.frame.text(8 * u, bar + 12 * u, "No PNG or JPEG files in /home/user", MUTED, u);
                }
                "Images in /home/user".to_string()
            }
        };
        self.frame.fill_rect(0, 0, w, bar, BAR);
        let mut tx = 8 * u;
        if self.open.is_some() {
            for (_, label, x, bw) in self.buttons() {
                self.frame.fill_round_rect(x, 3 * u, bw, bar - 6 * u, 4 * u, BAR2);
                self.frame.text(x + 6 * u, (bar - 8 * u) / 2, label, TEXT, u);
                tx = x + bw + 8 * u;
            }
        }
        self.frame.text(tx, (bar - 8 * u) / 2, &title, MUTED, u);
    }

    /// The `pointer_*` methods return whether the view changed.
    fn pointer_down(&mut self, id: u32, x: f32, y: f32) -> bool {
        if y < self.bar_h() as f32 {
            if self.open.is_some() {
                let hit = self.buttons().into_iter().find(|b| x >= b.2 as f32 && x < (b.2 + b.3) as f32);
                if let Some((b, ..)) = hit {
                    self.press(b);
                    return true;
                }
            }
            return false;
        }
        self.pointers.retain(|p| p.0 != id);
        self.pointers.push((id, x, y));
        if self.pointers.len() == 1 {
            self.moved = 0.0;
        }
        false
    }

    fn pointer_move(&mut self, id: u32, x: f32, y: f32) -> bool {
        let Some(i) = self.pointers.iter().position(|p| p.0 == id) else { return false };
        let before = self.pointers.clone();
        self.pointers[i] = (id, x, y);
        let (_, px, py) = before[i];
        self.moved += (x - px).abs() + (y - py).abs();
        if self.open.is_none() {
            self.scroll_list((py - y) as i32);
            return true;
        }
        if self.pointers.len() >= 2 {
            // Pinch: zoom by the change in finger distance around their midpoint.
            let (a0, b0) = (before[0], before[1]);
            let (a1, b1) = (self.pointers[0], self.pointers[1]);
            let d0 = ((a0.1 - b0.1).powi(2) + (a0.2 - b0.2).powi(2)).sqrt();
            let d1 = ((a1.1 - b1.1).powi(2) + (a1.2 - b1.2).powi(2)).sqrt();
            let (mx0, my0) = ((a0.1 + b0.1) / 2.0, (a0.2 + b0.2) / 2.0);
            let (mx1, my1) = ((a1.1 + b1.1) / 2.0, (a1.2 + b1.2) / 2.0);
            if d0 > 1.0 && d1 > 1.0 {
                self.zoom_at(d1 / d0, mx1, my1);
            }
            self.ox += mx1 - mx0;
            self.oy += my1 - my0;
        } else {
            self.ox += x - px;
            self.oy += y - py;
        }
        true
    }

    fn pointer_up(&mut self, id: u32, x: f32, y: f32) -> bool {
        let was_single = self.pointers.len() == 1;
        let tracked = self.pointers.iter().any(|p| p.0 == id);
        self.pointers.retain(|p| p.0 != id);
        if !tracked || !was_single || self.moved > 10.0 * self.ui as f32 {
            return false;
        }
        // A tap.
        if self.open.is_none() {
            let k = (y as i32 - self.bar_h() + self.list_scroll) / self.row_h();
            if k >= 0 && (k as usize) < self.files.len() {
                self.open(k as usize);
                return true;
            }
            return false;
        }
        let now = Instant::now();
        if self.last_tap.is_some_and(|t| now - t < Duration::from_millis(350)) {
            if (self.zoom - 1.0).abs() < 0.01 { self.fit() } else { self.zoom_at(1.0 / self.zoom, x, y) }
            self.last_tap = None;
            true
        } else {
            self.last_tap = Some(now);
            false
        }
    }

    /// Handle one event (not Close). Returns whether the view changed, so
    /// the caller redraws and presents (a full-screen copy) only when needed.
    fn on_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Resize { width, height } => {
                self.frame = Canvas::new(width.max(1), height.max(1));
                self.fit();
                self.scroll_list(0);
            }
            Event::PointerDown { x, y, pointer, .. } => {
                self.mouse_down |= pointer == 0;
                self.mouse = (x as f32, y as f32);
                return self.pointer_down(pointer, x as f32, y as f32);
            }
            Event::PointerMove { x, y, pointer, .. } => {
                if pointer == 0 {
                    self.mouse = (x as f32, y as f32);
                }
                return (pointer != 0 || self.mouse_down) && self.pointer_move(pointer, x as f32, y as f32);
            }
            Event::PointerUp { x, y, pointer, .. } => {
                if pointer == 0 {
                    self.mouse_down = false;
                }
                return self.pointer_up(pointer, x as f32, y as f32);
            }
            Event::Scroll { dy, .. } => {
                if self.open.is_some() {
                    let (mx, my) = self.mouse;
                    self.zoom_at(if dy > 0 { 1.0 / 1.15 } else { 1.15 }, mx, my);
                } else {
                    self.scroll_list(dy);
                }
            }
            Event::KeyDown { key: k, .. } => {
                let (cx, cy) = (self.frame.width() as f32 / 2.0, self.frame.height() as f32 / 2.0);
                match k {
                    key::EQUAL | key::KP_PLUS => self.zoom_at(1.25, cx, cy),
                    key::MINUS | key::KP_MINUS => self.zoom_at(0.8, cx, cy),
                    key::N0 => self.fit(),
                    key::N1 => self.zoom_at(1.0 / self.zoom, cx, cy),
                    key::RIGHT | key::PAGE_DOWN | key::SPACE => self.step(1),
                    key::LEFT | key::PAGE_UP => self.step(-1),
                    key::ESC | key::BACKSPACE => self.press(Btn::Back),
                    key::DOWN if self.open.is_none() => self.scroll_list(self.row_h()),
                    key::UP if self.open.is_none() => self.scroll_list(-self.row_h()),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    fn scroll_list(&mut self, dy: i32) {
        let total = self.files.len() as i32 * self.row_h();
        let visible = self.frame.height() as i32 - self.bar_h();
        self.list_scroll = (self.list_scroll + dy).clamp(0, (total - visible).max(0));
    }
}

fn main() {
    let arg = std::env::args().nth(1);
    let win = match Window::new("Images", 900, 640, gfx::RESIZABLE) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("imgview: cannot open a window: {e}");
            std::process::exit(1);
        }
    };
    let mut app = App::new(gfx::display_info().map_or(1, |d| d.scale()));
    match arg {
        Some(a) => {
            let pwd = std::env::var("PWD").unwrap_or_else(|_| ROOT.into());
            app.files = vec![if a.starts_with('/') { a } else { format!("{}/{a}", pwd.trim_end_matches('/')) }];
            app.open(0);
        }
        None => scan(ROOT, 4, &mut app.files),
    }
    loop {
        let mut timeout = -1;
        let mut dirty = false;
        while let Some((_, ev)) = gfx::poll(timeout) {
            timeout = 0;
            if ev == Event::Close {
                return;
            }
            dirty |= app.on_event(ev);
        }
        if dirty {
            app.draw();
            let _ = win.present(&app.frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip_and_alpha() {
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 0]).unwrap();
        }
        let c = load_png(bytes).unwrap();
        assert_eq!((c.width(), c.height()), (2, 1));
        assert_eq!(c.get(0, 0), Some(lnx::draw::rgb(255, 0, 0)));
        // Fully transparent shows the background.
        assert_eq!(c.get(1, 0), Some(BG));
        assert!(load_png(b"\x89PNG broken".to_vec()).is_err());
        assert!(load_jpeg(vec![0xFF, 0xD8, 0, 0]).is_err());
        assert!(check_size(10_000, 10_000).is_err());
    }

    #[test]
    fn only_visible_changes_need_a_redraw() {
        let mut app = App::new(1);
        app.files = vec!["/nonexistent/a.png".into(), "/nonexistent/b.png".into()];
        assert!(app.on_event(Event::Resize { width: 300, height: 200 }));
        let hover = Event::PointerMove { x: 100, y: 100, button: 0, pointer: 0 };
        assert!(!app.on_event(hover));
        assert!(!app.on_event(Event::FocusOut));
        assert!(!app.on_event(Event::KeyDown { key: key::A, mods: 0 }));
        // Pressing does nothing visible yet; dragging scrolls, a tap opens.
        let y = app.bar_h() + 5;
        assert!(!app.on_event(Event::PointerDown { x: 20, y, button: 1, pointer: 1 }));
        assert!(app.on_event(Event::PointerUp { x: 20, y, button: 1, pointer: 1 }));
        assert!(app.open.is_some());
        assert!(app.on_event(Event::KeyDown { key: key::ESC, mods: 0 }));
        assert!(app.open.is_none());
    }
}
