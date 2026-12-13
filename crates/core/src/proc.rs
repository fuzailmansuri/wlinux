//! Process records, the process table, per-process wasm state and stdio.

use crate::kernel::KernelInner;
use crate::manifest::Grants;
use crate::net::PollWaker;
use crate::pipe::{PIPE_CAP, PipeIn, PipeOut, PipeReader, PipeWriter};
use crate::tty::{Tty, TtyIn, TtyOut};
use bytes::Bytes;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::Waker;
use wasmtime::StoreLimits;
use wasmtime_wasi::async_trait;
use wasmtime_wasi::cli::{InputFile, IsTerminal, OutputFile, StdinStream, StdoutStream};
use wasmtime_wasi::p1::WasiP1Ctx;
use wasmtime_wasi::p2::pipe::{ClosedInputStream, SinkOutputStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError, StreamResult};
use wlx_api::{Errno, Pid};

const MAX_HANDLES: usize = 1024;

/// Mutex poisoning only means another thread panicked; the data is still usable.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something a host call blocks on. `wake` makes every waiter re-check its
/// condition (and see that it was killed).
pub(crate) trait Wakeable: Send + Sync {
    fn wake(&self);
}

pub(crate) fn add_waker(list: &mut Vec<Waker>, w: &Waker) {
    if !list.iter().any(|x| x.will_wake(w)) {
        list.push(w.clone());
    }
}

pub(crate) fn wake_wakers(list: &mut Vec<Waker>) {
    for w in list.drain(..) {
        w.wake();
    }
}

/// Why a host call did not succeed: an errno for the guest, or a trap that
/// ends it (killed).
pub(crate) enum Fail {
    Errno(Errno),
    Trap(wasmtime::Error),
}

impl Fail {
    pub(crate) fn killed() -> Fail {
        Fail::Trap(wasmtime::format_err!("killed"))
    }
}

impl From<Errno> for Fail {
    fn from(e: Errno) -> Fail {
        Fail::Errno(e)
    }
}

pub(crate) fn killed_stream() -> StreamError {
    StreamError::Trap(wasmtime::format_err!("killed"))
}

/// The part of a process other threads need: identity and the kill switch.
pub(crate) struct Proc {
    pub pid: Pid,
    /// The terminal of its session (inherited by children whatever their stdio).
    pub ctty: Option<Arc<Tty>>,
    pub gfx: bool,
    sig: AtomicU32,
    blocked_on: Mutex<Option<Arc<dyn Wakeable>>>,
}

impl Proc {
    pub fn new(pid: Pid, ctty: Option<Arc<Tty>>, gfx: bool) -> Arc<Proc> {
        Arc::new(Proc { pid, ctty, gfx, sig: AtomicU32::new(0), blocked_on: Mutex::new(None) })
    }

    pub fn killed(&self) -> bool {
        self.sig.load(SeqCst) != 0
    }

    pub fn signal_number(&self) -> u32 {
        self.sig.load(SeqCst)
    }

    /// Registers what the caller is about to block on, so `take_signal` can
    /// wake it. Register first, then check `killed()` under the object's lock.
    pub fn block_on(&self, w: Arc<dyn Wakeable>) -> Blocked<'_> {
        *lock(&self.blocked_on) = Some(w);
        Blocked(self)
    }

    /// Records `sig` (the first signal wins) and wakes a blocked host call.
    /// Returns false if the process was already signalled.
    pub fn take_signal(&self, sig: u32) -> bool {
        if self.sig.compare_exchange(0, sig, SeqCst, SeqCst).is_err() {
            return false;
        }
        let w = lock(&self.blocked_on).clone();
        if let Some(w) = w {
            w.wake();
        }
        true
    }
}

pub(crate) struct Blocked<'a>(&'a Proc);

impl Drop for Blocked<'_> {
    fn drop(&mut self) {
        *lock(&self.0.blocked_on) = None;
    }
}

pub(crate) struct Entry {
    pub ppid: Pid,
    pub name: String,
    /// `Some` once exited (a zombie until its parent waits).
    pub status: Option<i32>,
    /// The parent exited first: reaped automatically at exit.
    pub orphan: bool,
    pub proc: Arc<Proc>,
}

pub(crate) struct Table {
    pub next_pid: Pid,
    pub procs: BTreeMap<Pid, Entry>,
    /// Exit statuses of host-started processes (reaped at exit), for `wait_exit`.
    pub host_exits: VecDeque<(Pid, i32)>,
}

impl Table {
    /// Pids only grow, so every parent has a smaller pid and this terminates.
    pub fn is_descendant(&self, pid: Pid, ancestor: Pid) -> bool {
        let mut cur = pid;
        while let Some(e) = self.procs.get(&cur) {
            if e.ppid == ancestor {
                return true;
            }
            if e.ppid <= 0 || e.ppid >= cur {
                return false;
            }
            cur = e.ppid;
        }
        false
    }
}

pub(crate) struct Procs {
    pub table: Mutex<Table>,
    /// Signalled on every exit.
    pub cond: Condvar,
}

