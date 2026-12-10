//! Word expansion: `~`, variables, `$(...)`, field splitting and globbing.

use crate::parse::{Part, Word};
use lnx::fnmatch;

/// What expansion needs from the shell.
pub trait Env {
    /// A variable or special parameter (`?`, `$`, `#`, `0`..`9`, `!`).
    fn var(&self, name: &str) -> Option<String>;
    /// Positional parameters $1.. (for `$@` and `$*`).
    fn params(&self) -> Vec<String>;
    /// Run `src` and return its output (trailing newlines removed by the caller).
    fn subst(&mut self, src: &str) -> String;
    fn home(&self) -> String;
    fn cwd(&self) -> String;
}

/// A field under construction: chars with a "glob-active" flag (unquoted).
#[derive(Default)]
struct Field {
    chars: Vec<(char, bool)>,
    quoted: bool,
}

struct Fields {
    done: Vec<Field>,
    cur: Field,
    split: bool,
}

impl Fields {
    fn push_str(&mut self, s: &str, active: bool) {
        self.cur.chars.extend(s.chars().map(|c| (c, active)));
    }

    fn end_field(&mut self, force: bool) {
        if force || !self.cur.chars.is_empty() || self.cur.quoted {
            self.done.push(std::mem::take(&mut self.cur));
        }
    }

    /// The result of an expansion: split on blanks when unquoted.
    fn push_expansion(&mut self, s: &str, quoted: bool) {
        if quoted || !self.split {
            self.push_str(s, false);
            self.cur.quoted |= quoted;
            return;
        }
        for c in s.chars() {
            if matches!(c, ' ' | '\t' | '\n') {
                self.end_field(false);
            } else {
                self.cur.chars.push((c, true));
            }
        }
    }
}

fn parts(fs: &mut Fields, word: &Word, env: &mut dyn Env) {
    for part in &word.0 {
        match part {
            Part::Lit(s) => fs.push_str(s, true),
            Part::Quoted(s) => {
                fs.push_str(s, false);
                fs.cur.quoted = true;
            }
            Part::Tilde => {
                let h = env.home();
                fs.push_str(&h, false);
            }
            Part::Cmd { src, quoted } => {
                let out = env.subst(src);
                fs.push_expansion(out.trim_end_matches('\n'), *quoted);
            }
            Part::Var { name, default, quoted } => {
                if name == "@" && *quoted && fs.split {
                    // "$@": one field per parameter.
                    let ps = env.params();
                    for (k, p) in ps.iter().enumerate() {
                        if k > 0 {
                            fs.end_field(true);
                        }
                        fs.push_str(p, false);
                        fs.cur.quoted = true;
                    }
                    continue;
                }
                let value = if name == "@" || name == "*" { Some(env.params().join(" ")) } else { env.var(name) };
                match (value, default) {
                    (Some(v), Some((true, w))) if v.is_empty() => parts(fs, w, env),
                    (None, Some((_, w))) => parts(fs, w, env),
                    (v, _) => fs.push_expansion(&v.unwrap_or_default(), *quoted),
                }
            }
        }
    }
}

/// Expand command words into fields: splitting and globbing apply.
pub fn words(ws: &[Word], env: &mut dyn Env) -> Vec<String> {
    let mut out = Vec::new();
    for w in ws {
        let mut fs = Fields { done: Vec::new(), cur: Field::default(), split: true };
        parts(&mut fs, w, env);
        fs.end_field(false);
        for f in fs.done {
            let text: String = f.chars.iter().map(|c| c.0).collect();
            let globbing = f.chars.iter().any(|&(c, active)| active && matches!(c, '*' | '?' | '['));
            if globbing {
                let pattern: String = f
                    .chars
                    .iter()
                    .flat_map(|&(c, active)| {
                        let esc = !active && matches!(c, '*' | '?' | '[' | ']' | '\\');
                        esc.then_some('\\').into_iter().chain(std::iter::once(c))
                    })
                    .collect();
                let matches = glob(&pattern, &env.cwd());
                if !matches.is_empty() {
                    out.extend(matches);
                    continue;
                }
            }
            out.push(text);
        }
    }
    out
}

/// Expand one word to a single string: no splitting, no globbing
/// (assignments, redirection targets).
pub fn word(w: &Word, env: &mut dyn Env) -> String {
    let mut fs = Fields { done: Vec::new(), cur: Field::default(), split: false };
    parts(&mut fs, w, env);
    fs.end_field(false);
    let fields: Vec<String> = fs.done.iter().map(|f| f.chars.iter().map(|c| c.0).collect()).collect();
    fields.join(" ")
}

fn has_glob(s: &str) -> bool {
    let mut esc = false;
    for c in s.chars() {
        if esc {
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if matches!(c, '*' | '?' | '[') {
            return true;
        }
    }
    false
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        if c == '\\' && !esc {
            esc = true;
        } else {
            out.push(c);
            esc = false;
        }
    }
    out
}

