//! lnx_net (abi/lnx_net.h): TCP client connections for guests with the `net`
//! grant, and a poll that covers stdio and connections together.

use crate::abi::{Cx, R, mem, put_u32, range, ret, text};
use crate::proc::{Fail, Handle, ProcCtx, Wakeable, lock};
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll as os_poll};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::Waker;
use std::time::{Duration, Instant};
use wasmtime::Linker;
use wlx_api::Errno;

/// The longest DNS name is 253 characters; IPv6 scopes fit too.
const HOST_MAX: u32 = 255;
const TIMEOUT_MAX_MS: u32 = 120_000;
/// Connects running at once, in all processes. A killed guest leaves its
/// connect thread running until the timeout: this bounds them.
const MAX_CONNECTING: usize = 32;
const MAX_POLL: u32 = 64;

const POLL_STDIO: u32 = 0;
const POLL_HANDLE: u32 = 1;
const POLL_IN: u32 = 1;
const POLL_OUT: u32 = 2;
const POLL_HUP: u32 = 4;

fn check(c: &Cx) -> Result<(), Errno> {
    if c.data().grants.net { Ok(()) } else { Err(Errno::Perm) }
}

fn errno(e: &io::Error) -> Errno {
    use io::ErrorKind as K;
    match e.kind() {
        K::WouldBlock | K::Interrupted => Errno::Again,
        K::ConnectionRefused => Errno::Connrefused,
        K::ConnectionReset | K::ConnectionAborted => Errno::Connreset,
        K::HostUnreachable => Errno::Hostunreach,
        K::NetworkUnreachable | K::NetworkDown => Errno::Netunreach,
        K::TimedOut => Errno::Timedout,
        K::BrokenPipe | K::NotConnected => Errno::Pipe,
        K::PermissionDenied => Errno::Perm,
        _ => Errno::Io,
    }
}

fn sock(ctx: &ProcCtx, h: u32) -> Result<&TcpStream, Errno> {
    match ctx.handles.get(&h) {
        Some(Handle::Sock(s)) => Ok(s),
        _ => Err(Errno::Badf),
    }
}

// ------------------------------------------------------------ connect

/// One of the MAX_CONNECTING slots, given back on drop.
struct Slot;

static CONNECTING: AtomicUsize = AtomicUsize::new(0);

impl Slot {
    fn take() -> Result<Slot, Errno> {
        let got = CONNECTING.try_update(SeqCst, SeqCst, |n| (n < MAX_CONNECTING).then_some(n + 1));
        got.map(|_| Slot).map_err(|_| Errno::Again)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        CONNECTING.fetch_sub(1, SeqCst);
    }
}

/// A connect running on its own thread: the name lookup cannot be
/// interrupted, so the guest's thread waits here, where a kill can wake it.
#[derive(Default)]
struct Connecting {
    result: Mutex<Option<Result<TcpStream, Errno>>>,
    cond: Condvar,
}

impl Wakeable for Connecting {
    fn wake(&self) {
        let _r = lock(&self.result);
        self.cond.notify_all();
    }
}

fn open(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, Errno> {
    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|_| Errno::Noent)?.collect();
    let mut last = Errno::Noent;
    for (i, a) in addrs.iter().enumerate() {
        // An equal share of what is left, so one dead address (often IPv6)
        // does not use up the time of the others.
        let share = deadline.saturating_duration_since(Instant::now()) / (addrs.len() - i) as u32;
        if share.is_zero() {
            return Err(Errno::Timedout);
        }
        let s = TcpStream::connect_timeout(a, share)
            .and_then(|s| s.set_nonblocking(true).and_then(|()| s.set_nodelay(true)).map(|()| s));
        match s {
            Ok(s) => return Ok(s),
            Err(e) => last = errno(&e),
        }
    }
    Err(last)
}

