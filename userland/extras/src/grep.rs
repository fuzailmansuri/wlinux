//! grep: print lines matching a pattern (regex crate). Default syntax is POSIX
//! basic regular expressions (translated), -E extended, -F fixed strings.

use regex::bytes::{Regex, RegexBuilder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

const USAGE: &str = "Usage: grep [-EFGivwxcLlnoqsrRhH] [-e PATTERN]... [PATTERN] [FILE]...";

#[derive(Default)]
struct Opts {
    extended: bool,
    fixed: bool,
    ignore_case: bool,
    invert: bool,
    word: bool,
    line: bool,
    count: bool,
    files_with: bool,
    files_without: bool,
    line_number: bool,
    only_matching: bool,
    quiet: bool,
    no_messages: bool,
    recursive: bool,
    with_name: Option<bool>,
}

pub fn main(args: &[String]) -> i32 {
    let mut o = Opts::default();
    let mut patterns: Vec<String> = Vec::new();
    let mut operands: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if a == "--" {
            operands.extend(args[i..].iter().cloned());
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (key, val) = long.split_once('=').map_or((long, None), |(k, v)| (k, Some(v)));
            match key {
                "extended-regexp" => o.extended = true,
                "fixed-strings" => o.fixed = true,
                "basic-regexp" => o.extended = false,
                "ignore-case" => o.ignore_case = true,
                "invert-match" => o.invert = true,
                "word-regexp" => o.word = true,
                "line-regexp" => o.line = true,
                "count" => o.count = true,
                "files-with-matches" => o.files_with = true,
                "files-without-match" => o.files_without = true,
                "line-number" => o.line_number = true,
                "only-matching" => o.only_matching = true,
                "quiet" | "silent" => o.quiet = true,
                "no-messages" => o.no_messages = true,
                "recursive" | "dereference-recursive" => o.recursive = true,
                "with-filename" => o.with_name = Some(true),
                "no-filename" => o.with_name = Some(false),
                "regexp" => match val.map(str::to_string).or_else(|| args.get(i).cloned()) {
                    Some(p) => {
                        if val.is_none() {
                            i += 1;
                        }
                        patterns.push(p);
                    }
                    None => return usage("option '--regexp' requires an argument"),
                },
                "help" => {
                    println!("{USAGE}");
                    return 0;
                }
                _ => return usage(&format!("unrecognized option '--{key}'")),
            }
            continue;
        }
        if a.len() < 2 || !a.starts_with('-') {
            operands.push(a.clone());
            continue;
        }
        let flags: Vec<char> = a[1..].chars().collect();
        for (k, &c) in flags.iter().enumerate() {
            match c {
                'E' => o.extended = true,
                'F' => o.fixed = true,
                'G' => o.extended = false,
                'i' | 'y' => o.ignore_case = true,
                'v' => o.invert = true,
                'w' => o.word = true,
                'x' => o.line = true,
                'c' => o.count = true,
                'l' => o.files_with = true,
                'L' => o.files_without = true,
                'n' => o.line_number = true,
                'o' => o.only_matching = true,
                'q' => o.quiet = true,
                's' => o.no_messages = true,
                'r' | 'R' => o.recursive = true,
                'H' => o.with_name = Some(true),
                'h' => o.with_name = Some(false),
                'e' => {
                    let rest: String = flags[k + 1..].iter().collect();
                    if !rest.is_empty() {
                        patterns.push(rest);
                    } else if let Some(p) = args.get(i) {
                        patterns.push(p.clone());
                        i += 1;
                    } else {
                        return usage("option requires an argument -- 'e'");
                    }
                    break;
                }
                _ => return usage(&format!("invalid option -- '{c}'")),
            }
        }
    }
    if patterns.is_empty() {
        if operands.is_empty() {
            return usage("no pattern given");
        }
        patterns.push(operands.remove(0));
    }
    let re = match build_regex(&patterns, &o) {
        Ok(re) => re,
        Err(e) => {
            eprintln!("grep: {e}");
            return 2;
        }
    };
    if operands.is_empty() {
        operands.push(if o.recursive { ".".into() } else { "-".into() });
    }
    let show_name = o.with_name.unwrap_or(operands.len() > 1 || o.recursive);
    let mut g = Grep { o, re, show_name, out: io::BufWriter::new(io::stdout().lock()), matched: false, error: false };
    for f in &operands {
        if g.file(f).is_err() {
            break; // stdout closed
        }
        if g.matched && g.o.quiet {
            break;
        }
    }
    let _ = g.out.flush();
    if g.matched && (g.o.quiet || !g.error) {
        0
    } else if g.error {
        2
    } else {
        1
    }
}

