//! Brookbend: a tile-turning puzzle (rules in level.rs). Tap a tile to turn
//! it clockwise (right-click: anticlockwise). Bring the spring's water to
//! every garden without a single leak.

mod level;

use level::{DIRS, Kind, Level, N, S, W};
use lnx::draw::{Canvas, Color, hex, mix};
use lnx::gfx::{self, Event, Window, key};

const BG: Color = hex(0x15171C);
const SURFACE: Color = hex(0x20232B);
const SURFACE2: Color = hex(0x2A2E38);
const TEXT: Color = hex(0xE8EAF0);
const MUTED: Color = hex(0x9AA0AE);
const ACCENT: Color = hex(0x4FB3A9);
const WATER: Color = hex(0x4A9FD4);
const EARTH: Color = hex(0x6B5A48);
const STONE: Color = hex(0x3A3E48);

/// Frame size for a window: about 560 px tall, scaled up by the compositor.
fn frame_size(w: u32, h: u32) -> (u32, u32) {
    let k = ((h + 280) / 560).max(1);
    ((w / k).max(1), (h / k).max(1))
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Reset,
    Next,
}

struct Game {
    number: u32,
    level: Level,
    start: Level,
    cursor: Option<usize>,
}

impl Game {
    /// Level `number`, shaped to the play area's aspect ratio.
    fn new(number: u32, area_w: i32, area_h: i32) -> Game {
        let short = (4 + (number as usize - 1) / 2).min(8);
        let aspect = area_h.max(1) as f32 / area_w.max(1) as f32;
        let long = |a: f32| ((short as f32 * a).round() as usize).clamp(short, 12);
        let (w, h) = if aspect >= 1.0 { (short, long(aspect)) } else { (long(1.0 / aspect), short) };
        let level = Level::generate(number as u64 * 7919 + 17, w, h);
        Game { number, start: level.clone(), level, cursor: None }
    }
}

struct Layout {
    ts: i32,
    header: i32,
    tile: i32,
    gx: i32,
    gy: i32,
}

fn layout(c: &Canvas, l: &Level) -> Layout {
    let (fw, fh) = (c.width() as i32, c.height() as i32);
    let ts = (fh / 280).max(1);
    let header = 16 * ts;
    let m = 4 * ts;
    let tile = ((fw - 2 * m) / l.w as i32).min((fh - header - 2 * m) / l.h as i32).max(4);
    let gx = (fw - tile * l.w as i32) / 2;
    let gy = header + (fh - header - tile * l.h as i32) / 2;
    Layout { ts, header, tile, gx, gy }
}

