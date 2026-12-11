//! /bin/sh: a small POSIX-like shell for wlinux.
//!
//!   sh [-l] [-i]                 interactive (or reads a script from stdin)
//!   sh -c 'COMMANDS' [NAME ARGS] run a string
//!   sh SCRIPT [ARGS]             run a file
//!
//! -l (login) first runs /etc/profile and ~/.profile.

mod edit;
mod expand;
mod parse;
mod shell;

use edit::{Action, Decoder, Editor};
use parse::ParseError;
use shell::Shell;
use std::io::{IsTerminal, Read, Write};

const USAGE: &str = "Usage: sh [-l] [-i] [-c COMMANDS [NAME [ARG]...] | SCRIPT [ARG]...]";

enum Line {
    Text(String),
    Interrupt,
    Eof,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (mut login, mut force_interactive, mut command) = (false, false, None);
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-l" | "--login" => login = true,
            "-i" => force_interactive = true,
            "-c" => {
                let Some(c) = args.get(i + 1) else {
                    eprintln!("sh: -c: option requires an argument");
                    std::process::exit(2);
                };
                command = Some(c.clone());
                i += 2;
                break;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "--" => {
                i += 1;
                break;
            }
            a if a.starts_with('-') && a.len() > 1 => {
                eprintln!("sh: {a}: invalid option\n{USAGE}");
                std::process::exit(2);
            }
            _ => break,
        }
        i += 1;
    }
    let rest = &args[i.min(args.len())..];
    let stdin_tty = std::io::stdin().is_terminal();

    let params = match (&command, rest.first()) {
        (_, Some(_)) => rest.to_vec(),
        _ => vec![args.first().cloned().unwrap_or_else(|| "sh".into())],
    };
    let mut sh = Shell::new(params);
    sh.tty = stdin_tty;
    sh.interactive = command.is_none() && rest.is_empty() && (force_interactive || stdin_tty);

    if login {
        let home = sh.get("HOME").unwrap_or_default();
        for f in ["/etc/profile".to_string(), format!("{home}/.profile")] {
            if let Ok(src) = std::fs::read_to_string(&f) {
                sh.run_str(&src);
            }
        }
        if sh.interactive {
            if let Ok(motd) = std::fs::read_to_string("/etc/motd") {
                print!("{motd}");
            }
        }
    }

    if let Some(c) = command {
        sh.run_str(&c);
    } else if let Some(script) = rest.first() {
        match std::fs::read_to_string(sh.abs(script)) {
            Ok(src) => {
                sh.run_str(&src);
            }
            Err(e) => {
                eprintln!("sh: {script}: {}", e.to_string().split(" (os error").next().unwrap_or(""));
                std::process::exit(127);
            }
        }
    } else if sh.interactive {
        interactive(&mut sh);
    } else {
        let mut src = String::new();
        let _ = std::io::stdin().read_to_string(&mut src);
        sh.run_str(&src);
    }
    let _ = std::io::stdout().flush();
    std::process::exit(sh.exit.unwrap_or(sh.status));
}

fn interactive(sh: &mut Shell) {
    sh.load_history();
    let mut keys = Decoder::default();
    let mut pending = String::new();
    while sh.exit.is_none() {
        sh.reap_jobs();
        let prompt = if pending.is_empty() { sh.prompt() } else { sh.get("PS2").unwrap_or_else(|| "> ".into()) };
        match read_line(sh, &mut keys, &prompt) {
            Line::Eof if pending.is_empty() => {
                eprintln!("exit");
                break;
            }
            Line::Eof | Line::Interrupt => {
                pending.clear();
                sh.status = 130;
            }
            Line::Text(l) => {
                pending.push_str(&l);
                pending.push('\n');
                match parse::parse(&pending) {
                    Err(ParseError::Incomplete) => continue,
                    Err(e) => {
                        eprintln!("sh: {}", shell::syntax_msg(&e));
                        sh.status = 2;
                    }
                    Ok(script) => {
                        sh.add_history(&pending);
                        sh.run_script(&script);
                    }
                }
                pending.clear();
            }
        }
    }
}

