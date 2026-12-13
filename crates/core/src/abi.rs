//! Host functions: lnx_proc, lnx_tty, lnx_gfx (abi/*.h; lnx_net is in net.rs)
//! and a replacement for WASI's poll_oneoff that a kill can interrupt.
//!
//! Every pointer and length comes from the guest and is hostile: all memory
//! access goes through `range`, and bad input becomes an errno, never a panic.

use crate::kernel::{ChildReq, StdioReq};
use crate::pipe::{PIPE_CAP, Pipe};
use crate::proc::{Fail, Handle, ProcCtx, Stdio, Wakeable, lock};
use crate::tty::Tty;
use std::ops::Range;
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::task::Waker;
use std::time::{Duration, Instant, SystemTime};
use wasmtime::{AsContextMut, Caller, Extern, Linker};
use wasmtime_wasi::{HostMonotonicClock, I32Exit};
use wlx_api::{Errno, Mode};

pub(crate) type Cx<'a> = Caller<'a, ProcCtx>;
pub(crate) type R<T> = Result<T, Fail>;

const PATH_MAX: u32 = 4096;
const TITLE_MAX: u32 = 1024;
const ARGS_MAX: u32 = 1 << 20;
const WNOHANG: u32 = 1;
/// lnx_gfx.poll_event re-checks for a kill at least this often.
const POLL_SLICE: Duration = Duration::from_secs(1);

// ------------------------------------------------------------ guest memory

pub(crate) fn mem<'a>(c: &'a mut Cx<'_>) -> Result<(&'a mut [u8], &'a mut ProcCtx), Errno> {
    match c.get_export("memory") {
        Some(Extern::Memory(m)) => Ok(m.data_and_store_mut(c.as_context_mut())),
        _ => Err(Errno::Fault),
    }
}

pub(crate) fn range(mem: &[u8], ptr: u32, len: u64) -> Result<Range<usize>, Errno> {
    if len == 0 {
        return Ok(0..0);
    }
    let end = ptr as u64 + len;
    if end > mem.len() as u64 {
        return Err(Errno::Fault);
    }
    Ok(ptr as usize..end as usize)
}

fn bytes(mem: &[u8], ptr: u32, len: u64) -> Result<&[u8], Errno> {
    Ok(&mem[range(mem, ptr, len)?])
}

fn put(mem: &mut [u8], ptr: u32, data: &[u8]) -> Result<(), Errno> {
    let r = range(mem, ptr, data.len() as u64)?;
    mem[r].copy_from_slice(data);
    Ok(())
}

pub(crate) fn put_u32(mem: &mut [u8], ptr: u32, v: u32) -> Result<(), Errno> {
    put(mem, ptr, &v.to_le_bytes())
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from(le32(b, at)) | u64::from(le32(b, at + 4)) << 32
}

pub(crate) fn text(mem: &[u8], ptr: u32, len: u32, max: u32) -> Result<String, Errno> {
    if len > max {
        return Err(Errno::Inval);
    }
    let b = bytes(mem, ptr, len.into())?;
    let s = std::str::from_utf8(b).map_err(|_| Errno::Inval)?;
    if s.contains('\0') {
        return Err(Errno::Inval);
    }
    Ok(s.to_string())
}

/// `count` NUL-terminated UTF-8 strings back to back.
fn strings(mem: &[u8], ptr: u32, len: u32, count: u32) -> Result<Vec<String>, Errno> {
    if len > ARGS_MAX {
        return Err(Errno::Inval);
    }
    let mut rest = bytes(mem, ptr, len.into())?;
    let mut out = Vec::new();
    for _ in 0..count {
        let end = rest.iter().position(|&b| b == 0).ok_or(Errno::Inval)?;
        out.push(std::str::from_utf8(&rest[..end]).map_err(|_| Errno::Inval)?.to_string());
        rest = &rest[end + 1..];
    }
    Ok(out)
}

/// An errno for the guest, or the trap that ends it.
pub(crate) fn ret(r: R<()>) -> wasmtime::Result<u32> {
    match r {
        Ok(()) => Ok(0),
        Err(Fail::Errno(e)) => Ok(e as u32),
        Err(Fail::Trap(t)) => Err(t),
    }
}

// ------------------------------------------------------------ clocks and blocking

