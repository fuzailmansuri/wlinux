//! CPU drawing primitives: rectangles, text, frame blits, all clipped.

use crate::font;
use wlx_api::FrameBuffer;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = (self.x + self.w).min(o.x + o.w);
        let b = (self.y + self.h).min(o.y + o.h);
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }
}

/// `v` limited to `lo..=hi`; unlike `i32::clamp` it never panics (hi wins).
pub fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    v.max(lo).min(hi)
}

/// 0xRRGGBB to the frame buffer pixel value (memory bytes R, G, B, A).
pub const fn rgb(hex: u32) -> u32 {
    0xFF00_0000 | (hex & 0xFF) << 16 | (hex & 0xFF00) | (hex >> 16) & 0xFF
}

/// The colours (docs/ARCHITECTURE.md, "Look").
#[derive(Debug)]
pub struct Look {
    pub background: u32,
    pub surface: u32,
    pub surface2: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub danger: u32,
    /// Behind selected text.
    pub selected: u32,
    /// Terminal colours 0-15.
    pub ansi: [u32; 16],
}

pub static DARK: Look = Look {
    background: rgb(0x0C0C12),
    surface: rgb(0x171A22),
    surface2: rgb(0x22252F),
    text: rgb(0xF2F3F7),
    muted: rgb(0xA3ADC2),
    accent: rgb(0x5AD4FC),
    danger: rgb(0xFF6166),
    selected: rgb(0x233A5C),
    ansi: [
        rgb(0x333333), rgb(0xFF6166), rgb(0x45D483), rgb(0xF5A524),
        rgb(0x52A8FF), rgb(0xC472FB), rgb(0x0AC7B4), rgb(0xD4D4D4),
        rgb(0x737373), rgb(0xFF8589), rgb(0x7EE2A8), rgb(0xFFC96B),
        rgb(0x8EC5FF), rgb(0xD9A6FD), rgb(0x5FE0D0), rgb(0xFFFFFF),
    ],
};

pub static LIGHT: Look = Look {
    background: rgb(0xF4F5F9),
    surface: rgb(0xFFFFFF),
    surface2: rgb(0xE8EAF1),
    text: rgb(0x12131A),
    muted: rgb(0x5B6478),
    accent: rgb(0x0369A1),
    danger: rgb(0xC4161C),
    selected: rgb(0xCDE1F8),
    ansi: [
        rgb(0x000000), rgb(0xDE333F), rgb(0x1F883D), rgb(0xA06C00),
        rgb(0x0A72EC), rgb(0x8A5BE1), rgb(0x1A8189), rgb(0x6E7781),
        rgb(0x57606A), rgb(0xA40E26), rgb(0x1A7F37), rgb(0x633C01),
        rgb(0x218BFF), rgb(0xA475F9), rgb(0x3192AA), rgb(0x8C959F),
    ],
};

pub const BLACK: u32 = rgb(0x000000);

/// Sizes in surface pixels for a density (px = dp * dpi / 160).
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// Integer scale of the 8x16 font.
    pub s: i32,
    /// Phone status bar height.
    pub bar: i32,
    /// Desktop title bar height (also the size of its buttons).
    pub title: i32,
    /// Desktop taskbar height.
    pub task: i32,
    pub task_btn: i32,
    pub pad: i32,
    pub gap: i32,
    pub grip: i32,
    pub min_w: i32,
    pub min_h: i32,
    /// Icon stroke width.
    pub line: i32,
}

impl Metrics {
    pub fn new(dpi: u32) -> Metrics {
        let dpi = dpi.clamp(80, 1280) as i32;
        let dp = |v: i32| (v * dpi / 160).max(1);
        let s = (dpi / 160).max(1);
        let text = font::H * s;
        Metrics {
            s,
            bar: dp(24).max(text + dp(4)),
            title: dp(28).max(text + dp(6)),
            task: dp(40).max(text + dp(12)),
            task_btn: dp(160),
            pad: dp(8),
            gap: dp(4),
            grip: dp(16),
            min_w: dp(120),
            min_h: dp(64),
            line: (dpi / 120).max(1),
        }
    }

    pub fn text_w(&self, chars: usize) -> i32 {
        chars.min(4096) as i32 * font::W * self.s
    }
}

/// A presented guest frame, converted to frame buffer pixels.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
}

/// The largest rect with the frame's aspect ratio, centred in `r`.
pub fn fit(fw: u32, fh: u32, r: Rect) -> Rect {
    let (fw, fh) = (fw.max(1) as i64, fh.max(1) as i64);
    let (rw, rh) = (r.w.max(1) as i64, r.h.max(1) as i64);
    let (w, h) = if rw * fh <= rh * fw {
        (rw, (fh * rw / fw).max(1))
    } else {
        ((fw * rh / fh).max(1), rh)
    };
    Rect::new(r.x + ((rw - w) / 2) as i32, r.y + ((rh - h) / 2) as i32, w as i32, h as i32)
}

