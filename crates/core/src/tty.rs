//! A terminal: line discipline (abi/lnx_tty.h) between a TtySink (the
//! compositor's terminal window) and the processes of one session.

use crate::kernel::{KernelInner, SIGHUP, SIGINT};
use crate::proc::{Proc, Wakeable, add_waker, killed_stream, lock, wake_wakers};
use bytes::Bytes;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Poll, Waker};
use wasmtime_wasi::async_trait;
use wasmtime_wasi::cli::{IsTerminal, StdinStream, StdoutStream};
use wasmtime_wasi::p2::{InputStream, OutputStream, Pollable, StreamError, StreamResult};
use wlx_api::{Pid, TtyPort, TtySink};

/// Input waiting for readers (bytes), and the line being edited, are capped
/// like a tty buffer; more is dropped. A guest that never reads but makes the
/// terminal answer queries would otherwise grow host memory without end.
const MAX_INPUT: usize = 64 * 1024;
const MAX_LINE: usize = 4096;

pub(crate) struct Tty {
    pub sink: Arc<dyn TtySink>,
    pub st: Mutex<TtyState>,
    k: Weak<KernelInner>,
}

pub(crate) struct TtyState {
    pub raw: bool,
    pub cols: u16,
    pub rows: u16,
    /// Cooked mode: the line being edited.
    line: Vec<u8>,
    /// Input ready for readers, in chunks (one line each in cooked mode).
    /// An empty chunk is an end-of-file marker (Ctrl-D on an empty line).
    input: VecDeque<Vec<u8>>,
    /// The window was closed: reads see EOF, output is dropped.
    pub closed: bool,
    /// `TtySink::hangup` was sent.
    pub hung_up: bool,
    pub leader: Pid,
    pub fg: Pid,
    /// Live processes whose controlling terminal this is.
    pub procs: usize,
    wakers: Vec<Waker>,
}

impl TtyState {
    pub fn set_raw(&mut self, raw: bool) {
        if raw && !self.raw && !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.input.push_back(line);
            wake_wakers(&mut self.wakers);
        }
        self.raw = raw;
    }

    /// One input byte in cooked mode. Returns the pid to SIGINT, if any.
    fn cooked(&mut self, b: u8, echo: &mut Vec<u8>) -> Option<Pid> {
        if self.line.len() >= MAX_LINE && !matches!(b, b'\r' | b'\n' | 0x7f | 0x08 | 0x15 | 0x03 | 0x04) {
            return None;
        }
        match b {
            b'\r' | b'\n' => {
                self.line.push(b'\n');
                let line = std::mem::take(&mut self.line);
                self.input.push_back(line);
                echo.extend_from_slice(b"\r\n");
            }
            0x7f | 0x08 => {
                if let Some(w) = pop_char(&mut self.line) {
                    echo.extend(b"\x08 \x08".repeat(w));
                }
            }
            0x15 => {
                while let Some(w) = pop_char(&mut self.line) {
                    echo.extend(b"\x08 \x08".repeat(w));
                }
            }
            0x03 => {
                self.line.clear();
                echo.extend_from_slice(b"^C\r\n");
                if self.fg != self.leader {
                    return Some(self.fg);
                }
            }
            0x04 => {
                // Pending text goes out without a newline; on an empty line
                // this pushes the empty end-of-file marker.
                let line = std::mem::take(&mut self.line);
                self.input.push_back(line);
            }
            c if c < 0x20 && c != b'\t' => {
                self.line.push(c);
                echo.extend_from_slice(&[b'^', c + 0x40]);
            }
            c => {
                self.line.push(c);
                echo.push(c);
            }
        }
        None
    }
}

/// Removes the last (UTF-8) character; returns the columns its echo used.
fn pop_char(line: &mut Vec<u8>) -> Option<usize> {
    let mut b = line.pop()?;
    while b & 0xC0 == 0x80 {
        match line.pop() {
            Some(x) => b = x,
            None => break,
        }
    }
    Some(if b < 0x20 && b != b'\t' { 2 } else { 1 })
}

