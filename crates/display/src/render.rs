//! Drawing the scene: phone (focused window under a status bar) or desktop
//! (decorated floating windows above a taskbar).

use wlx_api::Mode;

use crate::draw::{
    ACCENT, BACKGROUND, BLACK, Canvas, DANGER, Metrics, MUTED, Rect, SURFACE, SURFACE2, TEXT, fit,
};
use crate::font;
use crate::wm::{Kind, State, Win};

impl State {
    pub fn draw(&self, c: &mut Canvas, clock: &str) {
        let m = self.metrics();
        c.fill(c.bounds(), BACKGROUND);
        match self.mode {
            Mode::Phone => {
                if let Some(w) = self.focused() {
                    self.draw_content(c, w, &m, true);
                }
                let bar = Rect::new(0, 0, self.width as i32, m.bar);
                c.fill(bar, SURFACE);
                let title = self.focused().map_or("", |w| w.title.as_str());
                let max_w = bar.w - self.clock_w(&m) - m.pad;
                text_in(c, bar, m.pad, title, TEXT, max_w, m.s);
                self.draw_clock(c, bar, clock, &m);
            }
            Mode::Desktop => {
                for w in &self.wins {
                    self.draw_window(c, w, &m);
                }
                self.draw_taskbar(c, clock, &m);
            }
        }
    }

    fn draw_clock(&self, c: &mut Canvas, row: Rect, clock: &str, m: &Metrics) {
        let w = m.text_w(clock.chars().count());
        text_in(c, row, row.x + row.w - w - m.pad, clock, TEXT, w, m.s);
    }

    fn draw_content(&self, c: &mut Canvas, w: &Win, m: &Metrics, focused: bool) {
        let r = w.client;
        c.set_clip(r);
        match &w.kind {
            Kind::App { frame: None } => c.fill(r, SURFACE),
            Kind::App { frame: Some(f) } if w.fixed => {
                c.fill(r, BLACK);
                c.blit_scaled(fit(f.w, f.h, r), f);
            }
            Kind::App { frame: Some(f) } => {
                if (f.w as i32) < r.w || (f.h as i32) < r.h {
                    c.fill(r, SURFACE);
                }
                c.blit(r, f);
            }
            Kind::Term(t) => t.draw(c, r, m.s, focused),
        }
        c.reset_clip();
    }

    fn draw_window(&self, c: &mut Canvas, w: &Win, m: &Metrics) {
        let focused = self.focus == Some(w.id);
        let cl = w.client;
        let bar = Rect::new(cl.x, cl.y - m.title, cl.w, m.title);
        let border = if focused { ACCENT } else { SURFACE2 };
        c.fill(Rect::new(bar.x - 1, bar.y - 1, bar.w + 2, bar.h + cl.h + 2), border);
        c.fill(bar, bar_color(focused));

        let close = self.close_button(w, m);
        let max = self.max_button(w, m);
        c.set_clip(bar);
        let max_w = max.x - bar.x - 2 * m.pad;
        text_in(c, bar, bar.x + m.pad, &w.title, if focused { TEXT } else { MUTED }, max_w, m.s);

        // Close: an X; maximize: a square (two when maximized).
        let k = m.title * 2 / 5;
        let (x0, y0) = (close.x + (close.w - k) / 2, close.y + (close.h - k) / 2);
        let xc = if focused { DANGER } else { MUTED };
        for i in 0..k {
            c.fill(Rect::new(x0 + i, y0 + i, m.line, m.line), xc);
            c.fill(Rect::new(x0 + k - 1 - i, y0 + i, m.line, m.line), xc);
        }
        let sq = Rect::new(max.x + (max.w - k) / 2, max.y + (max.h - k) / 2, k, k);
        let mc = if focused { TEXT } else { MUTED };
        if w.maximized {
            let (d, s2) = (k / 4, k - k / 4);
            c.outline(Rect::new(sq.x + d, sq.y, s2, s2), m.line, mc);
            c.fill(Rect::new(sq.x, sq.y + d, s2, s2), bar_color(focused));
            c.outline(Rect::new(sq.x, sq.y + d, s2, s2), m.line, mc);
        } else {
            c.outline(sq, m.line, mc);
        }
        c.reset_clip();

        self.draw_content(c, w, m, focused);

        if !w.maximized {
            // Resize grip: three dots in the bottom-right corner.
            c.set_clip(cl);
            let d = m.line.max(2);
            let (gx, gy) = (cl.x + cl.w - 3 * d, cl.y + cl.h - 3 * d);
            for (dx, dy) in [(0, 2), (2, 0), (2, 2)] {
                c.fill(Rect::new(gx + dx * d - d, gy + dy * d - d, d, d), MUTED);
            }
            c.reset_clip();
        }
    }

    fn draw_taskbar(&self, c: &mut Canvas, clock: &str, m: &Metrics) {
        let sh = self.height as i32;
        let bar = Rect::new(0, sh - m.task, self.width as i32, m.task);
        c.fill(bar, SURFACE);
        c.fill(Rect::new(bar.x, bar.y, bar.w, 1), SURFACE2);

        // Apps button: a 3x3 grid of dots.
        let dot = m.gap;
        let size = 5 * dot;
        let (ax, ay) = ((m.task - size) / 2, bar.y + (m.task - size) / 2);
        for i in 0..3 {
            for j in 0..3 {
                c.fill(Rect::new(ax + 2 * i * dot, ay + 2 * j * dot, dot, dot), TEXT);
            }
        }

        for (id, r) in self.task_buttons(m) {
            let Some(w) = self.win(id) else { continue };
            let focused = self.focus == Some(id);
            if focused {
                c.fill(r, SURFACE2);
                c.fill(Rect::new(r.x, r.y + r.h - m.gap / 2 - 1, r.w, m.gap / 2 + 1), ACCENT);
            }
            c.set_clip(r);
            text_in(c, r, r.x + m.pad, &w.title, if focused { TEXT } else { MUTED }, r.w - 2 * m.pad, m.s);
            c.reset_clip();
        }
        self.draw_clock(c, bar, clock, m);
    }
}

/// Text vertically centred in `row`, starting at `x`.
fn text_in(c: &mut Canvas, row: Rect, x: i32, text: &str, color: u32, max_w: i32, s: i32) {
    c.text(x, row.y + (row.h - font::H * s) / 2, text, s, color, max_w);
}

fn bar_color(focused: bool) -> u32 {
    if focused { SURFACE2 } else { SURFACE }
}