fn usage(msg: &str) -> i32 {
    eprintln!("grep: {msg}\n{USAGE}");
    2
}

fn build_regex(patterns: &[String], o: &Opts) -> Result<Regex, regex::Error> {
    let alts: Vec<String> = patterns
        .iter()
        .flat_map(|p| p.split('\n'))
        .map(|p| {
            let p = if o.fixed {
                regex::escape(p)
            } else if o.extended {
                p.to_string()
            } else {
                bre_to_ere(p)
            };
            if o.line {
                format!("^(?:{p})$")
            } else if o.word {
                format!(r"\b(?:{p})\b")
            } else {
                format!("(?:{p})")
            }
        })
        .collect();
    RegexBuilder::new(&alts.join("|")).case_insensitive(o.ignore_case).build()
}

/// POSIX basic regex to the regex crate's syntax: in a BRE, `\( \) \| \{ \}
/// \+ \?` are operators and the bare characters are literals; a leading `*`
/// is literal; bracket expressions have no escapes.
pub fn bre_to_ere(p: &str) -> String {
    let chars: Vec<char> = p.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\\' => match chars.get(i) {
                Some(&n) => {
                    i += 1;
                    if "(){}|+?".contains(n) {
                        out.push(n);
                    } else {
                        out.push('\\');
                        out.push(n);
                    }
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '{' | '}' | '|' | '+' | '?' => {
                out.push('\\');
                out.push(c);
            }
            '*' if out.is_empty() || out == "^" || out.ends_with('(') || out.ends_with('|') => out.push_str("\\*"),
            '[' => i = bracket(&chars, i, &mut out),
            _ => out.push(c),
        }
    }
    out
}

/// Copy a POSIX bracket expression starting after `[`, escaping what the regex
/// crate would treat specially inside a class. Returns the index after `]`.
fn bracket(chars: &[char], mut i: usize, out: &mut String) -> usize {
    out.push('[');
    if chars.get(i) == Some(&'^') {
        out.push('^');
        i += 1;
    }
    let first = i;
    while i < chars.len() {
        let c = chars[i];
        if c == ']' && i > first {
            out.push(']');
            return i + 1;
        }
        if c == '[' && matches!(chars.get(i + 1), Some(':' | '.' | '=')) {
            // [:alpha:] etc.: copy through the closing ":]"
            let end = chars[i + 2..].windows(2).position(|w| w[1] == ']' && w[0] == chars[i + 1]);
            if let Some(e) = end {
                out.extend(&chars[i..i + 2 + e + 2]);
                i += 2 + e + 2;
                continue;
            }
        }
        if "\\[]&~".contains(c) {
            out.push('\\');
        }
        out.push(c);
        i += 1;
    }
    // Unclosed: the regex crate reports the error.
    i
}

struct Grep<W: Write> {
    o: Opts,
    re: Regex,
    show_name: bool,
    out: W,
    matched: bool,
    error: bool,
}

impl<W: Write> Grep<W> {
    fn warn(&mut self, msg: String) {
        self.error = true;
        if !self.o.no_messages {
            eprintln!("grep: {msg}");
        }
    }

    fn file(&mut self, name: &str) -> io::Result<()> {
        if name == "-" {
            let stdin = io::stdin();
            return self.search(&mut stdin.lock(), "(standard input)");
        }
        let path = Path::new(name);
        if path.is_dir() {
            if !self.o.recursive {
                self.warn(format!("{name}: Is a directory"));
                return Ok(());
            }
            let mut entries: Vec<String> = match std::fs::read_dir(path) {
                Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
                Err(e) => {
                    self.warn(format!("{name}: {e}"));
                    return Ok(());
                }
            };
            entries.sort();
            for e in entries {
                let child = if name.ends_with('/') { format!("{name}{e}") } else { format!("{name}/{e}") };
                let is_link = std::fs::symlink_metadata(&child).map(|m| m.file_type().is_symlink()).unwrap_or(false);
                if !is_link {
                    self.file(&child)?;
                }
                if self.matched && self.o.quiet {
                    break;
                }
            }
            return Ok(());
        }
        match File::open(path) {
            Ok(f) => self.search(&mut BufReader::new(f), name),
            Err(e) => {
                self.warn(format!("{name}: {e}"));
                Ok(())
            }
        }
    }