pub struct Canvas<'a> {
    px: &'a mut [u32],
    stride: usize,
    pub w: i32,
    pub h: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    /// `None` when the buffer is empty or shorter than its claimed size
    /// allows for even one row.
    pub fn new(fb: &'a mut FrameBuffer<'_>) -> Option<Canvas<'a>> {
        let (w, stride) = (fb.width as usize, fb.stride as usize);
        if w == 0 || stride < w || fb.pixels.len() < w {
            return None;
        }
        let rows = (fb.height as usize).min((fb.pixels.len() - w) / stride + 1);
        if rows == 0 {
            return None;
        }
        let (w, h) = (w.min(16384) as i32, rows.min(16384) as i32);
        Some(Canvas { px: &mut *fb.pixels, stride, w, h, clip: Rect::new(0, 0, w, h) })
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.bounds());
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let r = r.intersect(&self.clip);
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        for y in r.y..r.y + r.h {
            let row = y as usize * self.stride + r.x as usize;
            self.px[row..row + r.w as usize].fill(color);
        }
    }

    pub fn outline(&mut self, r: Rect, t: i32, color: u32) {
        self.fill(Rect::new(r.x, r.y, r.w, t), color);
        self.fill(Rect::new(r.x, r.y + r.h - t, r.w, t), color);
        self.fill(Rect::new(r.x, r.y, t, r.h), color);
        self.fill(Rect::new(r.x + r.w - t, r.y, t, r.h), color);
    }

    /// One glyph scaled by `s`, top-left at (x, y). `bold` smears it right
    /// by one font pixel.
    pub fn glyph(&mut self, x: i32, y: i32, c: char, s: i32, color: u32, bold: bool) {
        let cell = Rect::new(x, y, font::W * s, font::H * s).intersect(&self.clip);
        if cell.w <= 0 || cell.h <= 0 {
            return;
        }
        for (r, &bits) in font::glyph(c).iter().enumerate() {
            let bits = if bold { bits | bits >> 1 } else { bits };
            let mut b = 0;
            while b < 8 {
                if bits & (0x80 >> b) == 0 {
                    b += 1;
                    continue;
                }
                let start = b;
                while b < 8 && bits & (0x80 >> b) != 0 {
                    b += 1;
                }
                let run = Rect::new(x + start * s, y + r as i32 * s, (b - start) * s, s);
                self.fill(run, color);
            }
        }
    }

    /// A line of text at scale `s`, cut with an ellipsis to fit `max_w`.
    /// Returns the width drawn.
    pub fn text(&mut self, x: i32, y: i32, text: &str, s: i32, color: u32, max_w: i32) -> i32 {
        let cw = font::W * s;
        let fit = (max_w / cw).max(0) as usize;
        let n = text.chars().count();
        let shown = if n <= fit { n } else { fit.saturating_sub(1) };
        let mut cx = x;
        for c in text.chars().take(shown) {
            self.glyph(cx, y, c, s, color, false);
            cx += cw;
        }
        if shown < n && fit > 0 {
            self.glyph(cx, y, '\u{2026}', s, color, false);
            cx += cw;
        }
        cx - x
    }

    /// The frame at its own size with its top-left at `dst`'s, clipped to `dst`.
    pub fn blit(&mut self, dst: Rect, f: &Frame) {
        let area = Rect::new(dst.x, dst.y, (f.w as i32).min(dst.w), (f.h as i32).min(dst.h))
            .intersect(&self.clip);
        if area.w <= 0 || area.h <= 0 {
            return;
        }
        for y in area.y..area.y + area.h {
            let src = (y - dst.y) as usize * f.w as usize + (area.x - dst.x) as usize;
            let row = y as usize * self.stride + area.x as usize;
            self.px[row..row + area.w as usize].copy_from_slice(&f.px[src..src + area.w as usize]);
        }
    }

    /// The frame scaled to exactly `dst` (nearest neighbour).
    pub fn blit_scaled(&mut self, dst: Rect, f: &Frame) {
        let area = dst.intersect(&self.clip);
        if area.w <= 0 || area.h <= 0 || dst.w <= 0 || dst.h <= 0 {
            return;
        }
        let (fw, fh) = (f.w as i64, f.h as i64);
        let cols: Vec<usize> = (area.x..area.x + area.w)
            .map(|x| ((x - dst.x) as i64 * fw / dst.w as i64) as usize)
            .collect();
        for y in area.y..area.y + area.h {
            let sy = ((y - dst.y) as i64 * fh / dst.h as i64) as usize;
            let src = &f.px[sy * f.w as usize..(sy + 1) * f.w as usize];
            let row = y as usize * self.stride + area.x as usize;
            for (d, &sx) in self.px[row..row + area.w as usize].iter_mut().zip(&cols) {
                *d = src[sx];
            }
        }
    }
}
