//! Hue Keeper rules (no I/O, so they are tested on the host).
//!
//! A lantern burns at the bottom of a single falling lane. Its flame has one
//! of three hues; one tap moves it to the next hue. Sparks of random hue fall
//! towards it. A spark of the flame's hue feeds the light (points, streak
//! bonus); any other hue chokes it. The light also fades slowly, so the
//! lantern needs feeding. When the light is out, the game ends. Sparks speed
//! up, and later some arrive as close pairs.

pub const HUES: u8 = 3;
/// Height of the lantern's flame, as a fraction of the screen (0 = top).
pub const LANTERN_Y: f32 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spark {
    pub y: f32,
    pub hue: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Caught,
    Choked,
}

pub struct Game {
    pub hue: u8,
    /// Oldest (lowest) first.
    pub sparks: Vec<Spark>,
    /// The lantern's light, 0..=1. At 0 the game is over.
    pub light: f32,
    pub score: u32,
    pub streak: u32,
    pub time: f32,
    pub over: bool,
    next_spawn: f32,
    pair_pending: bool,
    last_hue: u8,
    rng: u32,
}

impl Game {
    pub fn new(seed: u32) -> Game {
        Game {
            hue: 0,
            sparks: Vec::new(),
            light: 0.6,
            score: 0,
            streak: 0,
            time: 0.0,
            over: false,
            next_spawn: 0.8,
            pair_pending: false,
            last_hue: 0,
            rng: seed | 1,
        }
    }

    fn rand(&mut self) -> u32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    fn randf(&mut self) -> f32 {
        (self.rand() >> 8) as f32 / (1u32 << 24) as f32
    }

    /// One tap: the flame moves to the next hue.
    pub fn tap(&mut self) {
        if !self.over {
            self.hue = (self.hue + 1) % HUES;
        }
    }

    /// Fall speed in screen heights per second.
    pub fn speed(&self) -> f32 {
        0.30 + 0.012 * self.time.min(50.0)
    }

    /// Advance by `dt` seconds; returns what happened to sparks that arrived.
    pub fn step(&mut self, dt: f32) -> Vec<Outcome> {
        let mut out = Vec::new();
        if self.over {
            return out;
        }
        let dt = dt.clamp(0.0, 0.1);
        self.time += dt;
        let v = self.speed();
        for s in &mut self.sparks {
            s.y += v * dt;
        }
        while self.sparks.first().is_some_and(|s| s.y >= LANTERN_Y) {
            let s = self.sparks.remove(0);
            if s.hue == self.hue {
                self.streak += 1;
                self.score += 1 + self.streak / 5;
                self.light = (self.light + 0.08).min(1.0);
                out.push(Outcome::Caught);
            } else {
                self.streak = 0;
                self.light -= 0.3;
                out.push(Outcome::Choked);
            }
        }
        self.light -= 0.015 * dt;
        if self.light <= 0.0 {
            self.light = 0.0;
            self.over = true;
        }
        self.next_spawn -= dt;
        if self.next_spawn <= 0.0 {
            self.spawn();
        }
        out
    }

    fn spawn(&mut self) {
        let interval = (1.0 - self.time * 0.012).max(0.42);
        let hue = if self.pair_pending {
            // The second of a pair needs at most one tap.
            (self.last_hue + (self.rand() % 2) as u8) % HUES
        } else {
            (self.rand() % HUES as u32) as u8
        };
        self.sparks.push(Spark { y: -0.05, hue });
        self.last_hue = hue;
        if !self.pair_pending && self.time > 15.0 && self.rand() % 5 == 0 {
            self.pair_pending = true;
            self.next_spawn = 0.22;
        } else {
            self.pair_pending = false;
            self.next_spawn = interval * (0.8 + 0.4 * self.randf());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arriving(g: &mut Game, hue: u8) -> Vec<Outcome> {
        g.sparks = vec![Spark { y: LANTERN_Y - 0.001, hue }];
        g.next_spawn = 10.0;
        g.step(0.05)
    }

    #[test]
    fn tap_cycles_hues() {
        let mut g = Game::new(1);
        let seen: Vec<u8> = (0..4).map(|_| {
            g.tap();
            g.hue
        }).collect();
        assert_eq!(seen, [1, 2, 0, 1]);
    }

    #[test]
    fn matching_feeds_and_mismatch_chokes() {
        let mut g = Game::new(1);
        assert_eq!(arriving(&mut g, 0), [Outcome::Caught]);
        assert_eq!((g.score, g.streak), (1, 1));
        assert!(g.light > 0.6);
        let before = g.light;
        assert_eq!(arriving(&mut g, 2), [Outcome::Choked]);
        assert_eq!(g.streak, 0);
        assert!(g.light < before - 0.29);
        // Two more chokes put the light out.
        arriving(&mut g, 1);
        arriving(&mut g, 1);
        assert!(g.over);
        assert_eq!(arriving(&mut g, 0), []);
        g.tap();
        assert_eq!(g.hue, 0, "no taps after the end");
    }

    #[test]
    fn streak_bonus() {
        let mut g = Game::new(1);
        for _ in 0..10 {
            arriving(&mut g, 0);
        }
        // 1 point each, +1 per 5 of streak: 4x1, then 5x2 (streak 5-9), then 3.
        assert_eq!(g.score, 4 + 5 * 2 + 3);
    }

    #[test]
    fn light_fades_without_sparks() {
        let mut g = Game::new(1);
        for _ in 0..1000 {
            g.sparks.clear();
            g.next_spawn = 10.0;
            g.step(0.1);
        }
        assert!(g.over);
    }

    #[test]
    fn spawning_is_fair_and_deterministic() {
        let run = |seed| {
            let mut g = Game::new(seed);
            g.light = 1.0;
            let mut hues = Vec::new();
            for _ in 0..1200 {
                g.light = 1.0; // keep it alive
                let n = g.sparks.len();
                g.step(1.0 / 30.0);
                if g.sparks.len() > n {
                    hues.push((g.time, g.sparks.last().unwrap().hue));
                }
            }
            hues
        };
        let a = run(42);
        assert_eq!(a, run(42));
        assert!(a.len() > 30);
        assert!(a.iter().all(|&(_, h)| h < HUES));
        // Close pairs never need two taps.
        for w in a.windows(2) {
            if w[1].0 - w[0].0 < 0.3 {
                assert!((w[1].1 + HUES - w[0].1) % HUES <= 1);
            }
        }
    }
}