    fn search(&mut self, r: &mut dyn BufRead, name: &str) -> io::Result<()> {
        let mut line = Vec::new();
        let (mut n, mut count) = (0u64, 0u64);
        let mut binary = false;
        loop {
            line.clear();
            match r.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    self.warn(format!("{name}: {e}"));
                    break;
                }
            }
            n += 1;
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            binary |= line.contains(&0);
            if self.re.is_match(&line) == self.o.invert {
                continue;
            }
            count += 1;
            self.matched = true;
            if self.o.quiet {
                return Ok(());
            }
            if self.o.files_with || self.o.files_without {
                break;
            }
            if self.o.count {
                continue;
            }
            if binary {
                writeln!(self.out, "Binary file {name} matches")?;
                break;
            }
            let prefix = match (self.show_name, self.o.line_number) {
                (true, true) => format!("{name}:{n}:"),
                (true, false) => format!("{name}:"),
                (false, true) => format!("{n}:"),
                (false, false) => String::new(),
            };
            if self.o.only_matching && !self.o.invert {
                for m in self.re.find_iter(&line).filter(|m| !m.is_empty()) {
                    self.out.write_all(prefix.as_bytes())?;
                    self.out.write_all(m.as_bytes())?;
                    self.out.write_all(b"\n")?;
                }
            } else {
                self.out.write_all(prefix.as_bytes())?;
                self.out.write_all(&line)?;
                self.out.write_all(b"\n")?;
            }
        }
        if self.o.count {
            if self.show_name {
                write!(self.out, "{name}:")?;
            }
            writeln!(self.out, "{count}")?;
        } else if (self.o.files_with && count > 0) || (self.o.files_without && count == 0) {
            writeln!(self.out, "{name}")?;
        }
        Ok(())
    }
}

/// Run grep over in-memory input (for tests).
#[cfg(test)]
fn grep_str(args: &[&str], input: &str) -> String {
    let mut o = Opts::default();
    let mut pats = vec![];
    for a in args {
        match *a {
            "-i" => o.ignore_case = true,
            "-v" => o.invert = true,
            "-w" => o.word = true,
            "-x" => o.line = true,
            "-c" => o.count = true,
            "-n" => o.line_number = true,
            "-o" => o.only_matching = true,
            "-E" => o.extended = true,
            "-F" => o.fixed = true,
            p => pats.push(p.to_string()),
        }
    }
    let re = build_regex(&pats, &o).unwrap();
    let mut g = Grep { o, re, show_name: false, out: Vec::new(), matched: false, error: false };
    g.search(&mut input.as_bytes(), "-").unwrap();
    String::from_utf8(g.out).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "apple pie\nBanana split\ncherry (tart)\napplesauce\n";

    #[test]
    fn basic_matching() {
        assert_eq!(grep_str(&["apple"], TEXT), "apple pie\napplesauce\n");
        assert_eq!(grep_str(&["-i", "banana"], TEXT), "Banana split\n");
        assert_eq!(grep_str(&["-v", "apple"], TEXT), "Banana split\ncherry (tart)\n");
        assert_eq!(grep_str(&["-w", "apple"], TEXT), "apple pie\n");
        assert_eq!(grep_str(&["-x", "applesauce"], TEXT), "applesauce\n");
        assert_eq!(grep_str(&["-c", "a"], TEXT), "4\n");
        assert_eq!(grep_str(&["-n", "cherry"], TEXT), "3:cherry (tart)\n");
        assert_eq!(grep_str(&["-o", "ap*le"], TEXT), "apple\napple\n");
    }

    #[test]
    fn regex_flavours() {
        // BRE: parens are literal, \| alternates.
        assert_eq!(grep_str(&["(tart)"], TEXT), "cherry (tart)\n");
        assert_eq!(grep_str(&["pie\\|split"], TEXT), "apple pie\nBanana split\n");
        assert_eq!(grep_str(&["-E", "pie|split"], TEXT), "apple pie\nBanana split\n");
        assert_eq!(grep_str(&["-F", "(tart)"], TEXT), "cherry (tart)\n");
        assert_eq!(grep_str(&["^[[:upper:]]"], TEXT), "Banana split\n");
        assert_eq!(grep_str(&["*"], "a*b\nab\n"), "a*b\n");
    }

    #[test]
    fn bre_translation() {
        assert_eq!(bre_to_ere(r"\(ab\)\{2\}"), "(ab){2}");
        assert_eq!(bre_to_ere("a+b?"), r"a\+b\?");
        assert_eq!(bre_to_ere("[a\\]x"), r"[a\\]x");
        assert_eq!(bre_to_ere("[]a]"), r"[\]a]");
        assert_eq!(bre_to_ere("^*x"), r"^\*x");
        assert_eq!(bre_to_ere(r"a\.b"), r"a\.b");
    }
}