impl Tty {
    pub fn new(sink: Arc<dyn TtySink>, cols: u16, rows: u16, k: Weak<KernelInner>) -> Arc<Tty> {
        Arc::new(Tty {
            sink,
            st: Mutex::new(TtyState {
                raw: false,
                cols,
                rows,
                line: Vec::new(),
                input: VecDeque::new(),
                closed: false,
                hung_up: false,
                leader: 0,
                fg: 0,
                procs: 0,
                wakers: Vec::new(),
            }),
            k,
        })
    }

    pub fn size(&self) -> (u16, u16) {
        let s = lock(&self.st);
        (s.cols, s.rows)
    }

    pub fn set_raw(&self, raw: bool) {
        lock(&self.st).set_raw(raw);
    }

    /// Guest output. Cooked mode translates "\n" to "\r\n" like ONLCR.
    pub fn write(&self, bytes: &[u8]) {
        let raw = {
            let s = lock(&self.st);
            if s.closed {
                return;
            }
            s.raw
        };
        if raw || !bytes.contains(&b'\n') {
            self.sink.output(bytes);
            return;
        }
        let mut out = Vec::with_capacity(bytes.len() + 16);
        for &b in bytes {
            if b == b'\n' {
                out.push(b'\r');
            }
            out.push(b);
        }
        self.sink.output(&out);
    }

    pub fn poll_read(&self, waker: &Waker) -> Option<(u64, u16)> {
        let mut s = lock(&self.st);
        if let Some(c) = s.input.front() {
            Some((c.len() as u64, 0))
        } else if s.closed {
            Some((0, 1))
        } else {
            add_waker(&mut s.wakers, waker);
            None
        }
    }
}

impl Wakeable for Tty {
    fn wake(&self) {
        wake_wakers(&mut lock(&self.st).wakers);
    }
}

impl TtyPort for Tty {
    fn input(&self, bytes: &[u8]) {
        let mut echo = Vec::new();
        let mut sigint = None;
        {
            let mut s = lock(&self.st);
            if s.closed || bytes.is_empty() {
                return;
            }
            // Empty end-of-file chunks count too.
            let full = s.input.iter().map(|c| c.len() + 1).sum::<usize>() >= MAX_INPUT;
            if s.raw {
                if !full {
                    s.input.push_back(bytes.to_vec());
                }
            } else {
                for &b in bytes {
                    // When full, keys that queue nothing still work (Ctrl-C).
                    if full && !matches!(b, 0x03 | 0x7f | 0x08 | 0x15) {
                        continue;
                    }
                    if let Some(pid) = s.cooked(b, &mut echo) {
                        sigint = Some(pid);
                    }
                }
            }
            wake_wakers(&mut s.wakers);
        }
        if !echo.is_empty() {
            self.sink.output(&echo);
        }
        if let (Some(pid), Some(k)) = (sigint, self.k.upgrade()) {
            // No process groups: the foreground process and its descendants.
            k.kill_tree(pid, SIGINT);
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        let mut s = lock(&self.st);
        s.cols = cols;
        s.rows = rows;
    }

    fn close(&self) {
        let hangup = {
            let mut s = lock(&self.st);
            s.closed = true;
            wake_wakers(&mut s.wakers);
            s.procs == 0 && !std::mem::replace(&mut s.hung_up, true)
        };
        if let Some(k) = self.k.upgrade() {
            k.kill_on_tty(self, SIGHUP);
        }
        if hangup {
            self.sink.hangup();
        }
    }
}

/// The terminal as a guest's stdin.
#[derive(Clone)]
pub(crate) struct TtyIn {
    tty: Arc<Tty>,
    proc: Arc<Proc>,
}

impl TtyIn {
    pub fn new(tty: Arc<Tty>, proc: Arc<Proc>) -> Self {
        TtyIn { tty, proc }
    }
}

impl IsTerminal for TtyIn {
    fn is_terminal(&self) -> bool {
        true
    }
}

impl StdinStream for TtyIn {
    fn p2_stream(&self) -> Box<dyn InputStream> {
        Box::new(self.clone())
    }
    // Only WASIp3 uses this; wlinux runs p1 guests.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncRead + Send + Sync> {
        Box::new(tokio::io::empty())
    }
}

