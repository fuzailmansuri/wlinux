//! TCP connections and a poll that covers them and stdio (`lnx_net`).
//! Needs the `net` grant; Android only.

use crate::Errno;
use crate::sys::{self, RawPollFd};
use std::time::Duration;

/// Readable, or at end of file.
pub const IN: u32 = 1;
pub const OUT: u32 = 2;
/// Closed or failed; only reported.
pub const HUP: u32 = 4;

/// A TCP connection; closed on drop. Never blocks after `connect`.
#[derive(Debug)]
pub struct Conn(u32);

impl Conn {
    /// `host` is a name or an IP address. `timeout` (at most 2 minutes)
    /// includes the name lookup.
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Conn, Errno> {
        let mut h = 0;
        // SAFETY: host covers a live buffer; the out-pointer is a local.
        let rc = unsafe {
            sys::net::connect(host.as_ptr(), host.len() as u32, port.into(), timeout.as_millis() as u32, &mut h)
        };
        Errno::check(rc).map(|()| Conn(h))
    }

    /// `Err(Errno::AGAIN)` when nothing has arrived; `Ok(0)` at end of file.
    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, Errno> {
        let mut n = 0;
        // SAFETY: buf is a live, writable buffer of buf.len() bytes.
        let rc = unsafe { sys::net::recv(self.0, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        Errno::check(rc).map(|()| n as usize)
    }

    /// `Err(Errno::AGAIN)` when the send buffer is full. May send only a part.
    pub fn send(&self, buf: &[u8]) -> Result<usize, Errno> {
        let mut n = 0;
        // SAFETY: buf is a live buffer of buf.len() bytes.
        let rc = unsafe { sys::net::send(self.0, buf.as_ptr(), buf.len() as u32, &mut n) };
        Errno::check(rc).map(|()| n as usize)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: plain value.
        unsafe { sys::proc::handle_close(self.0) };
    }
}

/// One entry of [`poll`]: what to wait for (0 = skip), then what is ready.
pub struct PollFd(RawPollFd);

impl PollFd {
    /// Stdin, stdout or stderr (0, 1, 2).
    pub fn stdio(fd: u32, events: u32) -> PollFd {
        PollFd(RawPollFd { kind: 0, id: fd, events, revents: 0 })
    }

    pub fn conn(c: &Conn, events: u32) -> PollFd {
        PollFd(RawPollFd { kind: 1, id: c.0, events, revents: 0 })
    }

    pub fn ready(&self, events: u32) -> bool {
        self.0.revents & events != 0
    }
}

/// Waits until an entry is ready (`None`: without a limit). Returns how many are.
pub fn poll(fds: &mut [PollFd], timeout: Option<Duration>) -> Result<usize, Errno> {
    let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128) as i32);
    let mut raw: Vec<RawPollFd> = fds.iter().map(|f| f.0).collect();
    let mut n = 0;
    // SAFETY: raw is a live, writable array of raw.len() entries.
    Errno::check(unsafe { sys::net::poll(raw.as_mut_ptr(), raw.len() as u32, ms, &mut n) })?;
    for (f, r) in fds.iter_mut().zip(raw) {
        f.0 = r;
    }
    Ok(n as usize)
}
