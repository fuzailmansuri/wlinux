//! Shell state, builtins and command execution.
//!
//! WASI has no chdir for children and no fork: the shell keeps its own cwd,
//! resolves relative paths itself, and passes cwd + $PWD to every spawn.

use crate::expand::{self, Env};
use crate::parse::{self, AndOr, Command, Connector, Item, Pipeline, Redir, RedirOp, Script};
use lnx::proc::{self, Handle, Pid, Stdio};
use std::collections::BTreeMap;
use std::io::{Read, Write};

pub struct Var {
    pub value: String,
    pub exported: bool,
}

struct Job {
    id: usize,
    /// (pid, exit status once reaped)
    pids: Vec<(Pid, Option<i32>)>,
    text: String,
}

/// Where one of a command's fds goes.
#[derive(Clone, Debug, PartialEq)]
enum Slot {
    /// The shell's own fd n.
    Fd(u32),
    Null,
    /// A pipe end (raw handle owned by the running pipeline).
    Pipe(u32),
    File(String, u32),
    /// Collected by the shell for `$(...)`.
    Capture,
}

#[derive(Clone)]
struct Io([Slot; 3]);

impl Io {
    fn std() -> Io {
        Io([Slot::Fd(0), Slot::Fd(1), Slot::Fd(2)])
    }
}

pub const BUILTINS: &[(&str, &str)] = &[
    (".", "FILE: run FILE in this shell"),
    (":", "do nothing, successfully"),
    ("cd", "[DIR|-]: change directory (default $HOME)"),
    ("exit", "[N]: leave the shell"),
    ("export", "[NAME[=VALUE]]...: export variables to commands"),
    ("help", "show this list"),
    ("history", "[-c]: show (or clear) command history"),
    ("jobs", "list background jobs"),
    ("kill", "[-SIG] PID|%JOB...: stop processes"),
    ("pwd", "print the working directory"),
    ("source", "FILE: run FILE in this shell"),
    ("type", "NAME...: tell how a name would be run"),
    ("unset", "NAME...: remove variables"),
    ("wait", "[PID|%JOB]...: wait for background jobs"),
];

pub struct Shell {
    pub vars: BTreeMap<String, Var>,
    pub cwd: String,
    pub status: i32,
    /// $0, $1, ...
    pub params: Vec<String>,
    pub history: Vec<String>,
    pub interactive: bool,
    /// Set by `exit`.
    pub exit: Option<i32>,
    /// Whether to hand the terminal to foreground jobs.
    pub tty: bool,
    jobs: Vec<Job>,
    captures: Vec<Vec<u8>>,
    last_bg: Option<Pid>,
}

/// io::Error text without the " (os error N)" suffix.
fn errmsg(e: &std::io::Error) -> String {
    let s = e.to_string();
    s.split(" (os error").next().unwrap_or(&s).to_string()
}

/// Lexically resolve `p` against `cwd`: absolute, no `.`/`..`, no `//`.
pub fn normalize(cwd: &str, p: &str) -> String {
    let full = if p.starts_with('/') { p.to_string() } else { format!("{cwd}/{p}") };
    let mut out: Vec<&str> = Vec::new();
    for c in full.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    format!("/{}", out.join("/"))
}

impl Shell {
    pub fn new(args: Vec<String>) -> Shell {
        let mut vars = BTreeMap::new();
        for (k, v) in std::env::vars() {
            if parse::is_name(&k) {
                vars.insert(k, Var { value: v, exported: true });
            }
        }
        let mut sh = Shell {
            vars,
            cwd: "/".into(),
            status: 0,
            params: args,
            history: Vec::new(),
            interactive: false,
            exit: None,
            tty: false,
            jobs: Vec::new(),
            captures: Vec::new(),
            last_bg: None,
        };
        for (k, v) in [("PATH", "/bin"), ("HOME", "/home/user")] {
            if sh.get(k).is_none() {
                sh.set(k, v, true);
            }
        }
        let start = [sh.get("PWD"), sh.get("HOME")]
            .into_iter()
            .flatten()
            .find(|d| d.starts_with('/') && std::path::Path::new(d).is_dir())
            .unwrap_or_else(|| "/".into());
        sh.chdir(&start);
        sh
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.vars.get(name).map(|v| v.value.clone())
    }

    pub fn set(&mut self, name: &str, value: &str, export: bool) {
        let exported = export || self.vars.get(name).is_some_and(|v| v.exported);
        self.vars.insert(name.into(), Var { value: value.into(), exported });
    }

    fn chdir(&mut self, dir: &str) {
        self.cwd = dir.to_string();
        // Keeps std's relative paths (wasi-libc's cwd) in step. Not on the
        // host, where tests share one process.
        #[cfg(target_os = "wasi")]
        let _ = std::env::set_current_dir(dir);
        self.set("PWD", dir, true);
    }

    pub fn abs(&self, p: &str) -> String {
        normalize(&self.cwd, p)
    }