#[async_trait]
impl Pollable for TtyIn {
    async fn ready(&mut self) {
        let _b = self.proc.block_on(self.tty.clone());
        poll_fn(|cx| {
            let mut s = lock(&self.tty.st);
            if !s.input.is_empty() || s.closed || self.proc.killed() {
                return Poll::Ready(());
            }
            add_waker(&mut s.wakers, cx.waker());
            Poll::Pending
        })
        .await
    }
}

impl InputStream for TtyIn {
    fn read(&mut self, size: usize) -> StreamResult<Bytes> {
        if self.proc.killed() {
            return Err(killed_stream());
        }
        let mut guard = lock(&self.tty.st);
        let s = &mut *guard;
        let Some(chunk) = s.input.front_mut() else {
            return if s.closed { Err(StreamError::Closed) } else { Ok(Bytes::new()) };
        };
        if chunk.is_empty() {
            s.input.pop_front();
            return Err(StreamError::Closed);
        }
        let n = size.min(chunk.len());
        let data: Vec<u8> = chunk.drain(..n).collect();
        if chunk.is_empty() {
            s.input.pop_front();
        }
        Ok(Bytes::from(data))
    }
}

/// The terminal as a guest's stdout or stderr. Never blocks.
#[derive(Clone)]
pub(crate) struct TtyOut {
    tty: Arc<Tty>,
}

impl TtyOut {
    pub fn new(tty: Arc<Tty>) -> Self {
        TtyOut { tty }
    }
}

impl IsTerminal for TtyOut {
    fn is_terminal(&self) -> bool {
        true
    }
}

impl StdoutStream for TtyOut {
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
    // Only WASIp3 uses this; wlinux runs p1 guests.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }
}

#[async_trait]
impl Pollable for TtyOut {
    async fn ready(&mut self) {}
}

impl OutputStream for TtyOut {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        self.tty.write(&bytes);
        Ok(())
    }
    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }
    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(64 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooked_editing() {
        let tty = Tty::new(Arc::new(NullSink), 80, 24, Weak::new());
        let mut s = lock(&tty.st);
        let mut echo = Vec::new();
        for &b in "héX\x7f\x7fe\r".as_bytes() {
            s.cooked(b, &mut echo);
        }
        assert_eq!(s.input.pop_front().unwrap(), b"he\n");
        for &b in b"junk\x15ok\x04\x04" {
            s.cooked(b, &mut echo);
        }
        assert_eq!(s.input.pop_front().unwrap(), b"ok");
        assert_eq!(s.input.pop_front().unwrap(), b"");
    }

    #[test]
    fn input_is_bounded() {
        let tty = Tty::new(Arc::new(NullSink), 80, 24, Weak::new());
        // Cooked: an endless line stops growing; Enter still ends it.
        tty.input(&vec![b'a'; MAX_LINE * 2]);
        tty.input(b"\r");
        assert_eq!(lock(&tty.st).input.pop_front().unwrap().len(), MAX_LINE + 1);
        // Raw: a guest that never reads but keeps the terminal answering
        // queries (ESC [ 6 n) must not grow host memory.
        tty.set_raw(true);
        for _ in 0..100_000 {
            tty.input(b"\x1b[24;80R");
        }
        let queued: usize = lock(&tty.st).input.iter().map(Vec::len).sum();
        assert!(queued <= MAX_INPUT + 64, "{queued}");
    }

    struct NullSink;
    impl TtySink for NullSink {
        fn output(&self, _: &[u8]) {}
        fn hangup(&self) {}
    }
}