fn connect(c: &mut Cx, host: u32, host_len: u32, port: u32, timeout_ms: u32, ret_handle: u32) -> R<()> {
    check(c)?;
    let (host, proc) = {
        let (mem, ctx) = mem(c)?;
        range(mem, ret_handle, 4)?;
        (text(mem, host, host_len, HOST_MAX)?, ctx.proc.clone())
    };
    let port = u16::try_from(port).ok().filter(|&p| p != 0).ok_or(Errno::Inval)?;
    if host.is_empty() || timeout_ms == 0 || timeout_ms > TIMEOUT_MAX_MS {
        return Err(Errno::Inval.into());
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.into());
    let slot = Slot::take()?;
    let job = Arc::new(Connecting::default());
    let _b = proc.block_on(job.clone());
    let theirs = job.clone();
    std::thread::Builder::new()
        .name("wlx-connect".into())
        .spawn(move || {
            let _slot = slot;
            let r = open(&host, port, deadline);
            *lock(&theirs.result) = Some(r);
            theirs.cond.notify_all();
        })
        .map_err(|_| Errno::Again)?;
    let stream = {
        let mut r = lock(&job.result);
        loop {
            if proc.killed() {
                return Err(Fail::killed());
            }
            if let Some(r) = r.take() {
                break r?;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Errno::Timedout.into());
            }
            r = job.cond.wait_timeout(r, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    };
    let (mem, ctx) = mem(c)?;
    let h = ctx.add_handle(Handle::Sock(stream))?;
    put_u32(mem, ret_handle, h)?;
    Ok(())
}

// ------------------------------------------------------------ data

fn recv(c: &mut Cx, h: u32, buf: u32, len: u32, ret_n: u32) -> R<()> {
    check(c)?;
    let (mem, ctx) = mem(c)?;
    range(mem, ret_n, 4)?;
    let r = range(mem, buf, len.into())?;
    let n = sock(ctx, h)?.read(&mut mem[r]).map_err(|e| errno(&e))?;
    put_u32(mem, ret_n, n as u32)?;
    Ok(())
}

fn send(c: &mut Cx, h: u32, buf: u32, len: u32, ret_n: u32) -> R<()> {
    check(c)?;
    let (mem, ctx) = mem(c)?;
    range(mem, ret_n, 4)?;
    let r = range(mem, buf, len.into())?;
    let n = sock(ctx, h)?.write(&mem[r]).map_err(|e| errno(&e))?;
    put_u32(mem, ret_n, n as u32)?;
    Ok(())
}

// ------------------------------------------------------------ poll

/// Wakes a guest thread out of poll(2): stdio changes and kills write to an
/// eventfd that is polled along with the sockets.
pub(crate) struct PollWaker(OwnedFd);

impl PollWaker {
    fn new() -> Result<Arc<PollWaker>, Errno> {
        let fd = eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC).map_err(|_| Errno::Again)?;
        Ok(Arc::new(PollWaker(fd)))
    }

    fn notify(&self) {
        // Fails only when the counter is full, and then it is readable anyway.
        let _ = rustix::io::write(&self.0, &1u64.to_ne_bytes());
    }

    fn reset(&self) {
        let _ = rustix::io::read(&self.0, &mut [0u8; 8]);
    }
}

impl std::task::Wake for PollWaker {
    fn wake(self: Arc<Self>) {
        self.notify();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.notify();
    }
}

impl Wakeable for PollWaker {
    fn wake(&self) {
        self.notify();
    }
}

struct Item {
    kind: u32,
    id: u32,
    events: u32,
    revents: u32,
}

