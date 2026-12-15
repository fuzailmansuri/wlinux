// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! One more terminal in Linux, for the "+" of the app's terminals
//! (crates/jni/src/linux.rs). The app starts this with a call; it calls the app
//! back at the router, waits for the terminal's size, then runs the user's login
//! shell in a terminal of its own and passes the bytes on until either end closes.
//! scripts/kernel builds it for Linux and puts it there as /usr/libexec/wlinux-term.
//!
//! From the app come packets: INPUT, a length (u16) and that many bytes, or SIZE
//! with columns and rows (u16 each). To the app go the terminal's bytes as they are.

use std::ffi::c_int;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::Command;

const INPUT: u8 = 0;
const SIZE: u8 = 1;
/// The app, at the router's address: the third of its lines (crates/machine/src/calls.rs).
const APP: &str = "10.0.2.2:567";

// Linux's numbers, the same on arm64 and x86-64.
const O_NOCTTY: c_int = 0o400;
const TIOCSCTTY: c_int = 0x540e;
const TIOCSWINSZ: c_int = 0x5414;
const TIOCGPTN: c_int = 0x8004_5430_u32 as c_int;
const TIOCSPTLCK: c_int = 0x4004_5431;
const SIG_DFL: usize = 0;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_int, ...) -> c_int;
    fn setsid() -> c_int;
    fn signal(number: c_int, handler: usize) -> usize;
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn main() {
    // Linux started this without a terminal, so there is no one to tell: the app
    // sees the connection end.
    let _ = run();
}

fn run() -> io::Result<()> {
    let app = TcpStream::connect(APP)?;
    let mut from_app = BufReader::new(app.try_clone()?);
    let open = |path: &str| OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY).open(path);
    let master = open("/dev/ptmx")?;
    let mut number: c_int = 0;
    // SAFETY: a terminal of ours, and what these two take.
    unsafe {
        check(ioctl(master.as_raw_fd(), TIOCSPTLCK, &0 as *const c_int))?;
        check(ioctl(master.as_raw_fd(), TIOCGPTN, &mut number as *mut c_int))?;
    }
    let terminal = open(&format!("/dev/pts/{number}"))?;

    // The shell starts at the right size. What is typed meanwhile waits for it.
    while !packet(&mut from_app, &master)? {}
    // The user's, as the first terminal's login set them.
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let name = shell.rsplit('/').next().unwrap_or("sh");
    let mut command = Command::new(&shell);
    command.arg0(format!("-{name}")).current_dir(std::env::var_os("HOME").unwrap_or("/".into()));
    command.stdin(terminal.try_clone()?).stdout(terminal.try_clone()?).stderr(terminal);
    // SAFETY: between fork and exec, only calls that are safe there.
    unsafe {
        command.pre_exec(|| {
            // Linux starts this in the background, where Ctrl+C and others are
            // ignored, and the shell would pass that on to every program.
            for number in 1..32 {
                signal(number, SIG_DFL);
            }
            check(setsid())?;
            check(ioctl(0, TIOCSCTTY, 0))
        });
    }
    command.spawn()?;
    // Our copies of its terminal closed: the shell's end is then the only one.
    drop(command);

    let (mut to_app, mut output) = (app, master.try_clone()?);
    std::thread::spawn(move || {
        // Until the shell has ended.
        let _ = io::copy(&mut output, &mut to_app);
        let _ = to_app.shutdown(Shutdown::Both);
        std::process::exit(0);
    });
    // Until the app closes the window, which ends the shell.
    loop {
        packet(&mut from_app, &master)?;
    }
}

/// Carries out the app's next packet. True if it was the size.
fn packet(app: &mut impl Read, mut master: &File) -> io::Result<bool> {
    let mut kind = [0];
    app.read_exact(&mut kind)?;
    match kind[0] {
        INPUT => {
            let mut bytes = vec![0; usize::from(word(app)?)];
            app.read_exact(&mut bytes)?;
            master.write_all(&bytes)?;
            Ok(false)
        }
        SIZE => {
            let (cols, rows) = (word(app)?, word(app)?);
            // struct winsize: rows, columns, then pixels, which no one uses.
            let size = [rows, cols, 0, 0];
            // SAFETY: as above.
            check(unsafe { ioctl(master.as_raw_fd(), TIOCSWINSZ, size.as_ptr()) })?;
            Ok(true)
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn word(app: &mut impl Read) -> io::Result<u16> {
    let mut bytes = [0; 2];
    app.read_exact(&mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}
