//! Built-in 8x16 bitmap font: Spleen 8x16 2.3.0 by Frederic Cambus,
//! BSD 2-Clause (see `font/LICENSE-spleen`). Converted from its BDF into
//! records of (u32 little-endian code point, 16 row bytes, MSB = leftmost
//! pixel), sorted by code point. Covers Latin-1, box drawing and blocks.

pub const W: i32 = 8;
pub const H: i32 = 16;

static DATA: &[u8] = include_bytes!("font/spleen-8x16.bin");

fn find(c: u32) -> Option<&'static [u8]> {
    let (recs, _) = DATA.as_chunks::<20>();
    let i = recs
        .binary_search_by_key(&c, |r| u32::from_le_bytes([r[0], r[1], r[2], r[3]]))
        .ok()?;
    Some(&recs[i][4..])
}

/// The 16 rows of `c`'s glyph; a hollow box for characters the font lacks.
pub fn glyph(c: char) -> &'static [u8] {
    let c = match c {
        '\t' => ' ',  // what the terminal keeps in a tab's first cell
        '⇒' => '→', // Alpine's prompt
        '▽' => '▼', // htop
        c => c,
    };
    find(c as u32).or_else(|| find(0x25A1)).unwrap_or(&[0; 16])
}