fn read_line(sh: &Shell, keys: &mut Decoder, prompt: &str) -> Line {
    if lnx::tty::set_raw(0, true).is_err() {
        return read_cooked(prompt);
    }
    let line = edit_line(sh, keys, prompt);
    let _ = lnx::tty::set_raw(0, false);
    line
}

/// Without a raw-capable terminal: plain line input.
fn read_cooked(prompt: &str) -> Line {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => Line::Eof,
        Ok(_) => Line::Text(line.trim_end_matches(['\n', '\r']).to_string()),
    }
}

fn out(s: &str) {
    let mut o = std::io::stdout();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn draw(prompt: &str, ed: &Editor, row: &mut usize) {
    let cols = lnx::tty::size(1).map_or(80, |(c, _)| c as usize);
    let (s, r) = edit::render(prompt, &ed.buf, ed.pos, cols, *row);
    *row = r;
    out(&s);
}

fn edit_line(sh: &Shell, keys: &mut Decoder, prompt: &str) -> Line {
    let mut ed = Editor::new(sh.history.len());
    let mut row = 0;
    draw(prompt, &ed, &mut row);
    let mut buf = [0u8; 256];
    loop {
        while let Some(k) = keys.next() {
            match ed.key(k, &sh.history) {
                Action::Redraw => draw(prompt, &ed, &mut row),
                Action::Submit | Action::Interrupt | Action::Eof => {
                    // Leave the cursor after the line before moving on.
                    ed.pos = ed.buf.len();
                    draw(prompt, &ed, &mut row);
                    return match k {
                        edit::Key::Interrupt => {
                            out("^C\r\n");
                            Line::Interrupt
                        }
                        edit::Key::Eof => {
                            out("\r\n");
                            Line::Eof
                        }
                        _ => {
                            out("\r\n");
                            Line::Text(ed.line())
                        }
                    };
                }
                Action::ClearScreen => {
                    out("\x1b[H\x1b[2J");
                    row = 0;
                    draw(prompt, &ed, &mut row);
                }
                Action::Complete => {
                    complete(sh, &mut ed, prompt, &mut row);
                    draw(prompt, &ed, &mut row);
                }
            }
        }
        match std::io::stdin().read(&mut buf) {
            Ok(0) | Err(_) => return Line::Eof,
            Ok(n) => keys.push(&buf[..n]),
        }
    }
}

fn complete(sh: &Shell, ed: &mut Editor, prompt: &str, row: &mut usize) {
    let before: String = ed.buf[..ed.pos].iter().collect();
    let (start, cands) = sh.complete(&before);
    let typed = before[start..].chars().count();
    let replace = |ed: &mut Editor, with: &str| {
        let from = ed.pos - typed;
        ed.buf.drain(from..ed.pos);
        ed.pos = from;
        ed.insert(with);
    };
    match cands.len() {
        0 => out("\x07"),
        1 => replace(ed, &cands[0]),
        _ => {
            let common = edit::common_prefix(&cands);
            if common.chars().count() > typed {
                replace(ed, &common);
                return;
            }
            // List the choices under the line, then redraw it.
            let names: Vec<String> = cands
                .iter()
                .map(|c| {
                    let c = c.trim_end_matches(' ');
                    let base = c.trim_end_matches('/').rsplit('/').next().unwrap_or(c);
                    if c.ends_with('/') { format!("{base}/") } else { base.to_string() }
                })
                .collect();
            let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(1) + 2;
            let cols = lnx::tty::size(1).map_or(80, |(c, _)| c as usize);
            let per_row = (cols / width).max(1);
            let pos = ed.pos;
            ed.pos = ed.buf.len();
            draw(prompt, ed, row);
            ed.pos = pos;
            let mut text = String::from("\r\n");
            for (k, n) in names.iter().enumerate() {
                text.push_str(&format!("{n:<width$}"));
                if (k + 1) % per_row == 0 || k + 1 == names.len() {
                    text.push_str("\r\n");
                }
            }
            out(&text);
            *row = 0;
        }
    }
}
