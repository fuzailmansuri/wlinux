//! A small software canvas: rects, lines, circles, blits and bitmap text.
//! All drawing is clipped to the canvas, so any coordinates are safe.

use crate::font;

/// A pixel: a little-endian u32 0xAABBGGRR, i.e. bytes R, G, B, A in memory
/// (the lnx_gfx and PNG RGBA order).
pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    0xFF00_0000 | (b as u32) << 16 | (g as u32) << 8 | r as u32
}

/// `hex(0xRRGGBB)`, the way colours are written in design tokens.
pub const fn hex(v: u32) -> Color {
    rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `a` blended towards `b` by `t`/255.
pub fn mix(a: Color, b: Color, t: u8) -> Color {
    let ch = |c: Color, s: u32| (c >> s) & 0xFF;
    let f = |s: u32| {
        let (x, y) = (ch(a, s) as i32, ch(b, s) as i32);
        ((x + (y - x) * t as i32 / 255) as u32) << s
    };
    0xFF00_0000 | f(16) | f(8) | f(0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canvas {
    w: u32,
    h: u32,
    px: Vec<Color>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        Canvas { w: width, h: height, px: vec![rgb(0, 0, 0); (width * height) as usize] }
    }

    /// From RGBA8 bytes (`width * height * 4` of them; missing bytes are black).
    pub fn from_rgba(width: u32, height: u32, bytes: &[u8]) -> Canvas {
        let mut c = Canvas::new(width, height);
        for (p, b) in c.px.iter_mut().zip(bytes.chunks_exact(4)) {
            *p = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        c
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    pub fn pixels(&self) -> &[Color] {
        &self.px
    }

    pub fn pixels_mut(&mut self) -> &mut [Color] {
        &mut self.px
    }

    /// The pixels as RGBA bytes (what `window_present` and PNG expect).
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: u32 has no padding and u8 has alignment 1; wasm32 and the
        // host targets are little-endian, so each u32 is stored R, G, B, A.
        unsafe { std::slice::from_raw_parts(self.px.as_ptr().cast::<u8>(), self.px.len() * 4) }
    }

    /// Change the size, keeping the old pixels at the top-left and filling
    /// new space with `fill`.
    pub fn resize(&mut self, width: u32, height: u32, fill: Color) {
        if (width, height) == (self.w, self.h) {
            return;
        }
        let mut px = vec![fill; (width * height) as usize];
        let cw = self.w.min(width) as usize;
        for y in 0..self.h.min(height) as usize {
            let src = y * self.w as usize;
            px[y * width as usize..][..cw].copy_from_slice(&self.px[src..src + cw]);
        }
        *self = Canvas { w: width, h: height, px };
    }

    pub fn clear(&mut self, c: Color) {
        self.px.fill(c);
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Color> {
        self.index(x, y).map(|i| self.px[i])
    }

    pub fn set(&mut self, x: i32, y: i32, c: Color) {
        if let Some(i) = self.index(x, y) {
            self.px[i] = c;
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h)
            .then(|| y as usize * self.w as usize + x as usize)
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        let (x0, y0) = (x.max(0), y.max(0));
        let x1 = x.saturating_add(w).min(self.w as i32);
        let y1 = y.saturating_add(h).min(self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for row in y0..y1 {
            let start = row as usize * self.w as usize;
            self.px[start + x0 as usize..start + x1 as usize].fill(c);
        }
    }

    /// One-pixel outline.
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        self.fill_rect(x, y, w, 1, c);
        self.fill_rect(x, y + h - 1, w, 1, c);
        self.fill_rect(x, y, 1, h, c);
        self.fill_rect(x + w - 1, y, 1, h, c);
    }

    /// Filled rectangle with corners of radius `r`.
    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: Color) {
        let r = r.min(w / 2).min(h / 2).max(0);
        let rr = r as f32;
        for row in 0..h {
            let edge = row.min(h - 1 - row);
            let inset = if edge < r {
                let dy = rr - (edge as f32 + 0.5);
                (rr - (rr * rr - dy * dy).max(0.0).sqrt()).round() as i32
            } else {
                0
            };
            self.fill_rect(x + inset, y + row, w - 2 * inset, 1, c);
        }
    }

    /// One-pixel line (Bresenham).
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Color) {
        self.walk_line(x0, y0, x1, y1, 1, |cv, x, y| cv.set(x, y, c));
    }

    /// A line of round dabs of radius `r` (a brush stroke).
    pub fn brush_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, r: i32, c: Color) {
        let step = (r / 2).max(1);
        self.walk_line(x0, y0, x1, y1, step, |cv, x, y| cv.fill_circle(x, y, r, c));
        self.fill_circle(x1, y1, r, c);
    }

    fn walk_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, step: i32, mut f: impl FnMut(&mut Self, i32, i32)) {
        // Clamp absurd coordinates so the loop length stays bounded.
        let lim = 1 << 15;
        let (mut x, mut y) = (x0.clamp(-lim, lim), y0.clamp(-lim, lim));
        let (x1, y1) = (x1.clamp(-lim, lim), y1.clamp(-lim, lim));
        let (dx, dy) = ((x1 - x).abs(), -(y1 - y).abs());
        let (sx, sy) = (if x < x1 { 1 } else { -1 }, if y < y1 { 1 } else { -1 });
        let mut err = dx + dy;
        let mut n = 0;
        loop {
            if n % step == 0 {
                f(self, x, y);
            }
            n += 1;
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        self.ring(cx, cy, r, r + 1, c);
    }

    /// Pixels whose distance from the centre lies in (r - thickness, r].
    pub fn ring(&mut self, cx: i32, cy: i32, r: i32, thickness: i32, c: Color) {
        let r = r.clamp(0, 1 << 14);
        let outer = r * r + r; // r + 0.5 squared, rounded
        let inner = (r - thickness).max(0);
        let inner = if r - thickness < 0 { -1 } else { inner * inner + inner };
        for dy in -r..=r {
            let y = cy + dy;
            if y < 0 || y >= self.h as i32 {
                continue;
            }
            for dx in -r..=r {
                let d = dx * dx + dy * dy;
                if d <= outer && d > inner {
                    self.set(cx + dx, y, c);
                }
            }
        }
    }

    /// Copy `src` with its top-left at (x, y).
    pub fn blit(&mut self, src: &Canvas, x: i32, y: i32) {
        let x0 = x.max(0);
        let x1 = (x + src.w as i32).min(self.w as i32);
        if x0 >= x1 {
            return;
        }
        for sy in 0..src.h as i32 {
            let dy = y + sy;
            if dy < 0 || dy >= self.h as i32 {
                continue;
            }
            let s = sy as usize * src.w as usize + (x0 - x) as usize;
            let d = dy as usize * self.w as usize + x0 as usize;
            let n = (x1 - x0) as usize;
            self.px[d..d + n].copy_from_slice(&src.px[s..s + n]);
        }
    }

    /// Draw `src` scaled by `scale` (nearest neighbour) with its top-left at (x, y).
    pub fn blit_scaled(&mut self, src: &Canvas, x: f32, y: f32, scale: f32) {
        if !(scale > 0.0) || src.w == 0 || src.h == 0 || !x.is_finite() || !y.is_finite() {
            return;
        }
        let x0 = x.max(0.0).floor() as i32;
        let y0 = y.max(0.0).floor() as i32;
        let x1 = (x + src.w as f32 * scale).ceil().min(self.w as f32) as i32;
        let y1 = (y + src.h as f32 * scale).ceil().min(self.h as f32) as i32;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let sx: Vec<usize> = (x0..x1)
            .map(|dx| (((dx as f32 + 0.5 - x) / scale) as i64).clamp(0, src.w as i64 - 1) as usize)
            .collect();
        for dy in y0..y1 {
            let sy = (((dy as f32 + 0.5 - y) / scale) as i64).clamp(0, src.h as i64 - 1) as usize;
            let srow = &src.px[sy * src.w as usize..][..src.w as usize];
            let drow = &mut self.px[dy as usize * self.w as usize..][x0 as usize..x1 as usize];
            for (d, &s) in drow.iter_mut().zip(&sx) {
                *d = srow[s];
            }
        }
    }

    /// Draw text with the built-in font, each font pixel `scale` pixels wide.
    /// '\n' starts a new line. Returns the x after the last char.
    pub fn text(&mut self, x: i32, y: i32, s: &str, c: Color, scale: i32) -> i32 {
        let scale = scale.max(1);
        let (mut cx, mut cy) = (x, y);
        for ch in s.chars() {
            if ch == '\n' {
                cx = x;
                cy += font::LINE_H * scale;
                continue;
            }
            if cx < self.w as i32 && cy < self.h as i32 {
                for (row, bits) in font::glyph(ch).iter().enumerate() {
                    for col in 0..font::GLYPH_W {
                        if bits & (0x10 >> col) != 0 {
                            self.fill_rect(cx + col * scale, cy + row as i32 * scale, scale, scale, c);
                        }
                    }
                }
            }
            cx += font::ADVANCE * scale;
        }
        cx
    }

    /// Width in pixels of the longest line of `s` drawn at `scale`.
    pub fn text_width(s: &str, scale: i32) -> i32 {
        let longest = s.split('\n').map(|l| l.chars().count()).max().unwrap_or(0) as i32;
        (longest * font::ADVANCE - 1).max(0) * scale.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: Color = rgb(255, 255, 255);

    #[test]
    fn colour_layout_is_rgba_bytes() {
        let mut c = Canvas::new(1, 1);
        c.set(0, 0, rgb(1, 2, 3));
        assert_eq!(c.as_bytes(), &[1, 2, 3, 255]);
        assert_eq!(hex(0x4FB3A9), rgb(0x4F, 0xB3, 0xA9));
        assert_eq!(mix(rgb(0, 0, 0), rgb(255, 255, 255), 255), rgb(255, 255, 255));
        assert_eq!(mix(rgb(0, 100, 0), rgb(255, 0, 0), 0), rgb(0, 100, 0));
        assert_eq!(Canvas::from_rgba(1, 1, &[9, 8, 7, 255]).get(0, 0), Some(rgb(9, 8, 7)));
    }

    #[test]
    fn clipping_never_panics() {
        let mut c = Canvas::new(10, 10);
        c.fill_rect(-5, -5, 100, 3, W);
        c.fill_rect(i32::MAX - 1, 0, i32::MAX, 5, W);
        c.line(-100, -100, 100, 100, W);
        c.line(i32::MIN, 0, i32::MAX, 9, W);
        c.brush_line(0, 0, 50, 3, 4, W);
        c.fill_circle(9, 9, 30, W);
        c.ring(0, 0, 5, 2, W);
        c.fill_round_rect(-3, 2, 30, 5, 9, W);
        c.blit(&Canvas::new(4, 4), -2, 8);
        c.blit_scaled(&Canvas::new(3, 3), -4.5, 7.0, 2.5);
        c.blit_scaled(&Canvas::new(3, 3), f32::NAN, 0.0, 1.0);
        c.text(8, 8, "hello\nworld", W, 3);
        let mut z = Canvas::new(0, 0);
        z.fill_rect(0, 0, 1, 1, W);
        z.text(0, 0, "x", W, 1);
    }

    #[test]
    fn line_hits_both_ends() {
        let mut c = Canvas::new(8, 8);
        c.line(1, 6, 6, 1, W);
        assert_eq!(c.get(1, 6), Some(W));
        assert_eq!(c.get(6, 1), Some(W));
        assert_eq!(c.pixels().iter().filter(|&&p| p == W).count(), 6);
    }

    #[test]
    fn resize_keeps_content() {
        let mut c = Canvas::new(2, 2);
        c.set(1, 1, W);
        c.resize(3, 1, rgb(1, 1, 1));
        assert_eq!(c.pixels(), &[rgb(0, 0, 0), rgb(0, 0, 0), rgb(1, 1, 1)]);
        c.resize(3, 3, rgb(2, 2, 2));
        assert_eq!(c.get(2, 2), Some(rgb(2, 2, 2)));
    }

    #[test]
    fn scaled_blit_doubles_pixels() {
        let mut src = Canvas::new(2, 1);
        src.set(1, 0, W);
        let mut dst = Canvas::new(4, 2);
        dst.blit_scaled(&src, 0.0, 0.0, 2.0);
        assert_eq!(dst.get(1, 1), Some(rgb(0, 0, 0)));
        assert_eq!(dst.get(2, 0), Some(W));
        assert_eq!(dst.get(3, 1), Some(W));
    }

    #[test]
    fn text_metrics() {
        assert_eq!(Canvas::text_width("ab", 1), 11);
        assert_eq!(Canvas::text_width("ab\nabc", 2), 34);
        assert_eq!(Canvas::text_width("", 2), 0);
        let mut c = Canvas::new(12, 10);
        assert_eq!(c.text(0, 0, "AA", W, 1), 12);
        // 'A' top row is .###.
        assert_eq!(c.get(0, 0), Some(rgb(0, 0, 0)));
        assert_eq!(c.get(1, 0), Some(W));
    }
}
