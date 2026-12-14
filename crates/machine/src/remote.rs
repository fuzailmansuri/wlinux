// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! A machine in a process of its own, driven through a socket ([`crate::cable`]).
//! On Android the machine's end is in an isolated process, which can open no
//! file and no network connection: it has only what the app passes to it.
//!
//! The first byte of a packet says what it is. To the machine: INPUT and bytes,
//! SIZE with columns and rows (u16 each), SYNC, STOP. From it: OUTPUT and bytes,
//! ENDED and a reason, which is empty if nothing went wrong.

use crate::{Bundle, Config, Disk, Exit, Handle, IRQ_SYNC, engine, run};
use flate2::read::GzDecoder;
use std::io::{self, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixDatagram;
use std::sync::Arc;
use std::time::Duration;
use wasmtime::{Module, Result};

const INPUT: u8 = 0;
const SIZE: u8 = 1;
const SYNC: u8 = 2;
const STOP: u8 = 3;
const OUTPUT: u8 = 0;
const ENDED: u8 = 1;

/// Data bytes in a packet.
const CHUNK: usize = 16 << 10;
/// What a stopping machine gets to write its files to the disk.
const SYNC_TIME: Duration = Duration::from_secs(2);

/// The app's end.
pub struct Remote(UnixDatagram);

impl Remote {
    pub fn new(socket: UnixDatagram) -> Remote {
        Remote(socket)
    }

    // A machine that has ended takes nothing more, which is no error here.

    pub fn input(&self, bytes: &[u8]) {
        for chunk in bytes.chunks(CHUNK) {
            let _ = self.0.send(&[&[INPUT], chunk].concat());
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let [a, b] = cols.to_le_bytes();
        let [c, d] = rows.to_le_bytes();
        let _ = self.0.send(&[SIZE, a, b, c, d]);
    }

    /// Asks Linux to write everything to its disk, in case Android ends the app.
    pub fn sync(&self) {
        let _ = self.0.send(&[SYNC]);
    }

    /// Writes everything to the disk, then ends the machine.
    pub fn stop(&self) {
        let _ = self.0.send(&[STOP]);
    }

    /// Passes the machine's output on until it ends. The reason is None if it
    /// was lost: the machine's process died.
    pub fn wait(&self, mut output: impl FnMut(&[u8])) -> Option<String> {
        let mut buf = vec![0; 1 + CHUNK];
        loop {
            match self.0.recv(&mut buf) {
                Ok(n @ 1..) if buf[0] == OUTPUT => output(&buf[1..n]),
                Ok(n @ 1..) => return Some(String::from_utf8_lossy(&buf[1..n]).into_owned()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => return None,
            }
        }
    }
}

/// The machine's end: runs it until it ends. `kernel` is what
/// examples/precompile.rs wrote for this processor, `bundle` its boot.wasm.
pub fn serve(
    console: UnixDatagram,
    kernel: impl Read,
    bundle: &[u8],
    disks: Vec<Disk>,
    net: UnixDatagram,
    memory_mib: u32,
    time_zone: &str,
) {
    let console = Arc::new(console);
    let reason = match boot(&console, kernel, bundle, disks, net, memory_mib, time_zone) {
        Ok(Exit::Panic(message)) => format!("Linux crashed: {message}"),
        Ok(_) => String::new(),
        Err(e) => format!("Linux failed: {e:#}"),
    };
    let reason = &reason.as_bytes()[..reason.len().min(CHUNK)];
    let _ = console.send(&[&[ENDED], reason].concat());
    // Ends the thread in `boot`, which holds the socket too.
    let _ = console.shutdown(Shutdown::Both);
}

fn boot(
    console: &Arc<UnixDatagram>,
    kernel: impl Read,
    bundle: &[u8],
    disks: Vec<Disk>,
    net: UnixDatagram,
    memory_mib: u32,
    time_zone: &str,
) -> Result<Exit> {
    let handle = Handle::default();
    let (from_app, control) = (console.clone(), handle.clone());
    std::thread::Builder::new().name("linux-console".into()).spawn(move || {
        let mut buf = vec![0; 1 + CHUNK];
        loop {
            match from_app.recv(&mut buf) {
                Ok(n @ 1..) => match buf[..n] {
                    [INPUT, ref bytes @ ..] => control.send_input(bytes),
                    [SIZE, a, b, c, d] => control.resize(u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d])),
                    [SYNC] => control.raise(IRQ_SYNC),
                    _ => break,
                },
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => break, // the app is gone
            }
        }
        control.raise(IRQ_SYNC);
        std::thread::sleep(SYNC_TIME);
        control.stop();
    })?;

    let mut code = Vec::new();
    GzDecoder::new(kernel).read_to_end(&mut code)?;
    // SAFETY: the app passes a file of its own package.
    let module = unsafe { Module::deserialize(&engine()?, &code)? };
    drop(code);
    let to_app = console.clone();
    let output = Box::new(move |bytes: &[u8]| {
        for chunk in bytes.chunks(CHUNK) {
            let _ = to_app.send(&[&[OUTPUT], chunk].concat());
        }
    });
    let mut bundle = Bundle::parse(bundle)?;
    bundle.set_time_zone(time_zone);
    run(&module, bundle, Config { memory_mib, disks, net: Some(net), output }, &handle)
}