fn buttons(c: &Canvas, lay: &Layout) -> [(Btn, &'static str, i32, i32); 2] {
    let ts = lay.ts;
    let bw = Canvas::text_width("Reset", ts) + 8 * ts;
    let x2 = c.width() as i32 - bw - 3 * ts;
    let x1 = x2 - bw - 3 * ts;
    [(Btn::Reset, "Reset", x1, bw), (Btn::Next, "Next", x2, bw)]
}

fn draw(c: &mut Canvas, g: &Game) {
    let l = &g.level;
    let lay = layout(c, l);
    let (ts, t) = (lay.ts, lay.tile);
    c.clear(BG);
    let flow = l.flow();
    let solved = l.solved();
    for i in 0..l.tiles.len() {
        let (px, py) = (lay.gx + (i % l.w) as i32 * t, lay.gy + (i / l.w) as i32 * t);
        let tile = l.tiles[i];
        c.fill_round_rect(px + 1, py + 1, t - 2, t - 2, t / 8, SURFACE);
        let (cx, cy) = (px + t / 2, py + t / 2);
        if tile.kind == Kind::Stone {
            c.fill_round_rect(px + t / 6, py + t / 6, t - t / 3, t - t / 3, t / 5, STONE);
            c.fill_circle(cx - t / 8, cy - t / 10, (t / 14).max(1), SURFACE2);
            c.fill_circle(cx + t / 7, cy + t / 8, (t / 18).max(1), SURFACE2);
            continue;
        }
        let colour = if flow.wet[i] { WATER } else { EARTH };
        let cw = (t / 4).max(2);
        for d in DIRS {
            if tile.mask & d == 0 {
                continue;
            }
            match d {
                N => c.fill_rect(cx - cw / 2, py + 1, cw, t / 2, colour),
                S => c.fill_rect(cx - cw / 2, cy, cw, t / 2 - 1, colour),
                W => c.fill_rect(px + 1, cy - cw / 2, t / 2, cw, colour),
                _ => c.fill_rect(cx, cy - cw / 2, t / 2 - 1, cw, colour),
            }
        }
        c.fill_rect(cx - cw / 2, cy - cw / 2, cw, cw, colour);
        match tile.kind {
            Kind::Spring => {
                c.fill_circle(cx, cy, t / 4, WATER);
                c.fill_circle(cx - t / 14, cy - t / 14, (t / 14).max(1), hex(0xCFE8F7));
            }
            Kind::Garden if flow.wet[i] => {
                let r = (t / 9).max(1);
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    c.fill_circle(cx + dx * r, cy + dy * r, r, hex(0xE8A0BF));
                }
                c.fill_circle(cx, cy, (r * 2 / 3).max(1), hex(0xF4D35E));
            }
            Kind::Garden => {
                c.fill_circle(cx, cy, (t / 6).max(1), hex(0x5B7F5E));
                c.fill_circle(cx, cy - t / 12, (t / 12).max(1), hex(0x7BA77E));
            }
            _ => {}
        }
        if g.cursor == Some(i) {
            c.rect(px + 1, py + 1, t - 2, t - 2, ACCENT);
        }
    }
    // Puddles where water escapes.
    for &(i, d) in &flow.leaks {
        let (px, py) = (lay.gx + (i % l.w) as i32 * t, lay.gy + (i / l.w) as i32 * t);
        let (x, y) = match d {
            N => (px + t / 2, py),
            S => (px + t / 2, py + t),
            W => (px, py + t / 2),
            _ => (px + t, py + t / 2),
        };
        c.fill_circle(x, y, (t / 6).max(2), mix(WATER, hex(0xFFFFFF), 70));
    }

    c.fill_rect(0, 0, c.width() as i32, lay.header, SURFACE);
    let ty = (lay.header - 8 * ts) / 2;
    let info = format!("Level {}  Moves {}", g.number, l.moves);
    c.text(4 * ts, ty, &info, TEXT, ts);
    for (b, label, x, w) in buttons(c, &lay) {
        let fill = if b == Btn::Next && solved { ACCENT } else { SURFACE2 };
        c.fill_round_rect(x, 2 * ts, w, lay.header - 4 * ts, 3 * ts, fill);
        c.text(x + (w - Canvas::text_width(label, ts)) / 2, ty, label, TEXT, ts);
    }
    let (msg, col) = if solved {
        ("All gardens watered! Tap Next.".to_string(), ACCENT)
    } else {
        (format!("Water all {} gardens. No leaks.", l.gardens()), MUTED)
    };
    let y = (lay.gy + l.h as i32 * t + 3 * ts).min(c.height() as i32 - 9 * ts);
    c.text((c.width() as i32 - Canvas::text_width(&msg, ts)) / 2, y, &msg, col, ts);
}

fn main() {
    let win = match Window::new("Brookbend", 640, 720, gfx::FIXED_SIZE) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("brookbend: cannot open a window: {e}");
            std::process::exit(1);
        }
    };
    let mut canvas = Canvas::new(1, 1);
    let mut game: Option<Game> = None;
    loop {
        let mut timeout = -1;
        let mut dirty = false;
        while let Some((_, ev)) = gfx::poll(timeout) {
            timeout = 0;
            match ev {
                Event::Close => return,
                Event::Resize { width, height } => {
                    let (w, h) = frame_size(width, height);
                    canvas = Canvas::new(w, h);
                    if game.is_none() {
                        let header = 16 * (h as i32 / 280).max(1);
                        game = Some(Game::new(1, w as i32, h as i32 - header));
                    }
                    dirty = true;
                }
                _ => {
                    if let Some(g) = &mut game {
                        dirty |= handle(g, &canvas, ev);
                    }
                }
            }
        }
        if let (Some(g), true) = (&game, dirty) {
            draw(&mut canvas, g);
            let _ = win.present(&canvas);
        }
    }
}

