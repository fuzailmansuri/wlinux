//! Tiny tools: clear, env, hostname, kill, ps, which, whoami.

use lnx::proc;
use std::path::Path;

pub fn clear(_: &[String]) -> i32 {
    print!("\x1b[H\x1b[2J\x1b[3J");
    0
}

pub fn whoami(_: &[String]) -> i32 {
    println!("{}", std::env::var("USER").unwrap_or_else(|_| "user".into()));
    0
}

pub fn hostname(_: &[String]) -> i32 {
    println!("{}", std::env::var("HOSTNAME").unwrap_or_else(|_| "wlinux".into()));
    0
}

/// Print the environment, optionally changed by -i, -u NAME and NAME=VALUE.
/// (Running a command is not possible: coreutils has no "proc" grant.)
pub fn env(args: &[String]) -> i32 {
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if a == "-i" || a == "-" || a == "--ignore-environment" {
            vars.clear();
        } else if a == "-u" {
            i += 1;
            let name = args.get(i).cloned().unwrap_or_default();
            vars.retain(|(k, _)| *k != name);
        } else if let Some((k, v)) = a.split_once('=') {
            vars.retain(|(n, _)| n != k);
            vars.push((k.into(), v.into()));
        } else {
            eprintln!("env: cannot run '{a}': run it from the shell as 'NAME=VALUE {a}'");
            return 126;
        }
        i += 1;
    }
    for (k, v) in vars {
        println!("{k}={v}");
    }
    0
}

pub fn ps(_: &[String]) -> i32 {
    match proc::list() {
        Ok(list) => {
            println!("  PID  PPID S CMD");
            for p in list {
                println!("{:>5} {:>5} {} {}", p.pid, p.ppid, p.state, p.name);
            }
            0
        }
        Err(e) => {
            eprintln!("ps: {e}");
            1
        }
    }
}

const SIGNALS: &[(&str, u32)] = &[("HUP", 1), ("INT", 2), ("KILL", 9), ("TERM", 15)];

pub fn signal_number(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse::<u32>() {
        return (1..=64).contains(&n).then_some(n);
    }
    let name = s.to_ascii_uppercase();
    let name = name.strip_prefix("SIG").unwrap_or(&name);
    SIGNALS.iter().find(|(n, _)| *n == name).map(|&(_, v)| v)
}

/// kill [-s SIG | -SIG] PID...   (only descendants of the caller; the shell's
/// own `kill` builtin is the one that can stop its jobs)
pub fn kill(args: &[String]) -> i32 {
    let mut sig = proc::SIGTERM;
    let mut i = 1;
    match args.get(1).map(String::as_str) {
        Some("-l" | "-L") => {
            let list: Vec<String> = SIGNALS.iter().map(|(n, v)| format!("{v}) SIG{n}")).collect();
            println!("{}", list.join(" "));
            return 0;
        }
        Some("-s" | "-n") => {
            match args.get(2).and_then(|s| signal_number(s)) {
                Some(s) => sig = s,
                None => {
                    eprintln!("kill: invalid signal");
                    return 1;
                }
            }
            i = 3;
        }
        Some(a) if a.starts_with('-') && a.len() > 1 && a != "--" => {
            match signal_number(&a[1..]) {
                Some(s) => sig = s,
                None => {
                    eprintln!("kill: invalid signal '{}'", &a[1..]);
                    return 1;
                }
            }
            i = 2;
        }
        _ => {}
    }
    if args.get(i).is_some_and(|a| a == "--") {
        i += 1;
    }
    if i >= args.len() {
        eprintln!("Usage: kill [-s SIGNAL | -SIGNAL] PID...");
        return 2;
    }
    let mut status = 0;
    for a in &args[i..] {
        match a.parse::<proc::Pid>() {
            Ok(pid) if pid > 0 => {
                if let Err(e) = proc::kill(pid, sig) {
                    eprintln!("kill: ({pid}) - {e}");
                    status = 1;
                }
            }
            _ => {
                eprintln!("kill: invalid process id '{a}'");
                status = 1;
            }
        }
    }
    status
}

/// Where `name` would be found on PATH: <dir>/<name> or <dir>/<name>.wasm.
pub fn lookup(name: &str, path_var: &str) -> Vec<String> {
    let exists = |p: &str| std::fs::symlink_metadata(p).is_ok();
    if name.contains('/') {
        return if exists(name) { vec![name.to_string()] } else { vec![] };
    }
    let mut found = Vec::new();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let dir = dir.trim_end_matches('/');
        for cand in [format!("{dir}/{name}"), format!("{dir}/{name}.wasm")] {
            if exists(&cand) && !Path::new(&cand).is_dir() {
                found.push(cand);
                break;
            }
        }
    }
    found
}

pub fn which(args: &[String]) -> i32 {
    let all = args.iter().any(|a| a == "-a");
    let path_var = std::env::var("PATH").unwrap_or_else(|_| "/bin".into());
    let mut status = 0;
    for name in args[1..].iter().filter(|a| *a != "-a") {
        let found = lookup(name, &path_var);
        if found.is_empty() {
            status = 1;
        }
        for f in found.iter().take(if all { usize::MAX } else { 1 }) {
            println!("{f}");
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals() {
        assert_eq!(signal_number("9"), Some(9));
        assert_eq!(signal_number("KILL"), Some(9));
        assert_eq!(signal_number("sigterm"), Some(15));
        assert_eq!(signal_number("INT"), Some(2));
        assert_eq!(signal_number("0"), None);
        assert_eq!(signal_number("BOGUS"), None);
    }

    #[test]
    fn path_lookup() {
        let dir = std::env::temp_dir().join(format!("wlx-which-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tool.wasm"), "").unwrap();
        std::fs::write(dir.join("ls"), "").unwrap();
        let d = dir.to_str().unwrap();
        assert_eq!(lookup("tool", &format!("/nonexistent:{d}")), vec![format!("{d}/tool.wasm")]);
        assert_eq!(lookup("ls", d), vec![format!("{d}/ls")]);
        assert!(lookup("nope", d).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
