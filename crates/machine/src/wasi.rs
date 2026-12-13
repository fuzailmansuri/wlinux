// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// Copyright (c) 2026 Pooya Parsa <pooya@pi0.io>
//! The part of WASI preview 1 that the kernel imports: clocks, boot entropy,
//! the console, idling, the command line, and one read-only file, "initrd".
//! It is not the WASI that apps get: it opens nothing on the host.

use crate::{Exit, Host, bytes, parts};
use std::sync::PoisonError;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmtime::{Caller, Error, Linker, Result};

const SUCCESS: i32 = 0;
const AGAIN: i32 = 6;
const BADF: i32 = 8;
const INVAL: i32 = 28;
const NOENT: i32 = 44;

const STDIN: u32 = 0;
const STDOUT: u32 = 1;
const STDERR: u32 = 2;
/// The preopened "/", which holds only the initrd.
const ROOT: u32 = 3;
const INITRD: u32 = 4;

const MODULE: &str = "wasi_snapshot_preview1";
/// The kernel reports its panic message on stderr; only its end is kept.
const STDERR_KEPT: usize = 4096;

fn put_u32(mem: &mut [u8], addr: u64, v: u32) -> Result<()> {
    bytes(mem, addr, 4)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put_u64(mem: &mut [u8], addr: u64, v: u64) -> Result<()> {
    bytes(mem, addr, 8)?.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn get_u32(mem: &mut [u8], addr: u64) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(mem, addr, 4)?.try_into()?))
}

fn get_u64(mem: &mut [u8], addr: u64) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(mem, addr, 8)?.try_into()?))
}

/// A wasm32 pointer or size.
fn u(v: i32) -> u64 {
    u64::from(v as u32)
}

/// Entry `i` of an iovec array: address and length.
fn iovec(mem: &mut [u8], iovs: i32, i: u64) -> Result<(u64, u64)> {
    let at = u(iovs) + 8 * i;
    Ok((u64::from(get_u32(mem, at)?), u64::from(get_u32(mem, at + 4)?)))
}

impl Host {
    fn clock_ns(&self, id: i32) -> u64 {
        let t = if id == 0 {
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
        } else {
            self.start.elapsed()
        };
        t.as_nanos() as u64
    }
}

pub(crate) fn link(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap(MODULE, "args_sizes_get", |mut c: Caller<'_, Host>, argc: i32, size: i32| {
        let (mem, host) = parts(&mut c)?;
        put_u32(mem, u(argc), host.args.len() as u32)?;
        put_u32(mem, u(size), host.args.iter().map(|a| a.len() as u32).sum())?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "args_get", |mut c: Caller<'_, Host>, argv: i32, buf: i32| {
        let (mem, host) = parts(&mut c)?;
        let mut at = u(buf);
        for (i, a) in host.args.iter().enumerate() {
            put_u32(mem, u(argv) + 4 * i as u64, at as u32)?;
            bytes(mem, at, a.len() as u64)?.copy_from_slice(a);
            at += a.len() as u64;
        }
        Ok::<_, Error>(SUCCESS)
    })?;
    // The kernel reads the clock at the end of every slice and before it looks
    // at its interrupt word, so this is where interrupts and stops arrive.
    linker.func_wrap(MODULE, "clock_time_get", |mut c: Caller<'_, Host>, id: i32, _precision: i64, out: i32| {
        let (mem, host) = parts(&mut c)?;
        host.take_irqs(mem)?;
        put_u64(mem, u(out), host.clock_ns(id))?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "random_get", |mut c: Caller<'_, Host>, buf: i32, len: i32| {
        let (mem, _) = parts(&mut c)?;
        getrandom::fill(bytes(mem, u(buf), u(len))?).map_err(|e| Error::msg(e.to_string()))?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "sched_yield", |mut c: Caller<'_, Host>| {
        let (mem, host) = parts(&mut c)?;
        host.take_irqs(mem)?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "proc_exit", |mut c: Caller<'_, Host>, code: i32| -> Result<()> {
        let (_, host) = parts(&mut c)?;
        Err(match code {
            0 => Exit::PowerOff,
            1 => Exit::Halt,
            2 => Exit::Restart,
            _ => Exit::Panic(String::from_utf8_lossy(&host.stderr).trim().to_string()),
        }
        .into())
    })?;
    linker.func_wrap(MODULE, "fd_write", |mut c: Caller<'_, Host>, fd: i32, iovs: i32, n: i32, out: i32| {
        let (mem, host) = parts(&mut c)?;
        let mut total = 0;
        for i in 0..u(n) {
            let (p, len) = iovec(mem, iovs, i)?;
            let data = bytes(mem, p, len)?;
            match fd as u32 {
                STDOUT => (host.output)(data),
                STDERR => {
                    host.stderr.extend_from_slice(data);
                    let extra = host.stderr.len().saturating_sub(STDERR_KEPT);
                    host.stderr.drain(..extra);
                }
                _ => return Ok(BADF),
            }
            total += len;
        }
        put_u32(mem, u(out), total as u32)?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "fd_read", |mut c: Caller<'_, Host>, fd: i32, iovs: i32, n: i32, out: i32| {
        let (mem, host) = parts(&mut c)?;
        let mut total = 0;
        for i in 0..u(n) {
            let (p, len) = iovec(mem, iovs, i)?;
            let dst = bytes(mem, p, len)?;
            let got = match (fd as u32, &mut host.initrd_pos) {
                (STDIN, _) => {
                    let mut input = host.shared.input.lock().unwrap_or_else(PoisonError::into_inner);
                    let got = input.len().min(dst.len());
                    for (d, b) in dst.iter_mut().zip(input.drain(..got)) {
                        *d = b;
                    }
                    got
                }
                (INITRD, Some(pos)) => {
                    let got = (host.initrd.len() - *pos).min(dst.len());
                    dst[..got].copy_from_slice(&host.initrd[*pos..*pos + got]);
                    *pos += got;
                    got
                }
                _ => return Ok(BADF),
            };
            total += got;
            if (got as u64) < len {
                break;
            }
        }
        if total == 0 && n != 0 && fd as u32 == STDIN {
            return Ok(AGAIN);
        }
        put_u32(mem, u(out), total as u32)?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "fd_close", |mut c: Caller<'_, Host>, fd: i32| {
        let (_, host) = parts(&mut c)?;
        let open = fd as u32 == INITRD && host.initrd_pos.take().is_some();
        Ok::<_, Error>(if open { SUCCESS } else { BADF })
    })?;
    linker.func_wrap(MODULE, "fd_filestat_get", |mut c: Caller<'_, Host>, fd: i32, buf: i32| {
        let (mem, host) = parts(&mut c)?;
        // WASI file types: character device, directory, regular file.
        let (kind, size) = match fd as u32 {
            STDIN | STDOUT | STDERR => (2, 0),
            ROOT => (3, 0),
            INITRD if host.initrd_pos.is_some() => (4, host.initrd.len() as u64),
            _ => return Ok(BADF),
        };
        let st = bytes(mem, u(buf), 64)?;
        st.fill(0);
        st[16] = kind;
        st[24] = 1;
        st[32..40].copy_from_slice(&size.to_le_bytes());
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(MODULE, "fd_prestat_get", |mut c: Caller<'_, Host>, fd: i32, buf: i32| {
        if fd as u32 != ROOT {
            return Ok(BADF);
        }
        // Tag 0, a directory, with a one-byte name.
        put_u64(parts(&mut c)?.0, u(buf), 1 << 32)?;
        Ok::<_, Error>(SUCCESS)
    })?;
    linker.func_wrap(
        MODULE,
        "path_open",
        |mut c: Caller<'_, Host>,
         dir: i32,
         _dirflags: i32,
         path: i32,
         len: i32,
         _oflags: i32,
         _rights: i64,
         _inheriting: i64,
         _fdflags: i32,
         out: i32| {
            let (mem, host) = parts(&mut c)?;
            if dir as u32 != ROOT {
                return Ok(BADF);
            }
            if bytes(mem, u(path), u(len))? != b"initrd" {
                return Ok(NOENT);
            }
            host.initrd_pos = Some(0);
            put_u32(mem, u(out), INITRD)?;
            Ok::<_, Error>(SUCCESS)
        },
    )?;
    linker.func_wrap(MODULE, "poll_oneoff", |mut c: Caller<'_, Host>, subs: i32, out: i32, n: i32, count: i32| {
        let (mem, host) = parts(&mut c)?;
        if n == 0 {
            return Ok(INVAL);
        }
        poll(mem, host, u(subs), u(out), u(n), u(count))
    })?;
    Ok(())
}

