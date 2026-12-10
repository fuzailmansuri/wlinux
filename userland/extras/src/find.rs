//! find: walk directories and print paths matching all given tests.
//! Supported: -name, -iname, -path, -type f|d|l, -empty, -maxdepth, -mindepth,
//! -print, and ! / -not before a test.

use lnx::fnmatch;
use std::fs;
use std::io::{self, Write};

#[derive(Debug, PartialEq)]
enum Test {
    Name(String),
    IName(String),
    Path(String),
    Type(char),
    Empty,
    Not(Box<Test>),
}

#[derive(Debug, Default, PartialEq)]
struct Query {
    tests: Vec<Test>,
    min_depth: usize,
    max_depth: Option<usize>,
}

fn parse(args: &[String]) -> Result<(Vec<String>, Query), String> {
    let split = args.iter().position(|a| a.starts_with('-') || a == "!").unwrap_or(args.len());
    let mut roots: Vec<String> = args[..split].to_vec();
    if roots.is_empty() {
        roots.push(".".into());
    }
    let mut q = Query::default();
    let mut it = args[split..].iter();
    let mut negate = false;
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("missing argument to `{what}'"));
        let test = match a.as_str() {
            "!" | "-not" => {
                negate = !negate;
                continue;
            }
            "-print" => continue,
            "-maxdepth" | "-mindepth" => {
                let v = value(a)?;
                let n: usize = v.parse().map_err(|_| format!("invalid depth `{v}'"))?;
                if a == "-maxdepth" { q.max_depth = Some(n) } else { q.min_depth = n }
                continue;
            }
            "-name" => Test::Name(value(a)?),
            "-iname" => Test::IName(value(a)?.to_lowercase()),
            "-path" | "-wholename" => Test::Path(value(a)?),
            "-type" => match value(a)?.as_str() {
                t @ ("f" | "d" | "l") => Test::Type(t.chars().next().unwrap_or('f')),
                t => return Err(format!("unknown type `{t}' (supported: f d l)")),
            },
            "-empty" => Test::Empty,
            _ => return Err(format!("unknown predicate `{a}'")),
        };
        q.tests.push(if negate { Test::Not(Box::new(test)) } else { test });
        negate = false;
    }
    Ok((roots, q))
}

fn matches(t: &Test, path: &str, meta: &fs::Metadata) -> bool {
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    match t {
        Test::Name(p) => fnmatch(p, name),
        Test::IName(p) => fnmatch(p, &name.to_lowercase()),
        Test::Path(p) => fnmatch(p, path),
        Test::Type(c) => match c {
            'd' => meta.is_dir(),
            'l' => meta.file_type().is_symlink(),
            _ => meta.is_file(),
        },
        Test::Empty => {
            if meta.is_dir() {
                fs::read_dir(path).map(|mut d| d.next().is_none()).unwrap_or(false)
            } else {
                meta.is_file() && meta.len() == 0
            }
        }
        Test::Not(t) => !matches(t, path, meta),
    }
}

fn walk(path: &str, depth: usize, q: &Query, out: &mut impl Write, errors: &mut bool) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("find: '{path}': {e}");
            *errors = true;
            return Ok(());
        }
    };
    if depth >= q.min_depth && q.tests.iter().all(|t| matches(t, path, &meta)) {
        writeln!(out, "{path}")?;
    }
    if !meta.is_dir() || q.max_depth.is_some_and(|m| depth >= m) {
        return Ok(());
    }
    let mut names: Vec<String> = match fs::read_dir(path) {
        Ok(d) => d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(e) => {
            eprintln!("find: '{path}': {e}");
            *errors = true;
            return Ok(());
        }
    };
    names.sort();
    for n in names {
        let child = if path.ends_with('/') { format!("{path}{n}") } else { format!("{path}/{n}") };
        walk(&child, depth + 1, q, out, errors)?;
    }
    Ok(())
}

pub fn main(args: &[String]) -> i32 {
    if args.get(1).is_some_and(|a| a == "--help") {
        println!("Usage: find [PATH]... [-name P] [-iname P] [-path P] [-type f|d|l] [-empty] [-maxdepth N] [-mindepth N] [! TEST]");
        return 0;
    }
    let (roots, q) = match parse(&args[1..]) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("find: {e}");
            return 1;
        }
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut errors = false;
    for r in &roots {
        if walk(r, 0, &q, &mut out, &mut errors).is_err() {
            return 1;
        }
    }
    let _ = out.flush();
    errors as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_expressions() {
        let (roots, q) = parse(&s(&["a", "b", "-name", "*.txt", "!", "-type", "d", "-maxdepth", "2"])).unwrap();
        assert_eq!(roots, s(&["a", "b"]));
        assert_eq!(q.tests, vec![Test::Name("*.txt".into()), Test::Not(Box::new(Test::Type('d')))]);
        assert_eq!(q.max_depth, Some(2));
        assert_eq!(parse(&s(&[])).unwrap().0, s(&["."]));
        assert!(parse(&s(&["-name"])).is_err());
        assert!(parse(&s(&["-exec", "rm"])).is_err());
    }

    #[test]
    fn walks_a_tree() {
        let dir = std::env::temp_dir().join(format!("wlx-find-{}", std::process::id()));
        let d = dir.to_str().unwrap().to_string();
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::write(dir.join("sub/b.txt"), "").unwrap();
        let run = |args: &[&str]| {
            let (_, q) = parse(&s(args)).unwrap();
            let mut out = Vec::new();
            walk(&d, 0, &q, &mut out, &mut false).unwrap();
            String::from_utf8(out).unwrap().replace(&d, "R")
        };
        assert_eq!(run(&["-name", "*.txt"]), "R/a.txt\nR/sub/b.txt\n");
        assert_eq!(run(&["-type", "d"]), "R\nR/sub\nR/sub/deep\n");
        assert_eq!(run(&["-type", "d", "-maxdepth", "1", "-mindepth", "1"]), "R/sub\n");
        assert_eq!(run(&["-empty"]), "R/sub/b.txt\nR/sub/deep\n");
        assert_eq!(run(&["-path", "*sub/*", "-not", "-type", "d"]), "R/sub/b.txt\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
