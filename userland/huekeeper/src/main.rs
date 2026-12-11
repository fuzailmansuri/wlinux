//! Hue Keeper: a one-touch arcade game (rules in game.rs). Tap anywhere (or
//! press Space) to change the lantern flame's hue and catch matching sparks.

mod game;

use game::{Game, HUES, LANTERN_Y, Outcome};
use lnx::draw::{Canvas, Color, hex, mix, rgb};
use lnx::gfx::{self, Event, Window, key};
use std::time::Instant;

const HUE_COLOURS: [Color; HUES as usize] = [hex(0x4FB3A9), hex(0xF2A541), hex(0xE06C75)];
const SKY_TOP: Color = hex(0x101218);
const SKY_LOW: Color = hex(0x1F2230);
const TEXT: Color = hex(0xE8EAF0);
const MUTED: Color = hex(0x9AA0AE);

#[derive(PartialEq)]
enum State {
    Title,
    Playing,
    Paused,
    Over,
}

struct Fx {
    /// Seconds left of the catch ring / choke flash.
    caught: f32,
    choked: f32,
}

/// Frame size for a window: about 360 px tall, scaled up by the compositor.
fn frame_size(w: u32, h: u32) -> (u32, u32) {
    let k = ((h + 180) / 360).max(1);
    ((w / k).max(1), (h / k).max(1))
}

fn draw(c: &mut Canvas, g: &Game, state: &State, fx: &Fx, best: u32) {
    let (w, h) = (c.width() as i32, c.height() as i32);
    let u = h as f32 / 100.0;
    let ts = (h / 240).max(1);
    for y in 0..h {
        c.fill_rect(0, y, w, 1, mix(SKY_TOP, SKY_LOW, (y * 255 / h.max(1)) as u8));
    }
    // A few fixed stars.
    let mut s = 0x9E37_79B9u32;
    for _ in 0..40 {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let (x, y) = ((s >> 8) as i32 % w.max(1), (s >> 20) as i32 % (h * 3 / 4).max(1));
        c.set(x, y, hex(0x3A3F50));
    }
    let cx = w / 2;
    c.fill_rect(cx, 0, 1, (LANTERN_Y * h as f32) as i32, hex(0x262A36));

    for sp in &g.sparks {
        let y = (sp.y * h as f32) as i32;
        let col = HUE_COLOURS[sp.hue as usize];
        let r = (2.4 * u) as i32;
        c.fill_circle(cx, y, r + (u as i32).max(1), mix(SKY_LOW, col, 80));
        c.fill_circle(cx, y, r, col);
        c.fill_circle(cx - r / 3, y - r / 3, (r / 3).max(1), mix(col, rgb(255, 255, 255), 160));
    }

    // The lantern: glow, body, flame.
    let ly = (LANTERN_Y * h as f32) as i32;
    let flame = HUE_COLOURS[g.hue as usize];
    let glow_r = ((4.0 + 10.0 * g.light) * u) as i32;
    c.fill_circle(cx, ly, glow_r, mix(SKY_LOW, flame, (40.0 + 60.0 * g.light) as u8));
    if fx.caught > 0.0 {
        let r = glow_r + ((0.3 - fx.caught) * 40.0 * u) as i32;
        c.ring(cx, ly, r, (u as i32).max(1), mix(SKY_LOW, flame, 200));
    }
    let (bw, bh) = ((9.0 * u) as i32, (13.0 * u) as i32);
    c.fill_round_rect(cx - bw / 2, ly - bh / 3, bw, bh, (2.0 * u) as i32, hex(0x2A2E38));
    c.fill_rect(cx - bw / 2 - (u as i32), ly - bh / 3, bw + 2 * u as i32, (u as i32).max(1), hex(0x4A4F5E));
    let fr = (3.0 * u) as i32;
    let fcol = if fx.choked > 0.0 { mix(flame, hex(0x15171C), 150) } else { flame };
    c.fill_circle(cx, ly, fr, fcol);
    c.fill_circle(cx, ly + fr / 3, (fr / 2).max(1), mix(fcol, rgb(255, 255, 255), 170));
    // Which hue comes next on a tap: three dots under the lantern.
    for k in 0..HUES {
        let x = cx + (k as i32 - 1) * (4.0 * u) as i32;
        let r = if k == g.hue { (1.4 * u) as i32 } else { (0.8 * u) as i32 };
        c.fill_circle(x, ly + bh, r.max(1), HUE_COLOURS[k as usize]);
    }

    // Light meter and score.
    let mw = w - 4 * ts;
    c.fill_rect(2 * ts, 2 * ts, mw, 3 * ts, hex(0x2A2E38));
    c.fill_rect(2 * ts, 2 * ts, (mw as f32 * g.light) as i32, 3 * ts, mix(hex(0xF2A541), flame, 128));
    c.text(2 * ts, 8 * ts, &g.score.to_string(), TEXT, ts * 2);
    if g.streak >= 5 {
        let t = format!("x{}", 1 + g.streak / 5);
        c.text(w - Canvas::text_width(&t, ts) - 2 * ts, 8 * ts, &t, HUE_COLOURS[1], ts);
    }

    let centered = |c: &mut Canvas, y: i32, s: &str, col: Color, sc: i32| {
        c.text((w - Canvas::text_width(s, sc)) / 2, y, s, col, sc);
    };
    match state {
        State::Title => {
            centered(c, h / 5, "HUE KEEPER", TEXT, ts * 2);
            centered(c, h / 5 + 22 * ts, "Tap to change the flame.", MUTED, ts);
            centered(c, h / 5 + 34 * ts, "Catch sparks of its colour,", MUTED, ts);
            centered(c, h / 5 + 46 * ts, "dodge the rest.", MUTED, ts);
            centered(c, h / 2, "Tap to start", TEXT, ts);
        }
        State::Paused => centered(c, h / 3, "Paused - tap to go on", TEXT, ts),
        State::Over => {
            centered(c, h / 4, "The light went out", TEXT, ts);
            centered(c, h / 4 + 14 * ts, &format!("Score {}   Best {}", g.score, best), MUTED, ts);
            centered(c, h / 2, "Tap to play again", TEXT, ts);
        }
        State::Playing => {}
    }
}