enum Wait {
    Until { clock: i32, deadline: u64 },
    Input,
    Never,
}

/// Waits for console input or a deadline. Any interrupt ends the wait early,
/// possibly with no event at all, as the kernel expects.
fn poll(mem: &mut [u8], host: &mut Host, subs: u64, out: u64, n: u64, count: u64) -> Result<i32> {
    let mut waits = Vec::new();
    for i in 0..n {
        let at = subs + 48 * i;
        let userdata = get_u64(mem, at)?;
        let tag = bytes(mem, at + 8, 1)?[0];
        let wait = match tag {
            0 => {
                let clock = get_u32(mem, at + 16)? as i32;
                let timeout = get_u64(mem, at + 24)?;
                let absolute = get_u32(mem, at + 40)? & 1 != 0;
                let deadline = if absolute { timeout } else { host.clock_ns(clock).saturating_add(timeout) };
                Wait::Until { clock, deadline }
            }
            1 if get_u32(mem, at + 16)? == STDIN => Wait::Input,
            _ => Wait::Never,
        };
        waits.push((userdata, tag, wait));
    }

    let left = |host: &Host| {
        let left = waits.iter().filter_map(|(_, _, w)| match w {
            Wait::Until { clock, deadline } => Some(deadline.saturating_sub(host.clock_ns(*clock))),
            _ => None,
        });
        left.min()
    };
    let wants_input = waits.iter().any(|(_, _, w)| matches!(w, Wait::Input));
    let shared = host.shared.clone();
    let mut input = shared.input.lock().unwrap_or_else(PoisonError::into_inner);
    while shared.irqs.load(SeqCst) == 0 && !shared.stop.load(SeqCst) && !(wants_input && !input.is_empty()) {
        input = match left(host) {
            Some(0) => break,
            Some(ns) => {
                shared.wake.wait_timeout(input, Duration::from_nanos(ns)).unwrap_or_else(PoisonError::into_inner).0
            }
            None => shared.wake.wait(input).unwrap_or_else(PoisonError::into_inner),
        };
    }
    let queued = input.len() as u64;
    drop(input);
    host.take_irqs(mem)?;

    let mut events = 0;
    for (userdata, tag, wait) in &waits {
        let nbytes = match wait {
            Wait::Until { clock, deadline } if host.clock_ns(*clock) >= *deadline => 0,
            Wait::Input if queued > 0 => queued,
            _ => continue,
        };
        let ev = bytes(mem, out + 32 * events, 32)?;
        ev.fill(0);
        ev[..8].copy_from_slice(&userdata.to_le_bytes());
        ev[10] = *tag;
        ev[16..24].copy_from_slice(&nbytes.to_le_bytes());
        events += 1;
    }
    put_u32(mem, count, events as u32)?;
    Ok(SUCCESS)
}
