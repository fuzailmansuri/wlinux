//! Paint: draw with touch or mouse; palette, brush sizes, clear, and save as
//! PNG into /home/user/Pictures. Multi-touch strokes are tracked per pointer.

use lnx::draw::{Canvas, Color, hex, rgb};
use lnx::gfx::{self, Event, MOD_CTRL, Window, key};

const PALETTE: [Color; 10] = [
    rgb(20, 20, 24),
    rgb(255, 255, 255),
    hex(0xE06C75),
    hex(0xF29E4C),
    hex(0xF4D35E),
    hex(0x7BC67E),
    hex(0x4FB3A9),
    hex(0x4A7FD4),
    hex(0x9B6BD3),
    hex(0x8D6346),
];
const SIZES: [i32; 3] = [2, 6, 14];
const PAPER: Color = rgb(255, 255, 255);
const BAR: Color = hex(0x20232B);
const BAR2: Color = hex(0x2A2E38);
const TEXT: Color = hex(0xE8EAF0);
const ACCENT: Color = hex(0x4FB3A9);
const SAVE_DIR: &str = "/home/user/Pictures";

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Colour(usize),
    Size(usize),
    Clear,
    Save,
}

struct App {
    frame: Canvas,
    /// The drawing; grows with the window, never shrinks (keeps strokes).
    pic: Canvas,
    ui: i32,
    colour: usize,
    size: usize,
    /// Toolbar buttons and their rectangles, and the toolbar height.
    buttons: Vec<(Button, i32, i32, i32)>,
    bar_h: i32,
    /// Last position per active pointer id.
    strokes: Vec<(u32, i32, i32)>,
    status: String,
    mouse_down: bool,
}

impl App {
    fn new(ui: i32) -> App {
        let mut app = App {
            frame: Canvas::new(1, 1),
            pic: Canvas::new(1, 1),
            ui,
            colour: 0,
            size: 1,
            buttons: Vec::new(),
            bar_h: 0,
            strokes: Vec::new(),
            status: "Draw below. Ctrl+S saves to Pictures.".into(),
            mouse_down: false,
        };
        app.pic.clear(PAPER);
        app
    }

    /// Handle one event (not Close). Returns whether the frame changed, so
    /// the caller presents (a full-screen copy) only when needed.
    fn on_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Resize { width, height } => self.resize(width, height),
            Event::KeyDown { key: k, mods } if k == key::S && mods & MOD_CTRL != 0 => {
                self.save();
                self.redraw();
            }
            Event::KeyDown { key: k, .. } if (key::N1..=key::N0).contains(&k) => {
                self.press(Button::Colour((k - key::N1) as usize));
            }
            // A mouse moving without a button held does not draw.
            Event::PointerMove { pointer: 0, .. } if !self.mouse_down => return false,
            Event::PointerDown { pointer: 0, .. } => {
                self.mouse_down = true;
                return self.pointer(ev);
            }
            Event::PointerUp { pointer: 0, .. } => {
                self.mouse_down = false;
                return self.pointer(ev);
            }
            Event::PointerDown { .. } | Event::PointerMove { .. } | Event::PointerUp { .. } => return self.pointer(ev),
            _ => return false,
        }
        true
    }

    fn layout(&mut self) {
        let b = 22 * self.ui; // button size
        let gap = 4 * self.ui;
        let w = self.frame.width() as i32;
        let mut items: Vec<Button> = (0..PALETTE.len()).map(Button::Colour).collect();
        items.extend((0..SIZES.len()).map(Button::Size));
        items.extend([Button::Clear, Button::Save]);
        self.buttons.clear();
        let (mut x, mut y) = (gap, gap);
        for it in items {
            let bw = match it {
                Button::Clear | Button::Save => b * 2,
                _ => b,
            };
            if x + bw > w - gap && x > gap {
                x = gap;
                y += b + gap;
            }
            self.buttons.push((it, x, y, bw));
            x += bw + gap;
        }
        // Room for one status line under the buttons.
        self.bar_h = y + b + gap + 10 * self.ui;
    }

    fn resize(&mut self, w: u32, h: u32) {
        self.frame = Canvas::new(w.max(1), h.max(1));
        self.layout();
        let draw_h = (h as i32 - self.bar_h).max(1) as u32;
        let (pw, ph) = (self.pic.width().max(w), self.pic.height().max(draw_h));
        self.pic.resize(pw, ph, PAPER);
        self.redraw();
    }

    fn redraw(&mut self) {
        self.frame.clear(PAPER);
        self.frame.blit(&self.pic, 0, self.bar_h);
        self.draw_bar();
    }

    fn draw_bar(&mut self) {
        let u = self.ui;
        let f = &mut self.frame;
        f.fill_rect(0, 0, f.width() as i32, self.bar_h, BAR);
        for &(btn, x, y, w) in &self.buttons {
            let b = 22 * u;
            let selected = matches!(btn, Button::Colour(i) if i == self.colour)
                || matches!(btn, Button::Size(i) if i == self.size);
            f.fill_round_rect(x, y, w, b, 4 * u, if selected { ACCENT } else { BAR2 });
            match btn {
                Button::Colour(i) => f.fill_round_rect(x + 3 * u, y + 3 * u, w - 6 * u, b - 6 * u, 3 * u, PALETTE[i]),
                Button::Size(i) => {
                    let r = (SIZES[i] * u / 2).clamp(1, b / 2 - 2 * u);
                    f.fill_circle(x + w / 2, y + b / 2, r, TEXT);
                }
                Button::Clear | Button::Save => {
                    let label = if btn == Button::Clear { "Clear" } else { "Save" };
                    let tw = Canvas::text_width(label, u);
                    f.text(x + (w - tw) / 2, y + (b - 8 * u) / 2, label, TEXT, u);
                }
            }
        }
        let status = self.status.clone();
        f.text(4 * u, self.bar_h - 10 * u, &status, hex(0x9AA0AE), u);
    }

    fn button_at(&self, x: i32, y: i32) -> Option<Button> {
        let b = 22 * self.ui;
        self.buttons.iter().find(|&&(_, bx, by, bw)| x >= bx && x < bx + bw && y >= by && y < by + b).map(|b| b.0)
    }

    fn press(&mut self, btn: Button) {
        match btn {
            Button::Colour(i) => self.colour = i,
            Button::Size(i) => self.size = i,
            Button::Clear => {
                self.pic.clear(PAPER);
                self.status = "Cleared".into();
            }
            Button::Save => self.save(),
        }
        self.redraw();
    }

    /// A stroke segment in window coordinates.
    fn paint(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let (c, r) = (PALETTE[self.colour], SIZES[self.size] * self.ui / 2 + 1);
        let top = self.bar_h;
        self.pic.brush_line(x0, y0 - top, x1, y1 - top, r, c);
        self.frame.brush_line(x0, y0, x1, y1, r, c);
        // Strokes must not paint over the toolbar.
        if y0.min(y1) - r < top {
            self.draw_bar();
        }
    }

    fn save(&mut self) {
        self.status = match save_png(&self.pic) {
            Ok(path) => format!("Saved {path}"),
            Err(e) => format!("Save failed: {e}"),
        };
    }

    /// Returns whether the frame changed.
    fn pointer(&mut self, ev: Event) -> bool {
        match ev {
            Event::PointerDown { x, y, pointer, .. } => {
                if y < self.bar_h {
                    let Some(b) = self.button_at(x, y) else { return false };
                    self.press(b);
                    return true;
                }
                self.strokes.retain(|s| s.0 != pointer);
                self.strokes.push((pointer, x, y));
                self.paint(x, y, x, y);
                true
            }
            Event::PointerMove { x, y, pointer, .. } => {
                let Some(i) = self.strokes.iter().position(|s| s.0 == pointer) else { return false };
                let (_, px, py) = self.strokes[i];
                self.strokes[i] = (pointer, x, y);
                self.paint(px, py, x, y);
                true
            }
            Event::PointerUp { pointer, .. } => {
                self.strokes.retain(|s| s.0 != pointer);
                false
            }
            _ => false,
        }
    }
}