static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The WASI monotonic clock: nanoseconds since ORIGIN, so poll_oneoff can
/// turn absolute monotonic deadlines into `Instant`s.
pub(crate) struct Monotonic;

impl HostMonotonicClock for Monotonic {
    fn resolution(&self) -> u64 {
        1
    }
    fn now(&self) -> u64 {
        ORIGIN.elapsed().as_nanos() as u64
    }
}

/// Parks a guest thread in poll_oneoff until a stream changes or it is killed.
#[derive(Default)]
struct ThreadWaker {
    woken: Mutex<bool>,
    cond: Condvar,
}

impl ThreadWaker {
    fn notify(&self) {
        *lock(&self.woken) = true;
        self.cond.notify_all();
    }

    fn reset(&self) {
        *lock(&self.woken) = false;
    }

    fn wait(&self, until: Option<Instant>) {
        let mut w = lock(&self.woken);
        while !*w {
            match until {
                None => w = self.cond.wait(w).unwrap_or_else(PoisonError::into_inner),
                Some(t) => {
                    let now = Instant::now();
                    if now >= t {
                        return;
                    }
                    w = self.cond.wait_timeout(w, t - now).unwrap_or_else(PoisonError::into_inner).0;
                }
            }
        }
    }
}

impl std::task::Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.notify();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.notify();
    }
}

impl Wakeable for ThreadWaker {
    fn wake(&self) {
        self.notify();
    }
}

enum SubKind {
    /// `None`: too far away to ever fire.
    Clock(Option<Instant>),
    Fd { fd: u32, read: bool },
}

struct Sub {
    userdata: u64,
    tag: u8,
    kind: SubKind,
}

fn clock_deadline(clock: u32, timeout: u64, abstime: bool) -> Result<Option<Instant>, Errno> {
    let ns = Duration::from_nanos(timeout);
    let now = Instant::now();
    Ok(match (clock, abstime) {
        (0..=3, false) => now.checked_add(ns),
        (0, true) => {
            let left = SystemTime::UNIX_EPOCH
                .checked_add(ns)
                .map(|t| t.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO));
            left.and_then(|d| now.checked_add(d))
        }
        (1..=3, true) => ORIGIN.checked_add(ns),
        _ => return Err(Errno::Inval),
    })
}

/// wasi_snapshot_preview1.poll_oneoff. wasmtime-wasi's version sleeps in a
/// way a kill cannot interrupt, so this one replaces it. Subscriptions on
/// fds 0-2 wait on the process's stdio; other fds (files) are always ready.
fn poll_oneoff(c: &mut Cx, inp: u32, out: u32, nsubs: u32, nevents: u32) -> R<()> {
    if nsubs == 0 {
        return Err(Errno::Inval.into());
    }
    let mut subs = Vec::new();
    {
        let (mem, _) = mem(c)?;
        range(mem, out, u64::from(nsubs) * 32)?;
        range(mem, nevents, 4)?;
        let raw = bytes(mem, inp, u64::from(nsubs) * 48)?;
        for s in raw.chunks_exact(48) {
            let tag = s[8];
            let kind = match tag {
                0 => SubKind::Clock(clock_deadline(le32(s, 16), le64(s, 24), s[40] & 1 != 0)?),
                1 | 2 => SubKind::Fd { fd: le32(s, 16), read: tag == 1 },
                _ => return Err(Errno::Inval.into()),
            };
            subs.push(Sub { userdata: le64(s, 0), tag, kind });
        }
    }
    let ctx = c.data();
    let proc = ctx.proc.clone();
    let tw = Arc::new(ThreadWaker::default());
    let waker = Waker::from(tw.clone());
    let _b = proc.block_on(tw.clone());
    // (userdata, type, nbytes, flags)
    let events: Vec<(u64, u8, u64, u16)> = loop {
        // Reset before checking anything, so no wake-up can be lost.
        tw.reset();
        if proc.killed() {
            return Err(Fail::killed());
        }
        let now = Instant::now();
        let mut ready = Vec::new();
        let mut next: Option<Instant> = None;
        for s in &subs {
            match s.kind {
                SubKind::Clock(Some(d)) if d <= now => ready.push((s.userdata, s.tag, 0, 0)),
                SubKind::Clock(Some(d)) => next = Some(next.map_or(d, |n| n.min(d))),
                SubKind::Clock(None) => {}
                SubKind::Fd { fd, read } => {
                    let r = match ctx.stdio.get(fd as usize) {
                        Some(st) => st.poll_ready(read, &waker),
                        None => Some((0, 0)),
                    };
                    if let Some((n, flags)) = r {
                        ready.push((s.userdata, s.tag, n, flags));
                    }
                }
            }
        }
        if !ready.is_empty() {
            break ready;
        }
        tw.wait(next);
    };
    let (mem, _) = mem(c)?;
    for (i, &(userdata, tag, nbytes, flags)) in events.iter().enumerate() {
        let mut e = [0u8; 32];
        e[0..8].copy_from_slice(&userdata.to_le_bytes());
        e[10] = tag;
        e[16..24].copy_from_slice(&nbytes.to_le_bytes());
        e[24..26].copy_from_slice(&flags.to_le_bytes());
        put(mem, out + 32 * i as u32, &e)?;
    }
    put_u32(mem, nevents, events.len() as u32)?;
    Ok(())
}

