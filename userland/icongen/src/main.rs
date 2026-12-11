//! Host tool: draws the 96x96 app icons into userland/<app>/icon.png.
//!   cargo run --target x86_64-unknown-linux-gnu -p icongen [-- --font-sheet OUT.png]

use lnx::draw::{Canvas, Color, hex, mix, rgb};
use std::path::Path;

const S: i32 = 96;
const DARK: Color = hex(0x20232B);
const ACCENT: Color = hex(0x4FB3A9);
const TEXT: Color = hex(0xE8EAF0);

fn write_png(c: &Canvas, path: &Path) {
    let file = std::fs::File::create(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), c.width(), c.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().expect("png header");
    w.write_image_data(c.as_bytes()).expect("png data");
}

/// A transparent canvas with a rounded square of `bg`.
fn base(bg: Color) -> Canvas {
    let mut c = Canvas::new(S as u32, S as u32);
    c.pixels_mut().fill(0);
    c.fill_round_rect(4, 4, S - 8, S - 8, 18, bg);
    c
}

/// Filled triangle (apex up) by scanlines: apex (x, y), half width at base `hw`, height `h`.
fn mountain(c: &mut Canvas, x: i32, y: i32, hw: i32, h: i32, col: Color) {
    for dy in 0..h {
        let half = hw * dy / h;
        c.fill_rect(x - half, y + dy, 2 * half + 1, 1, col);
    }
}

fn sh() -> Canvas {
    let mut c = base(DARK);
    c.fill_rect(4, 18, S - 8, 2, hex(0x2A2E38));
    for (i, col) in [hex(0xE06C75), hex(0xF4D35E), ACCENT].iter().enumerate() {
        c.fill_circle(16 + i as i32 * 9, 11, 3, *col);
    }
    c.text(16, 36, ">", ACCENT, 5);
    c.fill_rect(48, 70, 28, 6, TEXT);
    c
}

fn coreutils() -> Canvas {
    let mut c = base(DARK);
    for (i, (word, col)) in [("ls", ACCENT), ("cat", TEXT), ("grep", hex(0xF2A541)), ("wc", hex(0x9AA0AE))].iter().enumerate() {
        c.text(16, 14 + i as i32 * 18, word, *col, 2);
    }
    c
}

fn paint() -> Canvas {
    let mut c = base(hex(0xF4F1EA));
    for (i, col) in [hex(0xE06C75), hex(0xF4D35E), hex(0x4FB3A9), hex(0x4A7FD4)].iter().enumerate() {
        let y = 26 + i as i32 * 13;
        c.brush_line(18, y + 8, 46, y - 4, 5, *col);
        c.brush_line(46, y - 4, 76, y + 6, 5, *col);
    }
    c.brush_line(60, 84, 82, 58, 3, hex(0x8D6346));
    c.fill_circle(82, 58, 4, hex(0x20232B));
    c
}

fn imgview() -> Canvas {
    let mut c = base(DARK);
    c.fill_round_rect(14, 20, 68, 56, 6, hex(0x9CC9E8));
    c.fill_circle(64, 36, 7, hex(0xF4D35E));
    mountain(&mut c, 36, 40, 26, 36, hex(0x4F7A5A));
    mountain(&mut c, 60, 50, 22, 26, hex(0x3B5E46));
    c.fill_rect(14, 72, 68, 4, hex(0x3B5E46));
    c
}

fn huekeeper() -> Canvas {
    let mut c = base(hex(0x101218));
    // Night-sky gradient inside the rounded square (transparent pixels are 0).
    for y in 4..S - 4 {
        let col = mix(hex(0x101218), hex(0x262A3A), (y * 255 / S) as u8);
        for x in 4..S - 4 {
            if c.get(x, y) != Some(0) {
                c.set(x, y, col);
            }
        }
    }
    c.fill_circle(48, 20, 6, hex(0xF2A541));
    c.fill_circle(48, 20, 3, rgb(255, 230, 190));
    c.fill_circle(48, 60, 22, mix(hex(0x262A3A), hex(0x4FB3A9), 90));
    c.fill_round_rect(38, 54, 20, 28, 5, hex(0x2A2E38));
    c.fill_rect(34, 54, 28, 3, hex(0x4A4F5E));
    c.fill_circle(48, 60, 8, hex(0x4FB3A9));
    c.fill_circle(48, 63, 4, hex(0xCFF0EC));
    c
}

fn brookbend() -> Canvas {
    let mut c = base(hex(0x15171C));
    let water = hex(0x4A9FD4);
    for (x, y) in [(10, 10), (49, 10), (10, 49), (49, 49)] {
        c.fill_round_rect(x, y, 37, 37, 6, DARK);
    }
    // Spring top-left, a bend through top-right, down to a flower.
    c.fill_rect(28, 24, 40, 10, water);
    c.fill_rect(62, 24, 10, 46, water);
    c.fill_circle(28, 29, 9, water);
    c.fill_circle(25, 26, 3, hex(0xCFE8F7));
    c.fill_rect(20, 62, 30, 10, hex(0x6B5A48));
    for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
        c.fill_circle(67 + dx * 6, 72 + dy * 6, 6, hex(0xE8A0BF));
    }
    c.fill_circle(67, 72, 4, hex(0xF4D35E));
    c
}

fn font_sheet() -> Canvas {
    let mut c = Canvas::new(16 * 6 * 3 + 12, 6 * 10 * 3 + 12);
    c.clear(DARK);
    for row in 0..6u32 {
        let line: String = (0..16).map(|k| char::from_u32(0x20 + row * 16 + k).unwrap_or(' ')).collect();
        c.text(6, 6 + row as i32 * 30, &line, TEXT, 3);
    }
    c
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let (Some("--font-sheet"), Some(out)) = (args.get(1).map(String::as_str), args.get(2)) {
        write_png(&font_sheet(), Path::new(out));
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let icons: [(&str, fn() -> Canvas); 6] = [
        ("sh", sh),
        ("coreutils", coreutils),
        ("paint", paint),
        ("imgview", imgview),
        ("huekeeper", huekeeper),
        ("brookbend", brookbend),
    ];
    for (app, draw) in icons {
        let path = root.join(app).join("icon.png");
        write_png(&draw(), &path);
        println!("wrote {}", path.display());
    }
}
