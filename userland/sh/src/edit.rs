//! Raw-mode line editing: key decoding, the edit buffer, and redraw output.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Up,
    Down,
    Tab,
    /// Ctrl-C
    Interrupt,
    /// Ctrl-D
    Eof,
    /// Ctrl-U: delete to start of line
    KillStart,
    /// Ctrl-K: delete to end of line
    KillEnd,
    /// Ctrl-W: delete the word before the cursor
    KillWord,
    /// Ctrl-L
    ClearScreen,
    Other,
}

/// Turns terminal input bytes into keys, keeping incomplete sequences.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete key, or None if more bytes are needed.
    pub fn next(&mut self) -> Option<Key> {
        let (key, len) = decode(&self.buf)?;
        self.buf.drain(..len);
        Some(key)
    }
}

fn decode(b: &[u8]) -> Option<(Key, usize)> {
    let k = match *b.first()? {
        0x01 => Key::Home,
        0x02 => Key::Left,
        0x03 => Key::Interrupt,
        0x04 => Key::Eof,
        0x05 => Key::End,
        0x06 => Key::Right,
        0x08 | 0x7F => Key::Backspace,
        0x09 => Key::Tab,
        0x0A | 0x0D => Key::Enter,
        0x0B => Key::KillEnd,
        0x0C => Key::ClearScreen,
        0x0E => Key::Down,
        0x10 => Key::Up,
        0x15 => Key::KillStart,
        0x17 => Key::KillWord,
        0x1B => return escape(b),
        c if c < 0x20 => Key::Other,
        c if c < 0x80 => Key::Char(c as char),
        c => {
            let len = match c {
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF7 => 4,
                _ => return Some((Key::Other, 1)),
            };
            if b.len() < len {
                return None;
            }
            return Some(match std::str::from_utf8(&b[..len]).ok().and_then(|s| s.chars().next()) {
                Some(ch) => (Key::Char(ch), len),
                None => (Key::Other, 1),
            });
        }
    };
    Some((k, 1))
}

/// ESC sequences: CSI (ESC [ params final) and SS3 (ESC O x), Alt-b/f.
fn escape(b: &[u8]) -> Option<(Key, usize)> {
    match *b.get(1)? {
        b'[' => {
            let end = b[2..].iter().position(|&c| (0x40..=0x7E).contains(&c))? + 2;
            let params = std::str::from_utf8(&b[2..end]).unwrap_or("");
            let ctrl = params.ends_with(";5");
            let key = match (b[end], params) {
                (b'A', _) => Key::Up,
                (b'B', _) => Key::Down,
                (b'C', _) if ctrl => Key::WordRight,
                (b'D', _) if ctrl => Key::WordLeft,
                (b'C', _) => Key::Right,
                (b'D', _) => Key::Left,
                (b'H', _) => Key::Home,
                (b'F', _) => Key::End,
                (b'~', "1" | "7") => Key::Home,
                (b'~', "4" | "8") => Key::End,
                (b'~', "3") => Key::Delete,
                _ => Key::Other,
            };
            Some((key, end + 1))
        }
        b'O' => {
            let key = match *b.get(2)? {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                _ => Key::Other,
            };
            Some((key, 3))
        }
        b'b' => Some((Key::WordLeft, 2)),
        b'f' => Some((Key::WordRight, 2)),
        _ => Some((Key::Other, 2)),
    }
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Redraw,
    Submit,
    Interrupt,
    Eof,
    Complete,
    ClearScreen,
}

/// The line being edited, with history navigation.
pub struct Editor {
    pub buf: Vec<char>,
    pub pos: usize,
    hist: usize,
    saved: Vec<char>,
}

impl Editor {
    pub fn new(history_len: usize) -> Editor {
        Editor { buf: Vec::new(), pos: 0, hist: history_len, saved: Vec::new() }
    }

    pub fn line(&self) -> String {
        self.buf.iter().collect()
    }

    pub fn insert(&mut self, s: &str) {
        for c in s.chars() {
            self.buf.insert(self.pos, c);
            self.pos += 1;
        }
    }

