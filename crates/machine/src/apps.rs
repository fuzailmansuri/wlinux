// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! How the app installs programs in Linux. Linux calls the router (guest-login.sh)
//! and waits; each call carries out one `apk` command, then Linux calls again. The
//! app sends the command's arguments in a line, and gets what apk prints and a last
//! line, "end" and apk's exit status. Nothing that Linux sends is to be trusted.

use std::io;
use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Where Linux calls, at the router's address.
pub(crate) const PORT: u16 = 565;

/// Linux's latest call, until the app takes it.
#[derive(Default)]
pub struct Apps(Mutex<Option<UnixStream>>, Condvar);

impl Apps {
    pub const fn new() -> Apps {
        Apps(Mutex::new(None), Condvar::new())
    }

    fn call(&self) -> MutexGuard<'_, Option<UnixStream>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a call from Linux. Returns its end.
    pub(crate) fn connect(&self) -> io::Result<TcpStream> {
        let (ours, theirs) = UnixStream::pair()?;
        theirs.set_nonblocking(true)?;
        *self.call() = Some(ours);
        self.1.notify_one();
        // As for the shared folder, every stream socket will do.
        Ok(OwnedFd::from(theirs).into())
    }

    /// A call to send a command to. None if Linux does not call in time.
    pub fn wait(&self, time: Duration) -> Option<UnixStream> {
        let waited = self.1.wait_timeout_while(self.call(), time, |call| call.is_none());
        waited.unwrap_or_else(PoisonError::into_inner).0.take()
    }

    /// Forgets the call of a machine that has ended.
    pub fn clear(&self) {
        *self.call() = None;
    }
}