fn press(g: &mut Game, c: &Canvas, b: Btn) {
    match b {
        Btn::Reset => g.level = g.start.clone(),
        Btn::Next => {
            let lay = layout(c, &g.level);
            *g = Game::new(g.number + 1, c.width() as i32, c.height() as i32 - lay.header);
        }
    }
}

/// Returns whether the game changed (and needs a redraw).
fn handle(g: &mut Game, c: &Canvas, ev: Event) -> bool {
    let lay = layout(c, &g.level);
    let (w, h) = (g.level.w as i32, g.level.h as i32);
    match ev {
        Event::PointerDown { x, y, button, .. } => {
            if y < lay.header {
                let hit = buttons(c, &lay).into_iter().find(|b| x >= b.2 && x < b.2 + b.3);
                let Some((b, ..)) = hit else { return false };
                press(g, c, b);
                return true;
            }
            let (tx, ty) = ((x - lay.gx).div_euclid(lay.tile), (y - lay.gy).div_euclid(lay.tile));
            if (0..w).contains(&tx) && (0..h).contains(&ty) && !g.level.solved() {
                g.cursor = None;
                g.level.rotate((ty * w + tx) as usize, button != 3);
                return true;
            }
            false
        }
        Event::KeyDown { key: k, .. } => {
            let cur = g.cursor.unwrap_or(0) as i32;
            let (cx, cy) = (cur % w, cur / w);
            let moved = match k {
                key::LEFT => Some((cx - 1, cy)),
                key::RIGHT => Some((cx + 1, cy)),
                key::UP => Some((cx, cy - 1)),
                key::DOWN => Some((cx, cy + 1)),
                _ => None,
            };
            if let Some((nx, ny)) = moved {
                g.cursor = Some((ny.clamp(0, h - 1) * w + nx.clamp(0, w - 1)) as usize);
                return true;
            }
            match k {
                key::SPACE | key::ENTER | key::BACKSPACE | key::Z if !g.level.solved() => {
                    let i = *g.cursor.get_or_insert(0);
                    g.level.rotate(i, !matches!(k, key::BACKSPACE | key::Z));
                }
                key::R => press(g, c, Btn::Reset),
                key::N => press(g, c, Btn::Next),
                _ => return false,
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_fit_the_screen_shape() {
        let portrait = Game::new(1, 270, 540);
        assert_eq!((portrait.level.w, portrait.level.h), (4, 8));
        let landscape = Game::new(9, 800, 560);
        assert_eq!(landscape.level.h, 8);
        assert!(landscape.level.w > 8 && landscape.level.w <= 12);
        assert_eq!(frame_size(1080, 2340), (270, 585));
        assert_eq!(frame_size(640, 480), (640, 480));
        let c = Canvas::new(270, 585);
        let mut canvas = c.clone();
        draw(&mut canvas, &portrait);
        assert_ne!(canvas, c);
    }

    #[test]
    fn only_changes_need_a_redraw() {
        let c = Canvas::new(270, 585);
        let mut g = Game::new(1, 270, 585 - 16);
        let hover = Event::PointerMove { x: 100, y: 300, button: 0, pointer: 0 };
        assert!(!handle(&mut g, &c, hover));
        assert!(!handle(&mut g, &c, Event::FocusIn));
        assert!(!handle(&mut g, &c, Event::KeyDown { key: key::A, mods: 0 }));
        assert!(handle(&mut g, &c, Event::KeyDown { key: key::RIGHT, mods: 0 }));
        let lay = layout(&c, &g.level);
        let (x, y) = (lay.gx + lay.tile / 2, lay.gy + lay.tile / 2);
        assert!(handle(&mut g, &c, Event::PointerDown { x, y, button: 1, pointer: 1 }));
        assert!(!handle(&mut g, &c, Event::PointerDown { x: 0, y: lay.gy - 1, button: 1, pointer: 1 }));
    }
}
