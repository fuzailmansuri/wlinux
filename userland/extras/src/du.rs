//! du: disk usage, counted as file sizes rounded up to 1 KiB blocks.
//! Options: -a (all files), -s (summary), -c (grand total), -h (human),
//! -d N / --max-depth=N.

use std::fs;
use std::io::{self, Write};

#[derive(Default)]
struct Opts {
    all: bool,
    summary: bool,
    total: bool,
    human: bool,
    max_depth: Option<usize>,
}

pub fn human(kib: u64) -> String {
    let mut v = kib as f64;
    for unit in ["K", "M", "G", "T"] {
        if v < 1024.0 {
            return if v == 0.0 {
                "0".into()
            } else if v < 10.0 {
                format!("{:.1}{unit}", (v * 10.0).ceil() / 10.0)
            } else {
                format!("{}{unit}", v.ceil())
            };
        }
        v /= 1024.0;
    }
    format!("{}P", v.ceil())
}

struct Du<'a, W: Write> {
    o: &'a Opts,
    out: W,
    error: bool,
}

impl<W: Write> Du<'_, W> {
    fn print(&mut self, kib: u64, path: &str) -> io::Result<()> {
        let size = if self.o.human { human(kib) } else { kib.to_string() };
        writeln!(self.out, "{size}\t{path}")
    }

    /// Size of `path` in KiB; prints entries as it goes.
    fn walk(&mut self, path: &str, depth: usize) -> io::Result<u64> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("du: cannot access '{path}': {e}");
                self.error = true;
                return Ok(0);
            }
        };
        let show = !self.o.summary && self.o.max_depth.is_none_or(|m| depth <= m);
        if !meta.is_dir() {
            let kib = meta.len().div_ceil(1024);
            if depth == 0 || (self.o.all && show) {
                self.print(kib, path)?;
            }
            return Ok(kib);
        }
        let mut total = 0;
        match fs::read_dir(path) {
            Ok(rd) => {
                let mut names: Vec<String> =
                    rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                for n in names {
                    let child = if path.ends_with('/') { format!("{path}{n}") } else { format!("{path}/{n}") };
                    total += self.walk(&child, depth + 1)?;
                }
            }
            Err(e) => {
                eprintln!("du: cannot read directory '{path}': {e}");
                self.error = true;
            }
        }
        if show || depth == 0 {
            self.print(total, path)?;
        }
        Ok(total)
    }
}

pub fn main(args: &[String]) -> i32 {
    let mut o = Opts::default();
    let mut paths = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if let Some(d) = a.strip_prefix("--max-depth=") {
            o.max_depth = d.parse().ok();
        } else if a == "--help" {
            println!("Usage: du [-a] [-s] [-c] [-h] [-d N] [PATH]...");
            return 0;
        } else if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'a' => o.all = true,
                    's' => o.summary = true,
                    'c' => o.total = true,
                    'h' => o.human = true,
                    'k' => {}
                    'd' => {
                        o.max_depth = args.get(i).and_then(|v| v.parse().ok());
                        i += 1;
                    }
                    _ => {
                        eprintln!("du: invalid option -- '{c}'");
                        return 1;
                    }
                }
            }
        } else {
            paths.push(a.clone());
        }
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    let mut du = Du { o: &o, out: io::BufWriter::new(io::stdout().lock()), error: false };
    let mut grand = 0;
    for p in &paths {
        match du.walk(p, 0) {
            Ok(k) => grand += k,
            Err(_) => return 1,
        }
    }
    if o.total {
        let _ = du.print(grand, "total");
    }
    let _ = du.out.flush();
    du.error as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(0), "0");
        assert_eq!(human(4), "4.0K");
        assert_eq!(human(12), "12K");
        assert_eq!(human(1536), "1.5M");
        assert_eq!(human(10 * 1024 * 1024), "10G");
    }

    #[test]
    fn sums_a_tree() {
        let dir = std::env::temp_dir().join(format!("wlx-du-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a"), vec![0u8; 1500]).unwrap();
        fs::write(dir.join("sub/b"), vec![0u8; 10]).unwrap();
        let d = dir.to_str().unwrap();
        let o = Opts { all: true, ..Default::default() };
        let mut du = Du { o: &o, out: Vec::new(), error: false };
        assert_eq!(du.walk(d, 0).unwrap(), 3);
        let text = String::from_utf8(du.out).unwrap().replace(d, "R");
        assert_eq!(text, "2\tR/a\n1\tR/sub/b\n1\tR/sub\n3\tR\n");
        let o = Opts { summary: true, ..Default::default() };
        let mut du = Du { o: &o, out: Vec::new(), error: false };
        du.walk(d, 0).unwrap();
        assert_eq!(String::from_utf8(du.out).unwrap().replace(d, "R"), "3\tR\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