    fn word_start(&self) -> usize {
        let mut p = self.pos;
        while p > 0 && self.buf[p - 1] == ' ' {
            p -= 1;
        }
        while p > 0 && self.buf[p - 1] != ' ' {
            p -= 1;
        }
        p
    }

    fn set(&mut self, line: &[char]) {
        self.buf = line.to_vec();
        self.pos = self.buf.len();
    }

    pub fn key(&mut self, k: Key, history: &[String]) -> Action {
        match k {
            Key::Char(c) => self.insert(&c.to_string()),
            Key::Enter => return Action::Submit,
            Key::Interrupt => return Action::Interrupt,
            Key::Eof if self.buf.is_empty() => return Action::Eof,
            Key::Eof | Key::Delete => {
                if self.pos < self.buf.len() {
                    self.buf.remove(self.pos);
                }
            }
            Key::Backspace => {
                if self.pos > 0 {
                    self.pos -= 1;
                    self.buf.remove(self.pos);
                }
            }
            Key::Left => self.pos = self.pos.saturating_sub(1),
            Key::Right => self.pos = (self.pos + 1).min(self.buf.len()),
            Key::Home => self.pos = 0,
            Key::End => self.pos = self.buf.len(),
            Key::WordLeft => self.pos = self.word_start(),
            Key::WordRight => {
                while self.pos < self.buf.len() && self.buf[self.pos] == ' ' {
                    self.pos += 1;
                }
                while self.pos < self.buf.len() && self.buf[self.pos] != ' ' {
                    self.pos += 1;
                }
            }
            Key::KillStart => {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
            Key::KillEnd => self.buf.truncate(self.pos),
            Key::KillWord => {
                let start = self.word_start();
                self.buf.drain(start..self.pos);
                self.pos = start;
            }
            Key::Up => {
                if self.hist > 0 && self.hist <= history.len() {
                    if self.hist == history.len() {
                        self.saved = self.buf.clone();
                    }
                    self.hist -= 1;
                    let line: Vec<char> = history[self.hist].chars().collect();
                    self.set(&line);
                }
            }
            Key::Down => {
                if self.hist < history.len() {
                    self.hist += 1;
                    let line: Vec<char> = match history.get(self.hist) {
                        Some(h) => h.chars().collect(),
                        None => self.saved.clone(),
                    };
                    self.set(&line);
                }
            }
            Key::Tab => return Action::Complete,
            Key::ClearScreen => return Action::ClearScreen,
            Key::Other => {}
        }
        Action::Redraw
    }
}

/// Visible width of a prompt, skipping ESC [ ... sequences.
pub fn visible_width(s: &str) -> usize {
    let mut w = 0;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
        } else if c >= ' ' {
            w += 1;
        }
    }
    w
}

/// Terminal output that redraws prompt + line with the cursor at `pos`, given
/// that the cursor is currently `row` lines below the prompt's first line.
/// Returns the output and the cursor's new row.
pub fn render(prompt: &str, buf: &[char], pos: usize, cols: usize, row: usize) -> (String, usize) {
    let cols = cols.max(2);
    let pw = visible_width(prompt);
    let mut out = String::new();
    if row > 0 {
        out.push_str(&format!("\x1b[{row}A"));
    }
    out.push('\r');
    out.push_str(prompt);
    out.extend(buf.iter());
    out.push_str("\x1b[J");
    let total = pw + buf.len();
    // At an exact multiple of the width the terminal waits to wrap: force it.
    if total > 0 && total % cols == 0 {
        out.push_str("\r\n");
    }
    let end_row = total / cols;
    let target = pw + pos;
    let (trow, tcol) = (target / cols, target % cols);
    if end_row > trow {
        out.push_str(&format!("\x1b[{}A", end_row - trow));
    }
    out.push('\r');
    if tcol > 0 {
        out.push_str(&format!("\x1b[{tcol}C"));
    }
    (out, trow)
}