    fn env_list(&self, extra: &[(String, String)]) -> Vec<String> {
        let mut env: BTreeMap<&str, &str> =
            self.vars.iter().filter(|(_, v)| v.exported).map(|(k, v)| (k.as_str(), v.value.as_str())).collect();
        for (k, v) in extra {
            env.insert(k, v);
        }
        env.insert("PWD", &self.cwd);
        env.iter().map(|(k, v)| format!("{k}={v}")).collect()
    }

    /// The path a command name runs from: <dir>/<name> or <dir>/<name>.wasm on $PATH.
    pub fn find_command(&self, name: &str) -> Option<String> {
        let ok = |p: &str| std::fs::metadata(p).map(|m| !m.is_dir()).unwrap_or(false) || is_link(p);
        if name.contains('/') {
            let p = self.abs(name);
            return ok(&p).then_some(p);
        }
        let path = self.get("PATH").unwrap_or_else(|| "/bin".into());
        for dir in path.split(':').filter(|d| !d.is_empty()) {
            let dir = self.abs(dir);
            for cand in [format!("{dir}/{name}"), format!("{dir}/{name}.wasm")] {
                if ok(&cand) {
                    return Some(cand);
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ running

    pub fn run_str(&mut self, src: &str) -> i32 {
        match parse::parse(src) {
            Ok(s) => self.run_script(&s),
            Err(e) => {
                eprintln!("sh: {}", syntax_msg(&e));
                self.status = 2;
                2
            }
        }
    }

    pub fn run_script(&mut self, s: &Script) -> i32 {
        self.run_items(&s.items, &Io::std())
    }

    fn run_items(&mut self, items: &[Item], io: &Io) -> i32 {
        for item in items {
            if self.exit.is_some() {
                break;
            }
            self.status = if item.background {
                self.run_background(item)
            } else {
                self.run_and_or(&item.and_or, io, false)
            };
        }
        self.status
    }

    fn run_and_or(&mut self, ao: &AndOr, io: &Io, background: bool) -> i32 {
        let mut st = self.run_pipeline(&ao.first, io, background);
        for (conn, p) in &ao.rest {
            if self.exit.is_some() {
                break;
            }
            self.status = st;
            if (*conn == Connector::And) == (st == 0) {
                st = self.run_pipeline(p, io, background);
            }
        }
        st
    }

    fn run_background(&mut self, item: &Item) -> i32 {
        let io = Io([Slot::Null, Slot::Fd(1), Slot::Fd(2)]);
        let before = self.jobs.len();
        if item.and_or.rest.is_empty() {
            self.run_and_or(&item.and_or, &io, true);
        } else {
            // `a && b &`: only a child shell can run the chain on its own.
            match self.find_command("sh") {
                Some(path) => {
                    let argv = ["sh".to_string(), "-c".into(), item.text.clone()];
                    let stdio = [Stdio::Null, Stdio::Inherit, Stdio::Inherit];
                    match proc::spawn(&path, &argv, &self.env_list(&[]), &self.cwd, &stdio) {
                        Ok(pid) => self.add_job(vec![pid], &item.text),
                        Err(e) => eprintln!("sh: cannot start background job: {e}"),
                    }
                }
                None => eprintln!("sh: cannot start background job: sh not found"),
            }
        }
        if let (true, Some(job)) = (self.jobs.len() > before, self.jobs.last()) {
            if self.interactive {
                let last = job.pids.last().map_or(0, |p| p.0);
                eprintln!("[{}] {}", job.id, last);
            }
        }
        0
    }

    fn add_job(&mut self, pids: Vec<Pid>, text: &str) {
        let id = self.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
        self.last_bg = pids.last().copied();
        self.jobs.push(Job { id, pids: pids.into_iter().map(|p| (p, None)).collect(), text: text.to_string() });
    }

    /// Run a pipeline; returns the status of its last command.
    fn run_pipeline(&mut self, p: &Pipeline, io: &Io, background: bool) -> i32 {
        let n = p.cmds.len();
        let mut pipes: Vec<(Handle, Handle)> = Vec::new();
        for _ in 1..n {
            match proc::pipe() {
                Ok(pair) => pipes.push(pair),
                Err(e) => {
                    eprintln!("sh: pipe: {e}");
                    return 1;
                }
            }
        }
        let mut capture: Option<(Handle, Handle)> = None;
        // Builtin output for pipes, written once every reader has started.
        let mut pending: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut pids: Vec<Pid> = Vec::new();
        let mut last_status = 0;
        let mut last_is_process = false;
        for (i, cmd) in p.cmds.iter().enumerate() {
            let mut slots = io.0.clone();
            if i > 0 {
                slots[0] = Slot::Pipe(pipes[i - 1].0.raw());
            }
            if i + 1 < n {
                slots[1] = Slot::Pipe(pipes[i].1.raw());
            }
            last_is_process = false;
            match self.run_command(cmd, slots, n == 1 && !background, &mut pending, &mut capture) {
                Ok(Some(pid)) => {
                    pids.push(pid);
                    last_is_process = true;
                }
                Ok(None) => last_status = self.status,
                Err(st) => last_status = st,
            }
        }
        // Children hold their own references; close ours so EOF can happen.
        // Read ends go first: a builtin writing more than a pipe holds must
        // get EPIPE, not block forever, when its reader is gone or never ran.
        let mut writers: Vec<Handle> = pipes.into_iter().map(|(_, w)| w).collect();
        for (h, data) in pending {
            if let Some(w) = writers.iter_mut().find(|w| w.raw() == h) {
                let _ = w.write_all(&data);
            }
        }
        drop(writers);
        if let Some((mut r, w)) = capture.take() {
            drop(w);
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            if let Some(c) = self.captures.last_mut() {
                c.extend_from_slice(&buf);
            }
        }
        if background {
            if !pids.is_empty() {
                self.add_job(pids, &pipeline_text(p));
            }
            return 0;
        }
        for (k, &pid) in pids.iter().enumerate() {
            if self.tty {
                let _ = lnx::tty::set_foreground(pid);
            }
            let st = self.wait_for(pid);
            if st == 128 + proc::SIGINT as i32 {
                for &rest in &pids[k + 1..] {
                    let _ = proc::kill(rest, proc::SIGINT);
                }
                if self.interactive {
                    eprintln!();
                }
            }
            if k + 1 == pids.len() && last_is_process {
                last_status = st;
            }
        }
        if self.tty && !pids.is_empty() {
            let _ = lnx::tty::set_foreground(0);
        }
        if p.negate { (last_status == 0) as i32 } else { last_status }
    }

    fn wait_for(&mut self, pid: Pid) -> i32 {
        match proc::wait(pid, false) {
            Ok((_, st)) => st,
            Err(e) => {
                eprintln!("sh: wait {pid}: {e}");
                127
            }
        }
    }

    /// Expand and start one command. Ok(Some(pid)) for a started process,
    /// Ok(None) after running a builtin or assignment (status in self.status),
    /// Err(status) if it could not start.
    fn run_command(
        &mut self,
        cmd: &Command,
        mut slots: [Slot; 3],
        alone: bool,
        pending: &mut Vec<(u32, Vec<u8>)>,
        capture: &mut Option<(Handle, Handle)>,
    ) -> Result<Option<Pid>, i32> {
        let argv = expand::words(&cmd.words, self);
        let assigns: Vec<(String, String)> =
            cmd.assigns.iter().map(|(k, w)| (k.clone(), expand::word(w, self))).collect();
        for r in &cmd.redirs {
            if let Err(e) = self.redirect(&mut slots, r) {
                eprintln!("sh: {e}");
                return Err(1);
            }
        }
        if argv.is_empty() {
            if alone {
                for (k, v) in &assigns {
                    self.set(k, v, false);
                }
            }
            self.status = 0;
            return Ok(None);
        }
        if BUILTINS.iter().any(|b| b.0 == argv[0]) {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            self.status = self.builtin(&argv, &mut out, &mut err);
            self.write_slot(&slots[1], &out, pending);
            self.write_slot(&slots[2], &err, pending);
            return Ok(None);
        }
        let Some(path) = self.find_command(&argv[0]) else {
            eprintln!("sh: {}: command not found", argv[0]);
            return Err(127);
        };
        let mut stdio = [Stdio::Inherit, Stdio::Inherit, Stdio::Inherit];
        for (k, slot) in slots.iter().enumerate() {
            stdio[k] = match slot {
                Slot::Fd(_) => Stdio::Inherit,
                Slot::Null => Stdio::Null,
                Slot::Pipe(h) => Stdio::Handle(*h),
                Slot::File(p, f) => Stdio::File { path: p.clone(), flags: *f },
                Slot::Capture => {
                    if capture.is_none() {
                        match proc::pipe() {
                            Ok(pair) => *capture = Some(pair),
                            Err(e) => {
                                eprintln!("sh: pipe: {e}");
                                return Err(1);
                            }
                        }
                    }
                    Stdio::Handle(capture.as_ref().map_or(0, |c| c.1.raw()))
                }
            };
        }
        match proc::spawn(&path, &argv, &self.env_list(&assigns), &self.cwd, &stdio) {
            Ok(pid) => Ok(Some(pid)),
            Err(e) => {
                let why = match e {
                    lnx::Errno::NOENT => "command not found".to_string(),
                    lnx::Errno::NOEXEC => "cannot execute: not a wasm32-wasip1 program".to_string(),
                    lnx::Errno::PERM => "permission denied (no \"proc\" grant?)".to_string(),
                    e => e.to_string(),
                };
                eprintln!("sh: {}: {why}", argv[0]);
                Err(if e == lnx::Errno::NOENT { 127 } else { 126 })
            }
        }
    }

    fn redirect(&mut self, slots: &mut [Slot; 3], r: &Redir) -> Result<(), String> {
        let target = expand::word(&r.target, self);
        let fd = r.fd as usize;
        if fd > 2 {
            return Err(format!("{}: only fds 0, 1 and 2 can be redirected", r.fd));
        }
        if r.op == RedirOp::Dup {
            slots[fd] = match target.as_str() {
                "0" | "1" | "2" => slots[target.parse::<usize>().unwrap_or(0)].clone(),
                "-" => Slot::Null,
                _ => return Err(format!("{target}: ambiguous redirect")),
            };
            return Ok(());
        }
        let special = match target.as_str() {
            "/dev/null" => Some(Slot::Null),
            "/dev/stdin" => Some(Slot::Fd(0)),
            "/dev/stdout" => Some(Slot::Fd(1)),
            "/dev/stderr" => Some(Slot::Fd(2)),
            _ => None,
        };
        if let Some(s) = special {
            slots[fd] = s;
            return Ok(());
        }
        let path = self.abs(&target);
        let opened = match r.op {
            RedirOp::In => std::fs::File::open(&path).map(|_| proc::FILE_READ),
            // Truncate here, then let every writer append: `>f 2>&1` makes two
            // opens of one file, which must not overwrite each other.
            RedirOp::Out => std::fs::File::create(&path).map(|_| 0),
            _ => std::fs::OpenOptions::new().create(true).append(true).open(&path).map(|_| 0),
        };
        let flags = opened.map_err(|e| format!("{target}: {}", errmsg(&e)))?;
        let flags = if flags == 0 { proc::FILE_WRITE | proc::FILE_CREATE | proc::FILE_APPEND } else { flags };
        slots[fd] = Slot::File(path, flags);
        Ok(())
    }

    /// Output of a builtin to one of its slots. Pipe output is queued in
    /// `pending`: writing it now could fill the pipe before its reader exists.
    fn write_slot(&mut self, slot: &Slot, data: &[u8], pending: &mut Vec<(u32, Vec<u8>)>) {
        if data.is_empty() {
            return;
        }
        let _ = match slot {
            Slot::Fd(2) => std::io::stderr().write_all(data),
            Slot::Fd(_) => {
                let mut o = std::io::stdout();
                o.write_all(data).and_then(|()| o.flush())
            }
            Slot::Null => Ok(()),
            Slot::Pipe(h) => {
                pending.push((*h, data.to_vec()));
                Ok(())
            }
            Slot::File(path, _) => std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| f.write_all(data)),
            Slot::Capture => {
                if let Some(c) = self.captures.last_mut() {
                    c.extend_from_slice(data);
                }
                Ok(())
            }
        };
    }

    /// Reap finished background jobs; report them when interactive.
    pub fn reap_jobs(&mut self) {
        while let Ok((pid, st)) = proc::wait(-1, true) {
            for j in &mut self.jobs {
                for p in &mut j.pids {
                    if p.0 == pid {
                        p.1 = Some(st);
                    }
                }
            }
        }
        let interactive = self.interactive;
        self.jobs.retain(|j| {
            let done = j.pids.iter().all(|p| p.1.is_some());
            if done && interactive {
                let st = j.pids.last().and_then(|p| p.1).unwrap_or(0);
                eprintln!("[{}]+  {:<10}{}", j.id, status_word(st), j.text);
            }
            !done
        });
    }

    // ------------------------------------------------------------ builtins

    fn builtin(&mut self, argv: &[String], out: &mut Vec<u8>, err: &mut Vec<u8>) -> i32 {
        let args = &argv[1..];
        macro_rules! fail {
            ($($t:tt)*) => {{
                let _ = writeln!(err, "sh: {}: {}", argv[0], format!($($t)*));
                return 1;
            }};
        }
        match argv[0].as_str() {
            ":" => 0,
            "pwd" => {
                let _ = writeln!(out, "{}", self.cwd);
                0
            }
            "cd" => {
                let target = match args.first().map(String::as_str) {
                    None => self.get("HOME").unwrap_or_else(|| "/".into()),
                    Some("-") => match self.get("OLDPWD") {
                        Some(d) => {
                            let _ = writeln!(out, "{d}");
                            d
                        }
                        None => fail!("OLDPWD not set"),
                    },
                    Some(d) => d.to_string(),
                };
                let dir = self.abs(&target);
                match std::fs::metadata(&dir) {
                    Ok(m) if m.is_dir() => {
                        let old = self.cwd.clone();
                        self.chdir(&dir);
                        self.set("OLDPWD", &old, true);
                        0
                    }
                    Ok(_) => fail!("{target}: Not a directory"),
                    Err(e) => fail!("{target}: {}", errmsg(&e)),
                }
            }
            "export" => {
                if args.is_empty() || args[0] == "-p" {
                    for (k, v) in self.vars.iter().filter(|(_, v)| v.exported) {
                        let _ = writeln!(out, "export {k}='{}'", v.value.replace('\'', "'\\''"));
                    }
                    return 0;
                }
                for a in args {
                    let (k, v) = match a.split_once('=') {
                        Some((k, v)) => (k, Some(v.to_string())),
                        None => (a.as_str(), None),
                    };
                    if !parse::is_name(k) {
                        fail!("`{a}': not a valid identifier");
                    }
                    let v = v.or_else(|| self.get(k)).unwrap_or_default();
                    self.set(k, &v, true);
                }
                0
            }
            "unset" => {
                for a in args {
                    self.vars.remove(a);
                }
                0
            }
            "exit" => {
                let code = match args.first() {
                    Some(n) => match n.parse::<i32>() {
                        Ok(n) => n & 0xFF,
                        Err(_) => fail!("{n}: numeric argument required"),
                    },
                    None => self.status,
                };
                self.exit = Some(code);
                code
            }
            "help" => {
                let _ = writeln!(out, "wlinux sh builtins:");
                for (name, help) in BUILTINS {
                    let _ = writeln!(out, "  {name:<8} {help}");
                }
                let _ = writeln!(
                    out,
                    "Syntax: a | b, a && b, a || b, a; b, a &, < > >> 2> 2>&1, 'q' \"q\" \\x,\n\
                     $VAR ${{VAR}} ${{VAR:-def}} $? $$ $! $1 $@, ~, * ? [..], $(cmd), `cmd`.\n\
                     Other commands are programs in $PATH (/bin): try 'ls /bin'."
                );
                0
            }
            "history" => {
                if args.first().is_some_and(|a| a == "-c") {
                    self.history.clear();
                    if let Some(f) = self.history_file() {
                        let _ = std::fs::write(f, "");
                    }
                    return 0;
                }
                for (i, h) in self.history.iter().enumerate() {
                    let _ = writeln!(out, "{:5}  {h}", i + 1);
                }
                0
            }
            "type" => {
                let mut st = 0;
                for a in args {
                    if BUILTINS.iter().any(|b| b.0 == a) {
                        let _ = writeln!(out, "{a} is a shell builtin");
                    } else if let Some(p) = self.find_command(a) {
                        let _ = writeln!(out, "{a} is {p}");
                    } else {
                        let _ = writeln!(err, "sh: type: {a}: not found");
                        st = 1;
                    }
                }
                st
            }
            "source" | "." => {
                let Some(file) = args.first() else { fail!("filename argument required") };
                match std::fs::read_to_string(self.abs(file)) {
                    Ok(src) => self.run_str(&src),
                    Err(e) => fail!("{file}: {}", errmsg(&e)),
                }
            }
            "jobs" => {
                self.reap_quietly();
                for j in &self.jobs {
                    let _ = writeln!(out, "[{}]  {:<10}{} &", j.id, "Running", j.text);
                }
                0
            }
            "wait" => {
                let targets = if args.is_empty() {
                    self.jobs.iter().flat_map(|j| j.pids.iter().map(|p| p.0)).collect()
                } else {
                    match self.pids_of(args) {
                        Ok(p) => p,
                        Err(e) => fail!("{e}"),
                    }
                };
                let mut st = 0;
                for pid in targets {
                    if let Ok((_, s)) = proc::wait(pid, false) {
                        st = s;
                        for j in &mut self.jobs {
                            for p in &mut j.pids {
                                if p.0 == pid {
                                    p.1 = Some(s);
                                }
                            }
                        }
                    }
                }
                self.jobs.retain(|j| j.pids.iter().any(|p| p.1.is_none()));
                st
            }
            "kill" => {
                let (sig, rest) = match args.first().and_then(|a| a.strip_prefix('-')) {
                    Some("l") => {
                        let _ = writeln!(out, "1) SIGHUP 2) SIGINT 9) SIGKILL 15) SIGTERM");
                        return 0;
                    }
                    Some("s") => match args.get(1).and_then(|s| signal_number(s)) {
                        Some(s) => (s, &args[2.min(args.len())..]),
                        None => fail!("invalid signal"),
                    },
                    Some(s) => match signal_number(s) {
                        Some(n) => (n, &args[1..]),
                        None => fail!("{s}: invalid signal"),
                    },
                    None => (proc::SIGTERM, args),
                };
                if rest.is_empty() {
                    fail!("usage: kill [-SIG] PID|%JOB...");
                }
                let pids = match self.pids_of(rest) {
                    Ok(p) => p,
                    Err(e) => fail!("{e}"),
                };
                let mut st = 0;
                for pid in pids {
                    if let Err(e) = proc::kill(pid, sig) {
                        let _ = writeln!(err, "sh: kill: ({pid}) - {e}");
                        st = 1;
                    }
                }
                st
            }
            _ => 127,
        }
    }

    fn reap_quietly(&mut self) {
        let i = self.interactive;
        self.interactive = false;
        self.reap_jobs();
        self.interactive = i;
    }

    /// Pids named by `PID` or `%JOB` arguments.
    fn pids_of(&self, args: &[String]) -> Result<Vec<Pid>, String> {
        let mut out = Vec::new();
        for a in args {
            if let Some(j) = a.strip_prefix('%') {
                let job = if matches!(j, "" | "%" | "+") {
                    self.jobs.last()
                } else {
                    j.parse::<usize>().ok().and_then(|n| self.jobs.iter().find(|x| x.id == n))
                };
                match job {
                    Some(job) => out.extend(job.pids.iter().map(|p| p.0)),
                    None => return Err(format!("{a}: no such job")),
                }
            } else {
                match a.parse::<Pid>() {
                    Ok(p) if p > 0 => out.push(p),
                    _ => return Err(format!("{a}: arguments must be process or job IDs")),
                }
            }
        }
        Ok(out)
    }

    pub fn history_file(&self) -> Option<String> {
        self.get("HOME").map(|h| format!("{}/.sh_history", h.trim_end_matches('/')))
    }

    /// Record a command line in memory and in ~/.sh_history.
    pub fn add_history(&mut self, line: &str) {
        let line = line.trim().replace('\n', " ");
        if line.is_empty() || self.history.last() == Some(&line) {
            return;
        }
        if let Some(f) = self.history_file() {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
                let _ = writeln!(f, "{line}");
            }
        }
        self.history.push(line);
        if self.history.len() > 1000 {
            self.history.drain(..self.history.len() - 1000);
        }
    }

    pub fn load_history(&mut self) {
        if let Some(Ok(text)) = self.history_file().map(std::fs::read_to_string) {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let skip = lines.len().saturating_sub(1000);
            self.history = lines[skip..].iter().map(|s| s.to_string()).collect();
        }
    }

    /// The expanded PS1 (default `\u@\h:\w\$ `).
    pub fn prompt(&self) -> String {
        let ps1 = self.get("PS1").unwrap_or_else(|| "\\u@\\h:\\w\\$ ".into());
        let home = self.get("HOME").unwrap_or_default();
        let w = match self.cwd.strip_prefix(home.as_str()) {
            Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
            _ => self.cwd.clone(),
        };
        let mut out = String::new();
        let mut it = ps1.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('u') => out.push_str(&self.get("USER").unwrap_or_else(|| "user".into())),
                Some('h' | 'H') => out.push_str("wlinux"),
                Some('w') => out.push_str(&w),
                Some('W') => out.push_str(if w == "~" || self.cwd == "/" { &w } else { w.rsplit('/').next().unwrap_or("") }),
                Some('$') => out.push('$'),
                Some('n') => out.push('\n'),
                Some('e') => out.push('\x1b'),
                Some('[' | ']') => {}
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        }
        out
    }

    /// Tab completion for the text before the cursor: (start of the word
    /// being completed, candidates with a trailing ' ' or '/').
    pub fn complete(&self, before: &str) -> (usize, Vec<String>) {
        let start = before.rfind([' ', '\t', '|', ';', '&', '<', '>']).map_or(0, |i| i + 1);
        let word = &before[start..];
        let head = before[..start].trim_end();
        let command_pos = head.is_empty() || head.ends_with(['|', ';', '&']);
        let mut out = Vec::new();
        if command_pos && !word.contains('/') {
            let mut names: Vec<String> = BUILTINS.iter().map(|b| b.0.to_string()).collect();
            let path = self.get("PATH").unwrap_or_else(|| "/bin".into());
            for dir in path.split(':').filter(|d| !d.is_empty()) {
                if let Ok(rd) = std::fs::read_dir(self.abs(dir)) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().into_owned();
                        names.push(n.strip_suffix(".wasm").unwrap_or(&n).to_string());
                    }
                }
            }
            names.sort();
            names.dedup();
            out = names.into_iter().filter(|n| n.starts_with(word)).map(|n| n + " ").collect();
        } else {
            let (dir_part, prefix) = word.rsplit_once('/').map_or(("", word), |(d, p)| (d, p));
            let dir_display = if word.contains('/') { format!("{dir_part}/") } else { String::new() };
            let dir_real = if let Some(rest) = dir_display.strip_prefix('~') {
                self.abs(&format!("{}{rest}", self.get("HOME").unwrap_or_default()))
            } else if dir_display.is_empty() {
                self.cwd.clone()
            } else {
                self.abs(&dir_display)
            };
            if let Ok(rd) = std::fs::read_dir(&dir_real) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with(prefix) && (!n.starts_with('.') || prefix.starts_with('.')) {
                        let is_dir = std::fs::metadata(format!("{dir_real}/{n}")).is_ok_and(|m| m.is_dir());
                        out.push(format!("{dir_display}{n}{}", if is_dir { "/" } else { " " }));
                    }
                }
            }
            out.sort();
        }
        (start, out)
    }
}

