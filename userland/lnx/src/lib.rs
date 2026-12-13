//! Guest SDK for wlinux programs (wasm32-wasip1).
//!
//! - [`proc`]: spawn, wait, kill, pipes, process list (`lnx_proc`)
//! - [`tty`]: terminal size, raw/cooked mode, foreground process (`lnx_tty`)
//! - [`gfx`]: windows and input events (`lnx_gfx`)
//! - [`net`]: TCP connections, and a poll over them and stdio (`lnx_net`)
//! - [`draw`]: a software canvas with lines, rects, blits and a bitmap font
//! - [`fnmatch`]: shell-style wildcard matching
//!
//! The raw imports live in [`sys`]. Off wasm (host tests) they are stubs
//! that fail with ENOSYS.

pub mod draw;
pub mod font;
pub mod gfx;
pub mod net;
pub mod proc;
pub mod sys;
pub mod tty;

mod glob;
pub use glob::fnmatch;

use std::fmt;

/// A WASI preview1 errno returned by a host call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Errno(pub u32);

impl Errno {
    pub const AGAIN: Errno = Errno(6);
    pub const BADF: Errno = Errno(8);
    pub const CHILD: Errno = Errno(12);
    pub const FAULT: Errno = Errno(21);
    pub const INVAL: Errno = Errno(28);
    pub const IO: Errno = Errno(29);
    pub const NOENT: Errno = Errno(44);
    pub const NOEXEC: Errno = Errno(45);
    pub const NOSYS: Errno = Errno(52);
    pub const NOTTY: Errno = Errno(59);
    pub const PERM: Errno = Errno(63);
    pub const PIPE: Errno = Errno(64);
    pub const NOTCAPABLE: Errno = Errno(76);

    fn check(code: u32) -> Result<(), Errno> {
        if code == 0 { Ok(()) } else { Err(Errno(code)) }
    }
}

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self.0 {
            6 => "Resource temporarily unavailable",
            8 => "Bad file descriptor",
            12 => "No child processes",
            14 => "Connection refused",
            15 => "Connection reset by peer",
            21 => "Bad address",
            23 => "No route to host",
            28 => "Invalid argument",
            29 => "I/O error",
            40 => "Network is unreachable",
            44 => "No such file or directory",
            45 => "Exec format error",
            52 => "Function not implemented",
            59 => "Not a terminal",
            63 => "Operation not permitted",
            64 => "Broken pipe",
            73 => "Connection timed out",
            76 => "Not permitted by the sandbox",
            n => return write!(f, "error {n}"),
        };
        f.write_str(msg)
    }
}

impl std::error::Error for Errno {}

impl From<Errno> for std::io::Error {
    fn from(e: Errno) -> Self {
        let kind = match e {
            Errno::PIPE => std::io::ErrorKind::BrokenPipe,
            Errno::NOENT => std::io::ErrorKind::NotFound,
            Errno::PERM | Errno::NOTCAPABLE => std::io::ErrorKind::PermissionDenied,
            _ => std::io::ErrorKind::Other,
        };
        std::io::Error::new(kind, e)
    }
}