/// The longest common prefix of `items`.
pub fn common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else { return String::new() };
    let mut len = first.len();
    for s in &items[1..] {
        len = first.bytes().zip(s.bytes()).take(len).take_while(|(a, b)| a == b).count();
    }
    while !first.is_char_boundary(len) {
        len -= 1;
    }
    first[..len].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let mut d = Decoder::default();
        d.push(bytes);
        std::iter::from_fn(|| d.next()).collect()
    }

    #[test]
    fn decodes_keys() {
        assert_eq!(keys(b"a\x1b[A\x1b[3~\x7f\r"), [Key::Char('a'), Key::Up, Key::Delete, Key::Backspace, Key::Enter]);
        assert_eq!(keys(b"\x1bOH\x1b[F\x1b[1;5C\x03\t"), [Key::Home, Key::End, Key::WordRight, Key::Interrupt, Key::Tab]);
        assert_eq!(keys("é".as_bytes()), [Key::Char('é')]);
        // Incomplete sequences wait for more bytes.
        let mut d = Decoder::default();
        d.push(b"\x1b[");
        assert_eq!(d.next(), None);
        d.push(b"D");
        assert_eq!(d.next(), Some(Key::Left));
        d.push(&"€".as_bytes()[..2]);
        assert_eq!(d.next(), None);
        d.push(&"€".as_bytes()[2..]);
        assert_eq!(d.next(), Some(Key::Char('€')));
    }

    #[test]
    fn editing() {
        let h: Vec<String> = vec![];
        let mut e = Editor::new(0);
        for k in keys(b"helo\x1b[Dl\x01X\x05!") {
            e.key(k, &h);
        }
        assert_eq!(e.line(), "Xhello!");
        e.key(Key::KillWord, &h);
        assert_eq!(e.line(), "");
        e.insert("ls -l /tmp");
        e.key(Key::KillWord, &h);
        assert_eq!(e.line(), "ls -l ");
        e.key(Key::Home, &h);
        e.key(Key::Delete, &h);
        e.key(Key::WordRight, &h);
        assert_eq!((e.line().as_str(), e.pos), ("s -l ", 1));
        e.key(Key::KillEnd, &h);
        assert_eq!(e.line(), "s");
        assert_eq!(e.key(Key::Eof, &h), Action::Redraw);
        e.key(Key::KillStart, &h);
        assert_eq!(e.key(Key::Eof, &h), Action::Eof);
    }

    #[test]
    fn history() {
        let h: Vec<String> = vec!["one".into(), "two".into()];
        let mut e = Editor::new(h.len());
        e.insert("dra");
        e.key(Key::Up, &h);
        assert_eq!(e.line(), "two");
        e.key(Key::Up, &h);
        e.key(Key::Up, &h);
        assert_eq!(e.line(), "one");
        e.key(Key::Down, &h);
        e.key(Key::Down, &h);
        assert_eq!(e.line(), "dra");
        e.key(Key::Down, &h);
        assert_eq!(e.line(), "dra");
    }

    #[test]
    fn rendering() {
        assert_eq!(visible_width("\x1b[1;32mu@h\x1b[0m:~$ "), 7);
        let b: Vec<char> = "abc".chars().collect();
        let (out, row) = render("$ ", &b, 1, 80, 0);
        assert_eq!(out, "\r$ abc\x1b[J\r\x1b[3C");
        assert_eq!(row, 0);
        // Wrapped: 2 + 9 = 11 chars on 5 columns, cursor at end -> row 2.
        let b: Vec<char> = "123456789".chars().collect();
        let (out, row) = render("$ ", &b, 9, 5, 1);
        assert_eq!(out, "\x1b[1A\r$ 123456789\x1b[J\r\x1b[1C");
        assert_eq!(row, 2);
        // Exactly filling the width forces the wrap.
        let b: Vec<char> = "abc".chars().collect();
        let (out, row) = render("$ ", &b, 3, 5, 0);
        assert_eq!(out, "\r$ abc\x1b[J\r\n\r");
        assert_eq!(row, 1);
        assert_eq!(common_prefix(&["foobar".into(), "foobaz".into(), "fooq".into()]), "foo");
        assert_eq!(common_prefix(&["é1".into(), "é2".into()]), "é");
    }
}