/// Paths matching `pattern` (with `\` escapes), relative to `cwd` unless
/// absolute; sorted. Hidden names match only a pattern starting with '.'.
pub fn glob(pattern: &str, cwd: &str) -> Vec<String> {
    let absolute = pattern.starts_with('/');
    let dirs_only = pattern.ends_with('/');
    let comps: Vec<&str> = pattern.split('/').filter(|c| !c.is_empty()).collect();
    let mut found: Vec<String> = vec![if absolute { "/".into() } else { String::new() }];
    let join = |base: &str, name: &str| {
        if base.is_empty() || base.ends_with('/') { format!("{base}{name}") } else { format!("{base}/{name}") }
    };
    let real = |p: &str| {
        if p.starts_with('/') {
            p.to_string()
        } else if p.is_empty() {
            cwd.to_string()
        } else {
            format!("{}/{p}", cwd.trim_end_matches('/'))
        }
    };
    for comp in comps {
        let mut next = Vec::new();
        if !has_glob(comp) {
            let name = unescape(comp);
            for base in &found {
                next.push(join(base, &name));
            }
        } else {
            for base in &found {
                let Ok(rd) = std::fs::read_dir(real(base)) else { continue };
                let mut names: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| (!n.starts_with('.') || comp.starts_with('.')) && fnmatch(comp, n))
                    .collect();
                names.sort();
                next.extend(names.iter().map(|n| join(base, n)));
            }
        }
        found = next;
        if found.is_empty() {
            break;
        }
    }
    found.retain(|p| {
        let r = real(p);
        if dirs_only { std::path::Path::new(&r).is_dir() } else { std::fs::symlink_metadata(&r).is_ok() }
    });
    if dirs_only {
        for p in &mut found {
            p.push('/');
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;
    use std::collections::HashMap;

    struct T {
        vars: HashMap<String, String>,
        params: Vec<String>,
        cwd: String,
    }

    impl Env for T {
        fn var(&self, n: &str) -> Option<String> {
            self.vars.get(n).cloned()
        }
        fn params(&self) -> Vec<String> {
            self.params.clone()
        }
        fn subst(&mut self, src: &str) -> String {
            format!("<{src}>\n\n")
        }
        fn home(&self) -> String {
            "/home/user".into()
        }
        fn cwd(&self) -> String {
            self.cwd.clone()
        }
    }

    fn env() -> T {
        let mut vars = HashMap::new();
        vars.insert("A".into(), "one two".into());
        vars.insert("E".into(), "".into());
        vars.insert("P".into(), "*.none".into());
        T { vars, params: vec!["x y".into(), "z".into()], cwd: "/nonexistent".into() }
    }

    fn exp(src: &str) -> Vec<String> {
        let s = parse(src).unwrap();
        let ws = &s.items[0].and_or.first.cmds[0].words;
        words(ws, &mut env())
    }

    #[test]
    fn variables_and_splitting() {
        assert_eq!(exp("echo $A"), ["echo", "one", "two"]);
        assert_eq!(exp("echo \"$A\""), ["echo", "one two"]);
        assert_eq!(exp("echo x$A"), ["echo", "xone", "two"]);
        assert_eq!(exp("echo $E"), ["echo"]);
        assert_eq!(exp("echo \"$E\" ''"), ["echo", "", ""]);
        assert_eq!(exp("echo $NOPE"), ["echo"]);
        assert_eq!(exp("echo ${A}s"), ["echo", "one", "twos"]);
        assert_eq!(exp("echo ${NOPE:-def} ${E:-d2} ${E-d3}x"), ["echo", "def", "d2", "x"]);
        assert_eq!(exp("echo ${NOPE:-$A}"), ["echo", "one", "two"]);
        assert_eq!(exp("echo \"${NOPE:-$A}\""), ["echo", "one two"]);
    }

    #[test]
    fn positional() {
        assert_eq!(exp("f \"$@\""), ["f", "x y", "z"]);
        assert_eq!(exp("f $@"), ["f", "x", "y", "z"]);
        assert_eq!(exp("f \"$*\""), ["f", "x y z"]);
        assert_eq!(exp("f \"a$@b\""), ["f", "ax y", "zb"]);
    }

    #[test]
    fn tilde_quotes_and_subst() {
        assert_eq!(exp("ls ~ ~/x '~' a~"), ["ls", "/home/user", "/home/user/x", "~", "a~"]);
        assert_eq!(exp("echo $(date) \"$(a b)\""), ["echo", "<date>", "<a b>"]);
        assert_eq!(exp("echo $(a b)"), ["echo", "<a", "b>"]);
        assert_eq!(exp("echo '$A' \\$A"), ["echo", "$A", "$A"]);
    }

    #[test]
    fn single_word() {
        let s = parse("X=$A$E~").unwrap();
        let w = &s.items[0].and_or.first.cmds[0].assigns[0].1;
        assert_eq!(word(w, &mut env()), "one two~");
    }

    #[test]
    fn globbing() {
        let dir = std::env::temp_dir().join(format!("wlx-glob-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["a.txt", "b.txt", "c.rs", ".hidden.txt", "sub/d.txt", "[x].txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let d = dir.to_str().unwrap();
        let mut e = env();
        e.cwd = d.to_string();
        let ex = |src: &str, e: &mut T| {
            let s = parse(src).unwrap();
            words(&s.items[0].and_or.first.cmds[0].words, e)
        };
        assert_eq!(ex("ls *.txt", &mut e), ["ls", "[x].txt", "a.txt", "b.txt"]);
        assert_eq!(ex("ls ?.rs .*.txt", &mut e), ["ls", "c.rs", ".hidden.txt"]);
        assert_eq!(ex("ls */*.txt", &mut e), ["ls", "sub/d.txt"]);
        assert_eq!(ex("ls */", &mut e), ["ls", "sub/"]);
        assert_eq!(ex("ls '*'.txt \\*.txt", &mut e), ["ls", "*.txt", "*.txt"]);
        assert_eq!(ex("ls [ab].txt", &mut e), ["ls", "a.txt", "b.txt"]);
        assert_eq!(ex("ls '[x]'.txt", &mut e), ["ls", "[x].txt"]);
        assert_eq!(ex("ls *.none", &mut e), ["ls", "*.none"]);
        assert_eq!(ex("ls $P", &mut e), ["ls", "*.none"]);
        let abs = ex(&format!("ls {d}/s*/d*"), &mut e);
        assert_eq!(abs, ["ls".to_string(), format!("{d}/sub/d.txt")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
