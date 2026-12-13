//! Questions on the terminal. There is no /dev/tty here: without a terminal
//! on stdin nothing can be asked, and the caller gets `None`.

use std::fs::File;
use std::io::{IsTerminal, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use zeroize::Zeroizing;

/// 128 + SIGINT, as if Ctrl-C had ended the program.
const INTERRUPTED: i32 = 130;

/// Stdin without std's buffer, which would hide bytes from `lnx::net::poll`.
pub fn stdin() -> ManuallyDrop<File> {
    // SAFETY: fd 0 stays open for the whole program, and ManuallyDrop keeps
    // this File from closing it.
    ManuallyDrop::new(unsafe { File::from_raw_fd(0) })
}

/// Raw mode until dropped.
pub struct Raw;

impl Raw {
    pub fn on() -> Raw {
        let _ = lnx::tty::set_raw(0, true);
        Raw
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = lnx::tty::set_raw(0, false);
    }
}

/// A line with echo.
pub fn line(question: &str) -> Option<String> {
    read(question, false).map(|s| s.to_string())
}

/// A line without echo.
pub fn secret(question: &str) -> Option<Zeroizing<String>> {
    read(question, true)
}

fn read(question: &str, hidden: bool) -> Option<Zeroizing<String>> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    // Before the question, so nothing typed in answer to it is ever shown.
    let raw = hidden.then(Raw::on);
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    // Never reallocated (the limit is below), so no copies of it are left.
    let mut buf = Zeroizing::new(Vec::<u8>::with_capacity(1024));
    let mut b = [0u8];
    let done = loop {
        match stdin().read(&mut b) {
            Ok(1) => {}
            _ => break false,
        }
        match b[0] {
            b'\r' | b'\n' => break true,
            // The terminal does these itself unless it is in raw mode.
            3 if hidden => {
                drop(raw);
                eprintln!();
                std::process::exit(INTERRUPTED);
            }
            4 if hidden && buf.is_empty() => break false,
            0x15 if hidden => buf.clear(),
            0x7f | 8 if hidden => while buf.pop().is_some_and(|b| b & 0xC0 == 0x80) {},
            c if buf.len() < buf.capacity() => buf.push(c),
            _ => {}
        }
    };
    drop(raw);
    if hidden || !done {
        eprintln!();
    }
    if !done {
        return None;
    }
    std::str::from_utf8(&buf).ok().map(|s| Zeroizing::new(s.to_string()))
}