// ------------------------------------------------------------ lnx_proc

#[allow(clippy::too_many_arguments)]
fn spawn(
    c: &mut Cx,
    path: u32,
    path_len: u32,
    argv: u32,
    argv_len: u32,
    argc: u32,
    env: u32,
    env_len: u32,
    envc: u32,
    cwd: u32,
    cwd_len: u32,
    stdio: u32,
    ret_pid: u32,
) -> R<()> {
    let req = {
        let (mem, _) = mem(c)?;
        let mem = &*mem;
        range(mem, ret_pid, 4)?;
        let path = text(mem, path, path_len, PATH_MAX)?;
        if path.is_empty() {
            return Err(Errno::Noent.into());
        }
        let argv = strings(mem, argv, argv_len, argc)?;
        let mut vars = Vec::new();
        for s in strings(mem, env, env_len, envc)? {
            match s.split_once('=') {
                Some((k, v)) if !k.is_empty() => vars.push((k.to_string(), v.to_string())),
                _ => return Err(Errno::Inval.into()),
            }
        }
        let cwd = text(mem, cwd, cwd_len, PATH_MAX)?;
        let raw = bytes(mem, stdio, 60)?;
        let slot = |i: usize| -> Result<StdioReq, Errno> {
            let f = |j: usize| le32(raw, i * 20 + j * 4);
            Ok(match f(0) {
                0 => StdioReq::Inherit,
                1 => StdioReq::Handle(f(1)),
                2 => StdioReq::Null,
                3 => StdioReq::File(text(mem, f(2), f(3), PATH_MAX)?, f(4)),
                _ => return Err(Errno::Inval),
            })
        };
        let stdio = [slot(0)?, slot(1)?, slot(2)?];
        ChildReq { path, argv, env: vars, cwd, stdio }
    };
    let k = c.data().k.clone();
    let pid = k.spawn_child(c.data(), req)?;
    let (mem, _) = mem(c)?;
    put_u32(mem, ret_pid, pid as u32)?;
    Ok(())
}

fn wait(c: &mut Cx, pid: i32, flags: u32, ret_pid: u32, ret_status: u32) -> R<()> {
    if flags & !WNOHANG != 0 || (pid != -1 && pid <= 0) {
        return Err(Errno::Inval.into());
    }
    {
        let (mem, _) = mem(c)?;
        range(mem, ret_pid, 4)?;
        range(mem, ret_status, 4)?;
    }
    let (k, proc) = (c.data().k.clone(), c.data().proc.clone());
    let (p, status) = k.wait_child(&proc, pid, flags & WNOHANG != 0)?;
    let (mem, _) = mem(c)?;
    put_u32(mem, ret_pid, p as u32)?;
    put_u32(mem, ret_status, status as u32)?;
    Ok(())
}

fn kill(c: &mut Cx, pid: i32, sig: u32) -> R<()> {
    if sig > 64 || pid <= 0 {
        return Err(Errno::Inval.into());
    }
    let (k, me) = (c.data().k.clone(), c.data().proc.clone());
    let (target, live) = {
        let t = lock(&k.procs.table);
        let e = t.procs.get(&pid).ok_or(Errno::Badf)?;
        if pid != me.pid && !t.is_descendant(pid, me.pid) {
            return Err(Errno::Perm.into());
        }
        (e.proc.clone(), e.status.is_none())
    };
    if sig == 0 || !live {
        return Ok(());
    }
    k.signal(&target, sig);
    if pid == me.pid {
        return Err(Fail::killed());
    }
    Ok(())
}

