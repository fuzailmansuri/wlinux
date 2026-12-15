//! Drawing the scene: phone (focused window under a status bar) or desktop
//! (decorated floating windows above a taskbar).

use wlx_api::{Mode, WindowId};

use crate::draw::{BLACK, Canvas, Metrics, Rect, fit};
use crate::font;
use crate::wm::{Kind, State, Win};

impl State {
    pub fn draw(&self, c: &mut Canvas, clock: &str) {
        let m = self.metrics();
        c.fill(c.bounds(), self.look.background);
        match self.mode {
            Mode::Phone => {
                if let Some(w) = self.focused() {
                    self.draw_content(c, w, true);
                }
                let bar = Rect::new(0, 0, self.width as i32, m.bar);
                c.fill(bar, self.look.surface);
                let (tabs, plus) = self.phone_tabs(&m);
                for (id, r) in tabs {
                    self.draw_tab(c, id, r, &m);
                }
                self.draw_plus(c, plus, &m);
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
        text_in(c, row, row.x + row.w - w - m.pad, clock, self.look.text, w, m.s);
    }

    fn draw_content(&self, c: &mut Canvas, w: &Win, focused: bool) {
        let r = w.client;
        c.set_clip(r);
        match &w.kind {
            Kind::App { frame: None } => c.fill(r, self.look.surface),
            Kind::App { frame: Some(f) } if w.fixed => {
                c.fill(r, BLACK);
                c.blit_scaled(fit(f.w, f.h, r), f);
            }
            Kind::App { frame: Some(f) } => {
                if (f.w as i32) < r.w || (f.h as i32) < r.h {
                    c.fill(r, self.look.surface);
                }
                c.blit(r, f);
            }
            Kind::Term(t) => t.draw(c, r, self.term_scale(), focused, self.look),
        }
        c.reset_clip();
    }

    fn draw_window(&self, c: &mut Canvas, w: &Win, m: &Metrics) {
        let focused = self.focus == Some(w.id);
        let cl = w.client;
        let bar = Rect::new(cl.x, cl.y - m.title, cl.w, m.title);
        let border = if focused { self.look.accent } else { self.look.surface2 };
        c.fill(Rect::new(bar.x - 1, bar.y - 1, bar.w + 2, bar.h + cl.h + 2), border);
        c.fill(bar, self.bar_color(focused));

        let close = self.close_button(w, m);
        let max = self.max_button(w, m);
        c.set_clip(bar);
        let max_w = max.x - bar.x - 2 * m.pad;
        text_in(c, bar, bar.x + m.pad, &w.title, if focused { self.look.text } else { self.look.muted }, max_w, m.s);

        // Close: an X; maximize: a square (two when maximized).
        let k = m.title * 2 / 5;
        let (x0, y0) = (close.x + (close.w - k) / 2, close.y + (close.h - k) / 2);
        let xc = if focused { self.look.danger } else { self.look.muted };
        for i in 0..k {
            c.fill(Rect::new(x0 + i, y0 + i, m.line, m.line), xc);
            c.fill(Rect::new(x0 + k - 1 - i, y0 + i, m.line, m.line), xc);
        }
        let sq = Rect::new(max.x + (max.w - k) / 2, max.y + (max.h - k) / 2, k, k);
        let mc = if focused { self.look.text } else { self.look.muted };
        if w.maximized {
            let (d, s2) = (k / 4, k - k / 4);
            c.outline(Rect::new(sq.x + d, sq.y, s2, s2), m.line, mc);
            c.fill(Rect::new(sq.x, sq.y + d, s2, s2), self.bar_color(focused));
            c.outline(Rect::new(sq.x, sq.y + d, s2, s2), m.line, mc);
        } else {
            c.outline(sq, m.line, mc);
        }
        c.reset_clip();

        self.draw_content(c, w, focused);

        if !w.maximized {
            // Resize grip: three dots in the bottom-right corner.
            c.set_clip(cl);
            let d = m.line.max(2);
            let (gx, gy) = (cl.x + cl.w - 3 * d, cl.y + cl.h - 3 * d);
            for (dx, dy) in [(0, 2), (2, 0), (2, 2)] {
                c.fill(Rect::new(gx + dx * d - d, gy + dy * d - d, d, d), self.look.muted);
            }
            c.reset_clip();
        }
    }

    fn bar_color(&self, focused: bool) -> u32 {
        if focused { self.look.surface2 } else { self.look.surface }
    }

    fn draw_taskbar(&self, c: &mut Canvas, clock: &str, m: &Metrics) {
        let sh = self.height as i32;
        let bar = Rect::new(0, sh - m.task, self.width as i32, m.task);
        c.fill(bar, self.look.surface);
        c.fill(Rect::new(bar.x, bar.y, bar.w, 1), self.look.surface2);

        // Apps button: a 3x3 grid of dots.
        let dot = m.gap;
        let size = 5 * dot;
        let (ax, ay) = ((m.task - size) / 2, bar.y + (m.task - size) / 2);
        for i in 0..3 {
            for j in 0..3 {
                c.fill(Rect::new(ax + 2 * i * dot, ay + 2 * j * dot, dot, dot), self.look.text);
            }
        }

        self.draw_plus(c, Rect::new(m.task, bar.y, m.task, m.task), m);

        for (id, r) in self.task_buttons(m) {
            self.draw_tab(c, id, r, m);
        }
        self.draw_clock(c, bar, clock, m);
    }

    /// A window's button in the taskbar, or its tab in phone mode.
    fn draw_tab(&self, c: &mut Canvas, id: WindowId, r: Rect, m: &Metrics) {
        let Some(w) = self.win(id) else { return };
        let focused = self.focus == Some(id);
        if focused {
            c.fill(r, self.look.surface2);
            c.fill(Rect::new(r.x, r.y + r.h - m.gap / 2 - 1, r.w, m.gap / 2 + 1), self.look.accent);
        }
        c.set_clip(r);
        text_in(c, r, r.x + m.pad, &w.title, if focused { self.look.text } else { self.look.muted }, r.w - 2 * m.pad, m.s);
        c.reset_clip();
    }

    /// The "+" that opens another terminal, centred in `r`.
    fn draw_plus(&self, c: &mut Canvas, r: Rect, m: &Metrics) {
        let (len, t) = (r.h / 2, (m.gap / 2).max(1));
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        c.fill(Rect::new(x - len / 2, y - t / 2, len, t), self.look.text);
        c.fill(Rect::new(x - t / 2, y - len / 2, t, len), self.look.text);
    }
}

/// Text vertically centred in `row`, starting at `x`.
fn text_in(c: &mut Canvas, row: Rect, x: i32, text: &str, color: u32, max_w: i32, s: i32) {
    c.text(x, row.y + (row.h - font::H * s) / 2, text, s, color, max_w);
}
