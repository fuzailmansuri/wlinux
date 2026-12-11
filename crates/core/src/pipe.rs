//! Pipes: a 64 KiB buffer shared by reference-counted read and write ends.
//! Used both as lnx_proc handles (blocking host calls) and as WASI stdio
//! streams (polled by wasmtime-wasi's executor on the guest's own thread).

use crate::proc::{Fail, Proc, Wakeable, add_waker, killed_stream, lock, wake_wakers};
use bytes::Bytes;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use wasmtime_wasi::async_trait;
use wasmtime_wasi::cli::{IsTerminal, StdinStream, StdoutStream};
use wasmtime_wasi::p2::{InputStream, OutputStream, Pollable, StreamError, StreamResult};
use wlx_api::Errno;

pub(crate) const PIPE_CAP: usize = 64 * 1024;

pub(crate) struct Pipe {
    st: Mutex<PipeState>,
    cond: Condvar,
}

pub(crate) struct PipeState {
    pub buf: VecDeque<u8>,
    pub readers: usize,
    pub writers: usize,
    pub wakers: Vec<Waker>,
}

impl Pipe {
    pub fn new() -> (PipeReader, PipeWriter) {
        let p = Arc::new(Pipe {
            st: Mutex::new(PipeState { buf: VecDeque::new(), readers: 1, writers: 1, wakers: Vec::new() }),
            cond: Condvar::new(),
        });
        (PipeReader(p.clone()), PipeWriter(p))
    }

    pub fn state(&self) -> MutexGuard<'_, PipeState> {
        lock(&self.st)
    }

    fn changed(&self, st: &mut PipeState) {
        self.cond.notify_all();
        wake_wakers(&mut st.wakers);
    }

    fn wait<'a>(&self, st: MutexGuard<'a, PipeState>) -> MutexGuard<'a, PipeState> {
        self.cond.wait(st).unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until data or EOF (an empty result). Up to `max` bytes.
    pub fn read_blocking(self: &Arc<Self>, proc: &Proc, max: usize) -> Result<Vec<u8>, Fail> {
        let _b = proc.block_on(self.clone());
        let mut st = self.state();
        while st.buf.is_empty() && st.writers > 0 && max > 0 && !proc.killed() {
            st = self.wait(st);
        }
        if proc.killed() {
            return Err(Fail::killed());
        }
        let n = max.min(st.buf.len());
        let data: Vec<u8> = st.buf.drain(..n).collect();
        self.changed(&mut st);
        Ok(data)
    }

    /// Writes all of `data`, blocking while the pipe is full. EPIPE if no
    /// reader is left before anything was written.
    pub fn write_blocking(self: &Arc<Self>, proc: &Proc, data: &[u8]) -> Result<usize, Fail> {
        let _b = proc.block_on(self.clone());
        let mut st = self.state();
        let mut done = 0;
        while done < data.len() {
            if proc.killed() {
                return Err(Fail::killed());
            }
            if st.readers == 0 {
                return if done == 0 { Err(Errno::Pipe.into()) } else { Ok(done) };
            }
            if st.buf.len() >= PIPE_CAP {
                st = self.wait(st);
                continue;
            }
            let n = (PIPE_CAP - st.buf.len()).min(data.len() - done);
            st.buf.extend(&data[done..done + n]);
            done += n;
            self.changed(&mut st);
        }
        Ok(done)
    }
}

impl Wakeable for Pipe {
    fn wake(&self) {
        let mut st = self.state();
        self.changed(&mut st);
    }
}

/// A counted read end: EPIPE for writers once the last one is dropped.
pub(crate) struct PipeReader(Arc<Pipe>);
/// A counted write end: EOF for readers once the last one is dropped.
pub(crate) struct PipeWriter(Arc<Pipe>);

impl PipeReader {
    pub fn pipe(&self) -> &Arc<Pipe> {
        &self.0
    }
}

impl PipeWriter {
    pub fn pipe(&self) -> &Arc<Pipe> {
        &self.0
    }
}

impl Clone for PipeReader {
    fn clone(&self) -> Self {
        self.0.state().readers += 1;
        PipeReader(self.0.clone())
    }
}