fn pipe(c: &mut Cx, ret: u32) -> R<()> {
    let (mem, ctx) = mem(c)?;
    range(mem, ret, 8)?;
    let (r, w) = Pipe::new();
    let rh = ctx.add_handle(Handle::Read(r))?;
    let wh = match ctx.add_handle(Handle::Write(w)) {
        Ok(h) => h,
        Err(e) => {
            ctx.handles.remove(&rh);
            return Err(e.into());
        }
    };
    put_u32(mem, ret, rh)?;
    put_u32(mem, ret + 4, wh)?;
    Ok(())
}

fn handle_read(c: &mut Cx, h: u32, buf: u32, len: u32, ret_n: u32) -> R<()> {
    let (pipe, proc) = {
        let (mem, ctx) = mem(c)?;
        range(mem, buf, len.into())?;
        range(mem, ret_n, 4)?;
        match ctx.handles.get(&h) {
            Some(Handle::Read(r)) => (r.pipe().clone(), ctx.proc.clone()),
            _ => return Err(Errno::Badf.into()),
        }
    };
    let data = pipe.read_blocking(&proc, (len as usize).min(PIPE_CAP))?;
    let (mem, _) = mem(c)?;
    put(mem, buf, &data)?;
    put_u32(mem, ret_n, data.len() as u32)?;
    Ok(())
}

fn handle_write(c: &mut Cx, h: u32, buf: u32, len: u32, ret_n: u32) -> R<()> {
    let (pipe, proc, data) = {
        let (mem, ctx) = mem(c)?;
        range(mem, ret_n, 4)?;
        let data = bytes(mem, buf, len.into())?.to_vec();
        match ctx.handles.get(&h) {
            Some(Handle::Write(w)) => (w.pipe().clone(), ctx.proc.clone(), data),
            _ => return Err(Errno::Badf.into()),
        }
    };
    let n = pipe.write_blocking(&proc, &data)?;
    let (mem, _) = mem(c)?;
    put_u32(mem, ret_n, n as u32)?;
    Ok(())
}

fn proc_list(c: &mut Cx, buf: u32, buf_len: u32, ret_len: u32) -> R<()> {
    let (mem, ctx) = mem(c)?;
    let me = ctx.proc.pid;
    let all = ctx.grants.system;
    let list: String = {
        let t = lock(&ctx.k.procs.table);
        t.procs
            .iter()
            .filter(|&(&p, _)| all || p == me || t.is_descendant(p, me))
            .map(|(p, e)| format!("{p} {} {} {}\n", e.ppid, if e.status.is_some() { 'Z' } else { 'R' }, e.name))
            .collect()
    };
    put_u32(mem, ret_len, list.len() as u32)?;
    if list.len() > buf_len as usize {
        return Err(Errno::Inval.into());
    }
    put(mem, buf, list.as_bytes())?;
    Ok(())
}

// ------------------------------------------------------------ lnx_tty

fn tty_of(ctx: &ProcCtx, fd: u32) -> Result<Arc<Tty>, Errno> {
    match ctx.stdio.get(fd as usize) {
        Some(Stdio::Tty(t)) => Ok(t.clone()),
        _ => Err(Errno::Notty),
    }
}

fn tty_get_size(c: &mut Cx, fd: u32, ret_cols: u32, ret_rows: u32) -> R<()> {
    let (mem, ctx) = mem(c)?;
    let (cols, rows) = tty_of(ctx, fd)?.size();
    range(mem, ret_cols, 4)?;
    range(mem, ret_rows, 4)?;
    put_u32(mem, ret_cols, cols.into())?;
    put_u32(mem, ret_rows, rows.into())?;
    Ok(())
}

fn tty_set_mode(c: &mut Cx, fd: u32, mode: u32) -> R<()> {
    let tty = tty_of(c.data(), fd)?;
    if mode > 1 {
        return Err(Errno::Inval.into());
    }
    tty.set_raw(mode == 1);
    Ok(())
}