impl Wakeable for Procs {
    fn wake(&self) {
        let _t = lock(&self.table);
        self.cond.notify_all();
    }
}

/// A pipe end or connection owned by a process (lnx_proc and lnx_net handles).
pub(crate) enum Handle {
    Read(PipeReader),
    Write(PipeWriter),
    Sock(TcpStream),
}

/// What a process's fd 0, 1 or 2 is connected to.
#[derive(Clone)]
pub(crate) enum Stdio {
    Null,
    Read(PipeReader),
    Write(PipeWriter),
    Tty(Arc<Tty>),
    File(Arc<File>),
    /// Lines go to the Android log, tagged.
    Log(Arc<str>),
}

impl Stdio {
    pub fn input(&self, proc: &Arc<Proc>) -> Box<dyn StdinStream + Sync> {
        match self {
            Stdio::Read(r) => Box::new(PipeIn::new(r.clone(), proc.clone())),
            Stdio::Tty(t) => Box::new(TtyIn::new(t.clone(), proc.clone())),
            Stdio::File(f) => match f.try_clone() {
                Ok(f) => Box::new(InputFile::new(f)),
                Err(_) => Box::new(ClosedInputStream),
            },
            _ => Box::new(ClosedInputStream),
        }
    }

    pub fn output(&self, proc: &Arc<Proc>) -> Box<dyn StdoutStream + Sync> {
        match self {
            Stdio::Write(w) => Box::new(PipeOut::new(w.clone(), proc.clone())),
            Stdio::Tty(t) => Box::new(TtyOut::new(t.clone())),
            Stdio::File(f) => match f.try_clone() {
                Ok(f) => Box::new(OutputFile::new(f)),
                Err(_) => Box::new(SinkOutputStream),
            },
            Stdio::Log(tag) => Box::new(Log(tag.clone())),
            _ => Box::new(SinkOutputStream),
        }
    }

    /// poll_oneoff readiness: `Some((nbytes, flags))` when ready, else
    /// registers `waker` for the next change.
    pub fn poll_ready(&self, read: bool, waker: &Waker) -> Option<(u64, u16)> {
        const HANGUP: u16 = 1;
        match (self, read) {
            (Stdio::Read(r), true) => {
                let mut st = r.pipe().state();
                if !st.buf.is_empty() {
                    Some((st.buf.len() as u64, 0))
                } else if st.writers == 0 {
                    Some((0, HANGUP))
                } else {
                    add_waker(&mut st.wakers, waker);
                    None
                }
            }
            (Stdio::Write(w), false) => {
                let mut st = w.pipe().state();
                if st.readers == 0 {
                    Some((0, HANGUP))
                } else if st.buf.len() < PIPE_CAP {
                    Some(((PIPE_CAP - st.buf.len()) as u64, 0))
                } else {
                    add_waker(&mut st.wakers, waker);
                    None
                }
            }
            (Stdio::Tty(t), true) => t.poll_read(waker),
            _ => Some((0, 0)),
        }
    }
}

/// The store data of one process.
pub(crate) struct ProcCtx {
    pub wasi: WasiP1Ctx,
    pub k: Arc<KernelInner>,
    pub proc: Arc<Proc>,
    pub grants: Grants,
    /// The working directory it was started in (wasi-libc itself always
    /// starts at "/"; PWD tells the guest).
    pub cwd: String,
    pub stdio: [Stdio; 3],
    pub handles: BTreeMap<u32, Handle>,
    pub next_handle: u32,
    /// Wakes lnx_net.poll; made on its first call.
    pub poll_waker: Option<Arc<PollWaker>>,
    pub limits: StoreLimits,
}

impl ProcCtx {
    pub fn add_handle(&mut self, h: Handle) -> Result<u32, Errno> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(Errno::Inval);
        }
        while self.next_handle == 0 || self.handles.contains_key(&self.next_handle) {
            self.next_handle = self.next_handle.wrapping_add(1);
        }
        let id = self.next_handle;
        self.next_handle = id.wrapping_add(1);
        self.handles.insert(id, h);
        Ok(id)
    }
}

/// stdout/stderr of apps started by the Android UI: one log line per line.
pub(crate) struct Log(Arc<str>);

impl IsTerminal for Log {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Log {
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(LogOut { tag: self.0.clone(), line: Vec::new() })
    }
    // Only WASIp3 uses this; wlinux runs p1 guests.
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }
}

struct LogOut {
    tag: Arc<str>,
    line: Vec<u8>,
}

impl LogOut {
    fn emit(&mut self) {
        if !self.line.is_empty() {
            log::info!("[{}] {}", self.tag, String::from_utf8_lossy(&self.line));
            self.line.clear();
        }
    }
}

impl Drop for LogOut {
    fn drop(&mut self) {
        self.emit();
    }
}

#[async_trait]
impl Pollable for LogOut {
    async fn ready(&mut self) {}
}

impl OutputStream for LogOut {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        for &b in bytes.iter() {
            if b == b'\n' {
                self.emit();
            } else {
                self.line.push(b);
                if self.line.len() >= 4096 {
                    self.emit();
                }
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }
    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(64 * 1024)
    }
}
