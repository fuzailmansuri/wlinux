//! Brookbend rules (no I/O, tested on the host).
//!
//! A grid of channel tiles. Water rises at the spring and runs through every
//! pair of channel openings that face each other. Rotate tiles so that every
//! garden is watered and no water leaks: a watered tile must not open onto
//! the border, a stone, or a tile that does not open back. Some channels are
//! decoys that belong to no route and must simply stay dry.

/// Opening bits.
pub const N: u8 = 1;
pub const E: u8 = 2;
pub const S: u8 = 4;
pub const W: u8 = 8;
pub const DIRS: [u8; 4] = [N, E, S, W];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Channel,
    Spring,
    Garden,
    Stone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub kind: Kind,
    pub mask: u8,
}

pub fn rotate_mask(m: u8, clockwise: bool) -> u8 {
    if clockwise { ((m << 1) | (m >> 3)) & 15 } else { ((m >> 1) | (m << 3)) & 15 }
}

fn opposite(d: u8) -> u8 {
    rotate_mask(rotate_mask(d, true), true)
}

#[derive(Clone, Debug)]
pub struct Level {
    pub w: usize,
    pub h: usize,
    pub tiles: Vec<Tile>,
    /// Masks of the generated solution (one of possibly several).
    pub solution: Vec<u8>,
    pub moves: u32,
}

/// Which tiles are wet and which (tile, opening) pairs leak.
pub struct Flow {
    pub wet: Vec<bool>,
    pub leaks: Vec<(usize, u8)>,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

impl Level {
    pub fn neighbour(&self, i: usize, d: u8) -> Option<usize> {
        let (x, y) = (i % self.w, i / self.w);
        match d {
            N if y > 0 => Some(i - self.w),
            S if y + 1 < self.h => Some(i + self.w),
            W if x > 0 => Some(i - 1),
            E if x + 1 < self.w => Some(i + 1),
            _ => None,
        }
    }

    /// A random puzzle: stones, a spring, a tree of channels from the spring
    /// covering most cells (its leaves are gardens), decoys elsewhere, then
    /// every tile turned at random.
    pub fn generate(seed: u64, w: usize, h: usize) -> Level {
        let (w, h) = (w.max(2), h.max(2));
        let mut rng = Rng(seed);
        let n = w * h;
        let empty = Tile { kind: Kind::Channel, mask: 0 };
        let mut lvl = Level { w, h, tiles: vec![empty; n], solution: vec![0; n], moves: 0 };
        let spring = rng.below(n);
        for i in 0..n {
            if i != spring && rng.below(10) == 0 {
                lvl.tiles[i].kind = Kind::Stone;
            }
        }
        let open = lvl.tiles.iter().filter(|t| t.kind != Kind::Stone).count();
        let target = (open * (65 + rng.below(16)) / 100).max(2);
        // Randomised Prim: grow the tree one edge at a time.
        let mut in_tree = vec![false; n];
        in_tree[spring] = true;
        let mut size = 1;
        let mut frontier: Vec<(usize, u8)> = DIRS.iter().map(|&d| (spring, d)).collect();
        while size < target && !frontier.is_empty() {
            let (from, d) = frontier.swap_remove(rng.below(frontier.len()));
            let Some(to) = lvl.neighbour(from, d) else { continue };
            if in_tree[to] || lvl.tiles[to].kind == Kind::Stone {
                continue;
            }
            in_tree[to] = true;
            size += 1;
            lvl.solution[from] |= d;
            lvl.solution[to] |= opposite(d);
            frontier.extend(DIRS.iter().map(|&d| (to, d)));
        }
        if size < 2 {
            // Walled in by stones: clear them and try again.
            return Level::generate(seed.wrapping_add(1), w, h);
        }
        for i in 0..n {
            let t = &mut lvl.tiles[i];
            if t.kind == Kind::Stone {
                continue;
            }
            if i == spring {
                t.kind = Kind::Spring;
            } else if in_tree[i] && lvl.solution[i].count_ones() == 1 {
                t.kind = Kind::Garden;
            } else if !in_tree[i] {
                // A decoy: a straight, a corner or a dead end.
                lvl.solution[i] = [N | S, N | E, N, E | W, S | W][rng.below(5)];
            }
            t.mask = lvl.solution[i];
            for _ in 0..rng.below(4) {
                t.mask = rotate_mask(t.mask, true);
            }
        }
        if lvl.solved() {
            // Make sure there is something to do: turning any route tile
            // cuts water off from some garden.
            let turnable = (0..n).find(|&i| {
                let m = lvl.tiles[i].mask;
                in_tree[i] && rotate_mask(m, true) != m
            });
            if let Some(i) = turnable {
                lvl.tiles[i].mask = rotate_mask(lvl.tiles[i].mask, true);
            }
        }
        lvl
    }