// ------------------------------------------------------------ lnx_gfx

fn gfx_check(c: &Cx) -> Result<(), Errno> {
    if c.data().grants.gfx { Ok(()) } else { Err(Errno::Perm) }
}

fn window_create(c: &mut Cx, title: u32, title_len: u32, w: u32, h: u32, flags: u32, ret_id: u32) -> R<()> {
    gfx_check(c)?;
    let (mem, ctx) = mem(c)?;
    let title = text(mem, title, title_len, TITLE_MAX)?;
    range(mem, ret_id, 4)?;
    let id = ctx.k.windows.create_window(ctx.proc.pid, &title, w, h, flags)?;
    put_u32(mem, ret_id, id)?;
    Ok(())
}

fn window_set_title(c: &mut Cx, id: u32, title: u32, title_len: u32) -> R<()> {
    gfx_check(c)?;
    let (mem, ctx) = mem(c)?;
    let title = text(mem, title, title_len, TITLE_MAX)?;
    ctx.k.windows.set_title(ctx.proc.pid, id, &title)?;
    Ok(())
}

fn window_size(c: &mut Cx, id: u32, ret_w: u32, ret_h: u32) -> R<()> {
    gfx_check(c)?;
    let (mem, ctx) = mem(c)?;
    range(mem, ret_w, 4)?;
    range(mem, ret_h, 4)?;
    let (w, h) = ctx.k.windows.window_size(ctx.proc.pid, id)?;
    put_u32(mem, ret_w, w)?;
    put_u32(mem, ret_h, h)?;
    Ok(())
}

fn window_present(c: &mut Cx, id: u32, pixels: u32, w: u32, h: u32, stride: u32) -> R<()> {
    gfx_check(c)?;
    if u64::from(stride) < u64::from(w) * 4 {
        return Err(Errno::Inval.into());
    }
    let (mem, ctx) = mem(c)?;
    let px = bytes(mem, pixels, u64::from(stride) * u64::from(h))?;
    ctx.k.windows.present(ctx.proc.pid, id, px, w, h, stride)?;
    Ok(())
}

/// Returns a count (1 = event written), not an errno.
fn poll_event(c: &mut Cx, timeout_ms: i32, ret: u32) -> wasmtime::Result<u32> {
    let (k, proc) = (c.data().k.clone(), c.data().proc.clone());
    if !c.data().grants.gfx {
        return Ok(0);
    }
    match mem(c) {
        Ok((mem, _)) if range(mem, ret, 32).is_ok() => {}
        _ => return Ok(0),
    }
    let deadline = u64::try_from(timeout_ms).ok().map(|ms| Instant::now() + Duration::from_millis(ms));
    loop {
        if proc.killed() {
            return Err(wasmtime::format_err!("killed"));
        }
        let slice = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()).min(POLL_SLICE),
            None => POLL_SLICE,
        };
        if let Some(ev) = k.windows.poll_event(proc.pid, Some(slice)) {
            return Ok(match mem(c) {
                Ok((mem, _)) => u32::from(put(mem, ret, &ev.to_bytes()).is_ok()),
                Err(_) => 0,
            });
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Ok(0);
        }
    }
}

fn display_info(c: &mut Cx, ret: u32) -> R<()> {
    gfx_check(c)?;
    let (mem, ctx) = mem(c)?;
    range(mem, ret, 16)?;
    let d = ctx.k.windows.display_info();
    let mode = match d.mode {
        Mode::Phone => 0u32,
        Mode::Desktop => 1,
    };
    let mut b = [0u8; 16];
    for (i, v) in [d.width, d.height, d.dpi, mode].into_iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    put(mem, ret, &b)?;
    Ok(())
}

// ------------------------------------------------------------ registration