/// Encode as PNG to the first free /home/user/Pictures/paint-NNN.png.
fn save_png(pic: &Canvas) -> Result<String, String> {
    std::fs::create_dir_all(SAVE_DIR).map_err(|e| e.to_string())?;
    let path = (1..10000)
        .map(|n| format!("{SAVE_DIR}/paint-{n:03}.png"))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .ok_or("too many pictures")?;
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), pic.width(), pic.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(pic.as_bytes()).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(path.trim_start_matches("/home/user/").to_string())
}

fn main() {
    let win = match Window::new("Paint", 900, 640, gfx::RESIZABLE) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("paint: cannot open a window: {e}");
            std::process::exit(1);
        }
    };
    let mut app = App::new(gfx::display_info().map_or(1, |d| d.scale()));
    loop {
        // Block for the first event, then take whatever else is queued and
        // present once, if anything changed.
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
            let _ = win.present(&app.frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_changes_need_a_present() {
        let mut app = App::new(1);
        assert!(app.on_event(Event::Resize { width: 300, height: 400 }));
        let below_bar = app.bar_h + 20;
        // Hovering, focus and unused keys change nothing on screen.
        let hover = Event::PointerMove { x: 50, y: below_bar, button: 0, pointer: 0 };
        assert!(!app.on_event(hover));
        assert!(!app.on_event(Event::FocusIn));
        assert!(!app.on_event(Event::KeyUp { key: key::A, mods: 0 }));
        assert!(!app.on_event(Event::KeyDown { key: key::A, mods: 0 }));
        // Drawing and palette keys do.
        assert!(app.on_event(Event::KeyDown { key: key::N1 + 2, mods: 0 }));
        assert!(app.on_event(Event::PointerDown { x: 50, y: below_bar, button: 1, pointer: 0 }));
        assert!(app.on_event(Event::PointerMove { x: 60, y: below_bar + 5, button: 1, pointer: 0 }));
        assert!(!app.on_event(Event::PointerUp { x: 60, y: below_bar + 5, button: 1, pointer: 0 }));
        assert!(!app.on_event(hover));
        // A touch on the toolbar between buttons does nothing either.
        assert!(!app.on_event(Event::PointerDown { x: 299, y: app.bar_h - 1, button: 1, pointer: 1 }));
    }
}