impl Env for Shell {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "?" => Some(self.status.to_string()),
            "$" => Some(proc::getpid().to_string()),
            "#" => Some(self.params.len().saturating_sub(1).to_string()),
            "!" => self.last_bg.map(|p| p.to_string()),
            n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => self.params.get(n.parse::<usize>().ok()?).cloned(),
            n => self.get(n),
        }
    }

    fn params(&self) -> Vec<String> {
        self.params.iter().skip(1).cloned().collect()
    }

    fn subst(&mut self, src: &str) -> String {
        let script = match parse::parse(src) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("sh: $(...): {}", syntax_msg(&e));
                return String::new();
            }
        };
        self.captures.push(Vec::new());
        let io = Io([Slot::Fd(0), Slot::Capture, Slot::Fd(2)]);
        let saved = self.status;
        self.run_items(&script.items, &io);
        let st = self.status;
        self.status = if st != 0 { st } else { saved };
        let out = self.captures.pop().unwrap_or_default();
        String::from_utf8_lossy(&out).into_owned()
    }

    fn home(&self) -> String {
        self.get("HOME").unwrap_or_else(|| "/home/user".into())
    }

    fn cwd(&self) -> String {
        self.cwd.clone()
    }
}

fn is_link(p: &str) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

pub fn syntax_msg(e: &parse::ParseError) -> String {
    match e {
        parse::ParseError::Incomplete => "syntax error: unexpected end of input".into(),
        parse::ParseError::Syntax(m) => format!("syntax error: {m}"),
    }
}