pub(crate) fn add_to_linker(l: &mut Linker<ProcCtx>) -> wasmtime::Result<()> {
    l.allow_shadowing(true);
    l.func_wrap("wasi_snapshot_preview1", "poll_oneoff", |mut c: Cx, a: u32, b: u32, n: u32, r: u32| {
        ret(poll_oneoff(&mut c, a, b, n, r))
    })?;
    // wasmtime-wasi's version traps on 126 and above, but statuses go to 255
    // (abi/lnx_proc.h): ssh's own failures are 255, Ctrl-C at a prompt 130.
    l.func_wrap("wasi_snapshot_preview1", "proc_exit", |_: Cx, status: u32| -> wasmtime::Result<()> {
        Err(I32Exit((status & 0xff) as i32).into())
    })?;
    l.allow_shadowing(false);

    let m = "lnx_proc";
    l.func_wrap(
        m,
        "spawn",
        |mut c: Cx,
         path: u32,
         path_len: u32,
         argv: u32,
         argv_len: u32,
         argc: u32,
         env: u32,
         env_len: u32,
         envc: u32,
         cwd: u32,
         cwd_len: u32,
         stdio: u32,
         ret_pid: u32| {
            ret(spawn(&mut c, path, path_len, argv, argv_len, argc, env, env_len, envc, cwd, cwd_len, stdio, ret_pid))
        },
    )?;
    l.func_wrap(m, "wait", |mut c: Cx, pid: i32, flags: u32, rp: u32, rs: u32| ret(wait(&mut c, pid, flags, rp, rs)))?;
    l.func_wrap(m, "kill", |mut c: Cx, pid: i32, sig: u32| ret(kill(&mut c, pid, sig)))?;
    l.func_wrap(m, "getpid", |c: Cx| -> i32 { c.data().proc.pid })?;
    l.func_wrap(m, "pipe", |mut c: Cx, r: u32| ret(pipe(&mut c, r)))?;
    l.func_wrap(m, "handle_read", |mut c: Cx, h: u32, b: u32, n: u32, r: u32| ret(handle_read(&mut c, h, b, n, r)))?;
    l.func_wrap(m, "handle_write", |mut c: Cx, h: u32, b: u32, n: u32, r: u32| ret(handle_write(&mut c, h, b, n, r)))?;
    l.func_wrap(m, "handle_close", |mut c: Cx, h: u32| -> u32 {
        match c.data_mut().handles.remove(&h) {
            Some(_) => 0,
            None => Errno::Badf as u32,
        }
    })?;
    l.func_wrap(m, "proc_list", |mut c: Cx, b: u32, n: u32, r: u32| ret(proc_list(&mut c, b, n, r)))?;

    let m = "lnx_tty";
    l.func_wrap(m, "get_size", |mut c: Cx, fd: u32, rc: u32, rr: u32| ret(tty_get_size(&mut c, fd, rc, rr)))?;
    l.func_wrap(m, "set_mode", |mut c: Cx, fd: u32, mode: u32| ret(tty_set_mode(&mut c, fd, mode)))?;
    l.func_wrap(m, "set_foreground", |c: Cx, pid: i32| -> u32 {
        let (k, proc) = (c.data().k.clone(), c.data().proc.clone());
        match k.set_foreground(&proc, pid) {
            Ok(()) => 0,
            Err(e) => e as u32,
        }
    })?;

    let m = "lnx_gfx";
    l.func_wrap(m, "window_create", |mut c: Cx, t: u32, tl: u32, w: u32, h: u32, f: u32, r: u32| {
        ret(window_create(&mut c, t, tl, w, h, f, r))
    })?;
    l.func_wrap(m, "window_destroy", |mut c: Cx, id: u32| {
        ret(gfx_check(&c).and_then(|()| {
            let ctx = c.data_mut();
            ctx.k.windows.destroy_window(ctx.proc.pid, id)
        }).map_err(Fail::from))
    })?;
    l.func_wrap(m, "window_set_title", |mut c: Cx, id: u32, t: u32, tl: u32| {
        ret(window_set_title(&mut c, id, t, tl))
    })?;
    l.func_wrap(m, "window_size", |mut c: Cx, id: u32, rw: u32, rh: u32| ret(window_size(&mut c, id, rw, rh)))?;
    l.func_wrap(m, "window_present", |mut c: Cx, id: u32, p: u32, w: u32, h: u32, s: u32| {
        ret(window_present(&mut c, id, p, w, h, s))
    })?;
    l.func_wrap(m, "poll_event", |mut c: Cx, t: i32, r: u32| poll_event(&mut c, t, r))?;
    l.func_wrap(m, "display_info", |mut c: Cx, r: u32| ret(display_info(&mut c, r)))?;

    crate::net::add_to_linker(l)
}