impl Clone for PipeWriter {
    fn clone(&self) -> Self {
        self.0.state().writers += 1;
        PipeWriter(self.0.clone())
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        let mut st = self.0.state();
        st.readers = st.readers.saturating_sub(1);
        self.0.changed(&mut st);
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        let mut st = self.0.state();
        st.writers = st.writers.saturating_sub(1);
        self.0.changed(&mut st);
    }
}

/// A pipe read end as a guest's stdin.
#[derive(Clone)]
pub(crate) struct PipeIn {
    r: PipeReader,
    proc: Arc<Proc>,
}

impl PipeIn {
    pub fn new(r: PipeReader, proc: Arc<Proc>) -> Self {
        PipeIn { r, proc }
    }
}

impl IsTerminal for PipeIn {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdinStream for PipeIn {
    fn p2_stream(&self) -> Box<dyn InputStream> {
        Box::new(self.clone())
    }
    // Only WASIp3 uses this; wlinux runs p1 guests.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncRead + Send + Sync> {
        Box::new(tokio::io::empty())
    }
}

#[async_trait]
impl Pollable for PipeIn {
    async fn ready(&mut self) {
        let pipe = self.r.pipe().clone();
        let _b = self.proc.block_on(pipe.clone());
        poll_fn(|cx| {
            let mut st = pipe.state();
            if !st.buf.is_empty() || st.writers == 0 || self.proc.killed() {
                return Poll::Ready(());
            }
            add_waker(&mut st.wakers, cx.waker());
            Poll::Pending
        })
        .await
    }
}

impl InputStream for PipeIn {
    fn read(&mut self, size: usize) -> StreamResult<Bytes> {
        if self.proc.killed() {
            return Err(killed_stream());
        }
        let pipe = self.r.pipe();
        let mut st = pipe.state();
        if st.buf.is_empty() {
            return if st.writers == 0 { Err(StreamError::Closed) } else { Ok(Bytes::new()) };
        }
        let n = size.min(st.buf.len()).min(PIPE_CAP);
        let data: Vec<u8> = st.buf.drain(..n).collect();
        pipe.changed(&mut st);
        Ok(Bytes::from(data))
    }
}

/// A pipe write end as a guest's stdout or stderr.
#[derive(Clone)]
pub(crate) struct PipeOut {
    w: PipeWriter,
    proc: Arc<Proc>,
}

impl PipeOut {
    pub fn new(w: PipeWriter, proc: Arc<Proc>) -> Self {
        PipeOut { w, proc }
    }
}

fn epipe() -> StreamError {
    let e = std::io::Error::from_raw_os_error(rustix::io::Errno::PIPE.raw_os_error());
    StreamError::LastOperationFailed(e.into())
}

impl IsTerminal for PipeOut {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for PipeOut {
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
    // Only WASIp3 uses this; wlinux runs p1 guests.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }
}

#[async_trait]
impl Pollable for PipeOut {
    async fn ready(&mut self) {
        let pipe = self.w.pipe().clone();
        let _b = self.proc.block_on(pipe.clone());
        poll_fn(|cx| {
            let mut st = pipe.state();
            if st.buf.len() < PIPE_CAP || st.readers == 0 || self.proc.killed() {
                return Poll::Ready(());
            }
            add_waker(&mut st.wakers, cx.waker());
            Poll::Pending
        })
        .await
    }
}

impl OutputStream for PipeOut {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        if self.proc.killed() {
            return Err(killed_stream());
        }
        let pipe = self.w.pipe();
        let mut st = pipe.state();
        if st.readers == 0 {
            return Err(epipe());
        }
        st.buf.extend(&bytes[..]);
        pipe.changed(&mut st);
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }

    // Grants a full 4 KiB chunk whenever there is any room, so the buffer may
    // overshoot 64 KiB by one chunk per writer; a zero permit right after
    // `ready` (another writer won the race) would make wasmtime-wasi retry
    // only a few times before trapping.
    fn check_write(&mut self) -> StreamResult<usize> {
        if self.proc.killed() {
            return Err(killed_stream());
        }
        let st = self.w.pipe().state();
        if st.readers == 0 {
            Err(epipe())
        } else if st.buf.len() < PIPE_CAP {
            Ok(4096)
        } else {
            Ok(0)
        }
    }
}