fn status_word(st: i32) -> String {
    match st {
        0 => "Done".into(),
        130 => "Interrupt".into(),
        137 => "Killed".into(),
        143 => "Terminated".into(),
        n => format!("Exit {n}"),
    }
}

fn signal_number(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse::<u32>() {
        return (1..=64).contains(&n).then_some(n);
    }
    let up = s.to_ascii_uppercase();
    match up.strip_prefix("SIG").unwrap_or(&up) {
        "HUP" => Some(1),
        "INT" => Some(2),
        "KILL" => Some(9),
        "TERM" => Some(15),
        _ => None,
    }
}

/// Reconstructed text of a pipeline, for the job list.
fn pipeline_text(p: &Pipeline) -> String {
    let words: Vec<String> = p
        .cmds
        .iter()
        .map(|c| {
            c.words
                .iter()
                .map(|w| {
                    w.0.iter()
                        .map(|part| match part {
                            parse::Part::Lit(s) | parse::Part::Quoted(s) => s.clone(),
                            parse::Part::Var { name, .. } => format!("${name}"),
                            parse::Part::Cmd { src, .. } => format!("$({src})"),
                            parse::Part::Tilde => "~".into(),
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    words.join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> Shell {
        let mut sh = Shell::new(vec!["sh".into(), "a1".into(), "b2".into()]);
        sh.set("HOME", "/home/user", true);
        sh.set("USER", "user", true);
        sh.vars.remove("PS1");
        sh
    }

    fn builtin(sh: &mut Shell, line: &str) -> (i32, String, String) {
        let argv: Vec<String> = line.split(' ').map(String::from).collect();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let st = sh.builtin(&argv, &mut o, &mut e);
        (st, String::from_utf8(o).unwrap(), String::from_utf8(e).unwrap())
    }

    #[test]
    fn paths() {
        assert_eq!(normalize("/home/user", "../x/./y//"), "/home/x/y");
        assert_eq!(normalize("/a", "/../../b"), "/b");
        assert_eq!(normalize("/", "."), "/");
        assert_eq!(normalize("/a/b", ".."), "/a");
    }

    #[test]
    fn variables_and_specials() {
        let mut sh = shell();
        sh.run_str("X=5; Y=$X$1");
        assert_eq!(sh.get("Y").as_deref(), Some("5a1"));
        assert!(!sh.vars["Y"].exported);
        builtin(&mut sh, "export Y Z=3");
        assert!(sh.vars["Y"].exported && sh.vars["Z"].exported);
        assert!(sh.env_list(&[]).contains(&"Z=3".to_string()));
        assert!(sh.env_list(&[("Z".into(), "9".into())]).contains(&"Z=9".to_string()));
        builtin(&mut sh, "unset Z");
        assert_eq!(sh.get("Z"), None);
        assert_eq!(sh.var("#").as_deref(), Some("2"));
        assert_eq!(sh.var("0").as_deref(), Some("sh"));
        assert_eq!(builtin(&mut sh, "export 1x").0, 1);
    }

    #[test]
    fn cd_and_pwd() {
        let mut sh = shell();
        let tmp = std::env::temp_dir();
        let t = tmp.to_str().unwrap().trim_end_matches('/').to_string();
        assert_eq!(builtin(&mut sh, &format!("cd {t}")).0, 0);
        assert_eq!(sh.cwd, t);
        assert_eq!(builtin(&mut sh, "pwd").1, format!("{t}\n"));
        assert_eq!(builtin(&mut sh, "cd ..").0, 0);
        assert_eq!(sh.cwd, normalize(&t, ".."));
        assert_eq!(builtin(&mut sh, "cd -").1, format!("{t}\n"));
        assert_eq!(sh.cwd, t);
        let (st, _, err) = builtin(&mut sh, "cd /no/such/dir");
        assert_eq!(st, 1);
        assert!(err.contains("No such file or directory"), "{err}");
        assert_eq!(sh.get("PWD").as_deref(), Some(t.as_str()));
    }

    #[test]
    fn and_or_exit_and_status() {
        let mut sh = shell();
        // Spawning fails on the host (no runtime): status 127.
        assert_eq!(sh.run_str("nosuchcommand"), 127);
        assert_eq!(sh.run_str(": && X=1"), 0);
        assert_eq!(sh.get("X").as_deref(), Some("1"));
        sh.run_str("nosuchcommand || Y=2; nosuchcommand && Z=3");
        assert_eq!(sh.get("Y").as_deref(), Some("2"));
        assert_eq!(sh.get("Z"), None);
        assert_eq!(sh.run_str("! :"), 1);
        sh.run_str("exit 3; X=after");
        assert_eq!(sh.exit, Some(3));
        assert_eq!(sh.get("X").as_deref(), Some("1"));
    }

    #[test]
    fn builtin_redirection_and_capture() {
        let mut sh = shell();
        let dir = std::env::temp_dir().join(format!("wlx-sh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_str().unwrap().to_string();
        sh.run_str(&format!("cd {d}; pwd > out.txt; pwd >> out.txt; type cd 2>/dev/null >>out.txt"));
        let text = std::fs::read_to_string(dir.join("out.txt")).unwrap();
        assert_eq!(text, format!("{d}\n{d}\ncd is a shell builtin\n"));
        sh.run_str("D=$(pwd)/x; E=\"$(type cd type)\"");
        assert_eq!(sh.get("D"), Some(format!("{d}/x")));
        assert_eq!(sh.get("E").as_deref(), Some("cd is a shell builtin\ntype is a shell builtin"));
        // Redirect errors are reported and fail the command.
        assert_eq!(sh.run_str("pwd < missing.txt"), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prompt_and_misc_builtins() {
        let mut sh = shell();
        sh.cwd = "/home/user/docs".into();
        assert_eq!(sh.prompt(), "user@wlinux:~/docs$ ");
        sh.cwd = "/tmp".into();
        sh.set("PS1", "\\e[1m\\W\\e[0m\\$ ", false);
        assert_eq!(sh.prompt(), "\x1b[1mtmp\x1b[0m$ ");
        assert!(builtin(&mut sh, "help").1.contains("history"));
        assert_eq!(builtin(&mut sh, "type nosuch").0, 1);
        assert_eq!(builtin(&mut sh, "kill -BOGUS 1").0, 1);
        assert_eq!(builtin(&mut sh, "kill %3").2, "sh: kill: %3: no such job\n");
        assert_eq!(builtin(&mut sh, "exit x").0, 1);
        assert_eq!(signal_number("sigkill"), Some(9));
    }

    #[test]
    fn completion() {
        let mut sh = shell();
        let dir = std::env::temp_dir().join(format!("wlx-comp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("bin/coreutils.wasm"), "").unwrap();
        std::fs::write(dir.join("bin/cat"), "").unwrap();
        std::fs::write(dir.join("docs/notes.txt"), "").unwrap();
        let d = dir.to_str().unwrap().to_string();
        sh.set("PATH", &format!("{d}/bin"), true);
        sh.cwd = d.clone();
        assert_eq!(sh.complete("ca"), (0, vec!["cat ".to_string()]));
        assert_eq!(sh.complete("ls | co").1, vec!["coreutils ".to_string()]);
        assert_eq!(sh.complete("cat do"), (4, vec!["docs/".to_string()]));
        assert_eq!(sh.complete("cat docs/n"), (4, vec!["docs/notes.txt ".to_string()]));
        assert_eq!(sh.complete("ls bin/").1, vec!["bin/cat ".to_string(), "bin/coreutils.wasm ".to_string()]);
        assert_eq!(sh.find_command("cat"), Some(format!("{d}/bin/cat")));
        assert_eq!(sh.find_command("coreutils"), Some(format!("{d}/bin/coreutils.wasm")));
        assert_eq!(sh.find_command("docs"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn history_is_saved() {
        let mut sh = shell();
        let dir = std::env::temp_dir().join(format!("wlx-hist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        sh.set("HOME", dir.to_str().unwrap(), true);
        sh.add_history("ls -l");
        sh.add_history("ls -l");
        sh.add_history("echo a |\nwc");
        let mut sh2 = shell();
        sh2.set("HOME", dir.to_str().unwrap(), true);
        sh2.load_history();
        assert_eq!(sh2.history, vec!["ls -l".to_string(), "echo a | wc".to_string()]);
        assert_eq!(builtin(&mut sh2, "history").1, "    1  ls -l\n    2  echo a | wc\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