fn main() {
    let win = match Window::new("Hue Keeper", 480, 800, gfx::FIXED_SIZE) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("huekeeper: cannot open a window: {e}");
            std::process::exit(1);
        }
    };
    let seed = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(7, |d| d.subsec_nanos());
    let mut game = Game::new(seed());
    let mut state = State::Title;
    let mut fx = Fx { caught: 0.0, choked: 0.0 };
    let mut best = 0;
    let mut canvas = Canvas::new(1, 1);
    let mut sized = false;
    let mut last = Instant::now();
    loop {
        let mut timeout = if state == State::Playing { 16 } else { -1 };
        let mut tapped = false;
        while let Some((_, ev)) = gfx::poll(timeout) {
            timeout = 0;
            match ev {
                Event::Close => return,
                Event::Resize { width, height } => {
                    let (w, h) = frame_size(width, height);
                    canvas = Canvas::new(w, h);
                    sized = true;
                }
                Event::PointerDown { .. } => tapped = true,
                Event::KeyDown { key: k, .. } if matches!(k, key::SPACE | key::ENTER | key::UP) => tapped = true,
                Event::KeyDown { key: key::ESC | key::P, .. } | Event::FocusOut if state == State::Playing => {
                    state = State::Paused
                }
                _ => {}
            }
        }
        let now = Instant::now();
        let dt = (now - last).as_secs_f32();
        last = now;
        if tapped {
            match state {
                State::Playing => game.tap(),
                State::Paused => state = State::Playing,
                State::Title => state = State::Playing,
                State::Over => {
                    game = Game::new(seed());
                    state = State::Playing;
                }
            }
        }
        if state == State::Playing {
            for o in game.step(dt) {
                match o {
                    Outcome::Caught => fx.caught = 0.3,
                    Outcome::Choked => fx.choked = 0.3,
                }
            }
            fx.caught = (fx.caught - dt).max(0.0);
            fx.choked = (fx.choked - dt).max(0.0);
            if game.over {
                best = best.max(game.score);
                state = State::Over;
            }
        }
        if sized {
            draw(&mut canvas, &game, &state, &fx, best);
            let _ = win.present(&canvas);
        }
    }
}