    /// Turn a tile a quarter; stones do not turn. Returns whether it turned.
    pub fn rotate(&mut self, i: usize, clockwise: bool) -> bool {
        match self.tiles.get_mut(i) {
            Some(t) if t.kind != Kind::Stone => {
                t.mask = rotate_mask(t.mask, clockwise);
                self.moves += 1;
                true
            }
            _ => false,
        }
    }

    pub fn flow(&self) -> Flow {
        let mut wet = vec![false; self.tiles.len()];
        let mut leaks = Vec::new();
        let mut todo: Vec<usize> = self.tiles.iter().position(|t| t.kind == Kind::Spring).into_iter().collect();
        for &s in &todo {
            wet[s] = true;
        }
        while let Some(i) = todo.pop() {
            for d in DIRS {
                if self.tiles[i].mask & d == 0 {
                    continue;
                }
                match self.neighbour(i, d) {
                    Some(j) if self.tiles[j].kind != Kind::Stone && self.tiles[j].mask & opposite(d) != 0 => {
                        if !wet[j] {
                            wet[j] = true;
                            todo.push(j);
                        }
                    }
                    _ => leaks.push((i, d)),
                }
            }
        }
        Flow { wet, leaks }
    }

    pub fn solved(&self) -> bool {
        let f = self.flow();
        f.leaks.is_empty() && self.tiles.iter().zip(&f.wet).all(|(t, &wet)| t.kind != Kind::Garden || wet)
    }

    pub fn gardens(&self) -> usize {
        self.tiles.iter().filter(|t| t.kind == Kind::Garden).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation() {
        assert_eq!(rotate_mask(N, true), E);
        assert_eq!(rotate_mask(W, true), N);
        assert_eq!(rotate_mask(N | E, false), W | N);
        assert_eq!(opposite(E), W);
        for m in 0..16 {
            let mut r = m;
            for _ in 0..4 {
                r = rotate_mask(r, true);
            }
            assert_eq!(r, m);
            assert_eq!(rotate_mask(rotate_mask(m, true), false), m);
        }
    }

    #[test]
    fn flow_and_leaks() {
        let t = |kind, mask| Tile { kind, mask };
        let mut l = Level {
            w: 3,
            h: 1,
            tiles: vec![t(Kind::Spring, E), t(Kind::Channel, E | W), t(Kind::Garden, W)],
            solution: vec![0; 3],
            moves: 0,
        };
        assert!(l.solved());
        assert!(l.rotate(2, true));
        let f = l.flow();
        assert_eq!(f.wet, [true, true, false]);
        assert_eq!(f.leaks, [(1, E)]);
        assert!(!l.solved());
        // Opening onto the border leaks too.
        l.tiles[0].mask = E | N;
        l.tiles[2].mask = W;
        assert_eq!(l.flow().leaks, [(0, N)]);
        assert_eq!(l.moves, 1);
        l.tiles[1].kind = Kind::Stone;
        assert!(!l.rotate(1, true));
    }

    #[test]
    fn generated_levels_are_solvable_puzzles() {
        for seed in 0..200u64 {
            let (w, h) = (3 + (seed % 6) as usize, 3 + (seed % 7) as usize);
            let l = Level::generate(seed, w, h);
            assert_eq!(l.tiles.len(), w * h);
            assert_eq!(l.tiles.iter().filter(|t| t.kind == Kind::Spring).count(), 1);
            assert!(l.gardens() >= 1, "seed {seed}");
            assert!(!l.solved(), "seed {seed} starts solved");
            let mut sol = l.clone();
            for (t, &m) in sol.tiles.iter_mut().zip(&l.solution) {
                t.mask = m;
            }
            assert!(sol.solved(), "seed {seed} solution fails");
            // Every tile is a rotation of its solution.
            for (t, &m) in l.tiles.iter().zip(&l.solution) {
                assert!((0..4).any(|k| (0..k).fold(m, |a, _| rotate_mask(a, true)) == t.mask));
            }
        }
        let a = Level::generate(9, 5, 6);
        let b = Level::generate(9, 5, 6);
        assert_eq!(a.tiles, b.tiles);
    }
}
