// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// Copyright (c) 2026 Pooya Parsa <pooya@pi0.io>
//! The network card (the kernel's kwnet driver). It passes Ethernet frames
//! through a socket pair and knows nothing else: the other end, which decides
//! what Linux may reach, is [`crate::gateway`], in another process on Android.

use crate::{Handle, Host, IRQ_NET, bytes, parts};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use std::collections::VecDeque;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixDatagram;
use std::sync::{Arc, Mutex, PoisonError};
use wasmtime::{Caller, Linker, Result};

pub(crate) const GUEST_MAC: [u8; 6] = [2, 0, 0, 0, 2, 15];
/// An Ethernet frame with 1500 bytes of data.
pub(crate) const MAX_FRAME: usize = 1514;
/// Frames waiting for the kernel; the rest is lost, as on a real network card.
const MAX_QUEUE: usize = 1024;

/// The two ends of a machine's network cable: one for [`crate::Config::net`],
/// one for [`crate::gateway::run`].
pub fn cable() -> io::Result<(UnixDatagram, UnixDatagram)> {
    // Keeps frames apart, and unlike a datagram pair it tells when one end closes.
    let (a, b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    Ok((a.into(), b.into()))
}

type Queue = Arc<Mutex<VecDeque<Vec<u8>>>>;

pub(crate) struct Net {
    cable: UnixDatagram,
    queue: Queue,
}

impl Net {
    pub fn new(cable: UnixDatagram, handle: Handle) -> io::Result<Net> {
        let queue = Queue::default();
        let (reader, to_kernel) = (cable.try_clone()?, queue.clone());
        std::thread::Builder::new().name("linux-net".into()).spawn(move || {
            let mut buf = [0; MAX_FRAME];
            while let Ok(n @ 1..) = reader.recv(&mut buf) {
                let mut queue = to_kernel.lock().unwrap_or_else(PoisonError::into_inner);
                if queue.len() < MAX_QUEUE {
                    queue.push_back(buf[..n].to_vec());
                }
                drop(queue);
                handle.raise(IRQ_NET);
            }
        })?;
        Ok(Net { cable, queue })
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        // Ends the thread above and the gateway.
        let _ = self.cable.shutdown(Shutdown::Both);
    }
}

pub(crate) fn link(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap("unkernel", "wasm_driver_net_init", |mut caller: Caller<'_, Host>, mac: i64| -> Result<i64> {
        let (mem, host) = parts(&mut caller)?;
        if host.net.is_none() {
            return Ok(-1);
        }
        bytes(mem, mac as u64, 6)?.copy_from_slice(&GUEST_MAC);
        Ok(0)
    })?;
    linker.func_wrap(
        "unkernel",
        "wasm_driver_net_send",
        |mut caller: Caller<'_, Host>, buf: i64, len: i64| -> Result<i64> {
            let (mem, host) = parts(&mut caller)?;
            let frame = bytes(mem, buf as u64, len as u64)?;
            if let (Some(net), 14..=MAX_FRAME) = (&host.net, frame.len()) {
                // A closed cable loses frames, as a real one does.
                let _ = net.cable.send(frame);
            }
            Ok(len)
        },
    )?;
    linker.func_wrap("unkernel", "wasm_driver_net_rx_len", |caller: Caller<'_, Host>| -> i64 {
        let Some(net) = &caller.data().net else { return 0 };
        let queue = net.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.front().map_or(0, |f| f.len() as i64)
    })?;
    linker.func_wrap(
        "unkernel",
        "wasm_driver_net_recv",
        |mut caller: Caller<'_, Host>, buf: i64, max: i64| -> Result<i64> {
            let (mem, host) = parts(&mut caller)?;
            let Some(net) = &host.net else { return Ok(0) };
            let frame = net.queue.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let Some(frame) = frame else { return Ok(0) };
            // No buffer: the kernel only drops the frame.
            if buf != 0 {
                let n = frame.len().min(max.max(0) as usize);
                bytes(mem, buf as u64, n as u64)?.copy_from_slice(&frame[..n]);
            }
            Ok(frame.len() as i64)
        },
    )?;
    Ok(())
}