fn poll(c: &mut Cx, fds: u32, count: u32, timeout_ms: i32, ret_n: u32) -> R<()> {
    check(c)?;
    if count == 0 || count > MAX_POLL || timeout_ms < -1 {
        return Err(Errno::Inval.into());
    }
    let mut items: Vec<Item> = {
        let (mem, ctx) = mem(c)?;
        range(mem, ret_n, 4)?;
        let raw = &mem[range(mem, fds, u64::from(count) * 16)?];
        if ctx.poll_waker.is_none() {
            ctx.poll_waker = Some(PollWaker::new()?);
        }
        raw.chunks_exact(16)
            .map(|b| {
                let f = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                Item { kind: f(0), id: f(4), events: f(8), revents: 0 }
            })
            .collect()
    };
    let ctx = c.data();
    for i in &items {
        match i.kind {
            _ if i.events & !(POLL_IN | POLL_OUT) != 0 => return Err(Errno::Inval.into()),
            POLL_STDIO if i.id > 2 => return Err(Errno::Badf.into()),
            POLL_STDIO => {}
            POLL_HANDLE => {
                sock(ctx, i.id)?;
            }
            _ => return Err(Errno::Inval.into()),
        }
    }
    let deadline = u64::try_from(timeout_ms).ok().map(|ms| Instant::now() + Duration::from_millis(ms));
    let proc = ctx.proc.clone();
    // One per process, not per call: a call that returns for another reason
    // leaves it registered with the terminal, which keeps only one copy.
    let Some(pw) = ctx.poll_waker.clone() else { return Err(Errno::Io.into()) };
    let waker = Waker::from(pw.clone());
    let _b = proc.block_on(pw.clone());
    let ready = loop {
        // Reset before checking anything, so no wake-up can be lost.
        pw.reset();
        if proc.killed() {
            return Err(Fail::killed());
        }
        for i in items.iter_mut().filter(|i| i.kind == POLL_STDIO) {
            i.revents = 0;
            for (bit, read) in [(POLL_IN, true), (POLL_OUT, false)] {
                if i.events & bit == 0 {
                    continue;
                }
                if let Some((_, flags)) = ctx.stdio[i.id as usize].poll_ready(read, &waker) {
                    i.revents |= bit | if flags & 1 != 0 { POLL_HUP } else { 0 };
                }
            }
        }
        let now = Instant::now();
        let wait = if items.iter().any(|i| i.revents != 0) {
            Some(Duration::ZERO)
        } else {
            deadline.map(|d| d.saturating_duration_since(now))
        };
        let mut os = vec![PollFd::new(&pw.0, PollFlags::IN)];
        let socks: Vec<usize> =
            (0..items.len()).filter(|&i| items[i].kind == POLL_HANDLE && items[i].events != 0).collect();
        for &i in &socks {
            let mut f = PollFlags::empty();
            f.set(PollFlags::IN, items[i].events & POLL_IN != 0);
            f.set(PollFlags::OUT, items[i].events & POLL_OUT != 0);
            os.push(PollFd::new(sock(ctx, items[i].id)?, f));
        }
        let ts = wait.and_then(|w| Timespec::try_from(w).ok());
        match os_poll(&mut os, ts.as_ref()) {
            // Interrupted: check everything again.
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(Errno::Io.into()),
        }
        for (k, &i) in socks.iter().enumerate() {
            let r = os[k + 1].revents();
            let it = &mut items[i];
            it.revents = 0;
            if r.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
                // Like poll(2), but also what was asked for, so a guest that
                // only looks at those bits still reads and sees the error.
                it.revents = POLL_HUP | it.events;
            }
            if r.contains(PollFlags::IN) {
                it.revents |= POLL_IN;
            }
            if r.contains(PollFlags::OUT) {
                it.revents |= POLL_OUT;
            }
        }
        let n = items.iter().filter(|i| i.revents != 0).count();
        if n > 0 || deadline.is_some_and(|d| Instant::now() >= d) {
            break n;
        }
    };
    let (mem, _) = mem(c)?;
    for (k, i) in items.iter().enumerate() {
        put_u32(mem, fds + 16 * k as u32 + 12, i.revents)?;
    }
    put_u32(mem, ret_n, ready as u32)?;
    Ok(())
}

pub(crate) fn add_to_linker(l: &mut Linker<ProcCtx>) -> wasmtime::Result<()> {
    let m = "lnx_net";
    l.func_wrap(m, "connect", |mut c: Cx, h: u32, hl: u32, p: u32, t: u32, r: u32| {
        ret(connect(&mut c, h, hl, p, t, r))
    })?;
    l.func_wrap(m, "recv", |mut c: Cx, h: u32, b: u32, n: u32, r: u32| ret(recv(&mut c, h, b, n, r)))?;
    l.func_wrap(m, "send", |mut c: Cx, h: u32, b: u32, n: u32, r: u32| ret(send(&mut c, h, b, n, r)))?;
    l.func_wrap(m, "poll", |mut c: Cx, f: u32, n: u32, t: i32, r: u32| ret(poll(&mut c, f, n, t, r)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::add_waker;

    /// A terminal nobody types into keeps one waker, however often it is polled.
    #[test]
    fn poll_waker_registers_once() {
        let pw = PollWaker::new().unwrap();
        let mut list = Vec::new();
        for _ in 0..1000 {
            add_waker(&mut list, &Waker::from(pw.clone()));
        }
        assert_eq!(list.len(), 1);
    }
}
