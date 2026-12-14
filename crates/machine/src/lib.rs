// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// Copyright (c) 2026 Pooya Parsa <pooya@pi0.io>
//! The Linux machine: hosts the unkernel Linux kernel, one wasm module, under
//! wasmtime. The host side is translated to Rust from unkernel's MIT-licensed
//! JavaScript SDK (js/core/{kernel,wasi,block,jit}.ts). The kernel itself is a
//! separate GPL-2.0 program that this crate only loads.
//!
//! The kernel and everything in it are untrusted. They reach the host only
//! through the imports linked here: a console, clocks, random bytes, the disk
//! files and the network cable given in [`Config`]. Every address the kernel
//! passes is checked.

pub mod backup;
mod calls;
mod disk;
mod files;
pub mod gateway;
mod jit;
mod net;
pub mod remote;
mod sched;
mod wasi;
mod zone;

pub use calls::Line;
pub use disk::Disk;
pub use net::cable;

use std::collections::VecDeque;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;
use wasmtime::{
    Caller, Engine, Error, ExternType, Func, Linker, Memory, MemoryType, Module, Result, Store, Val, bail,
};

/// Host interrupt bits in the kernel's `wasm_host_irqs` word.
const IRQ_CONSOLE: u32 = 1 << 1;
const IRQ_NET: u32 = 1 << 2;
/// Write every file system to its disk.
const IRQ_SYNC: u32 = 1 << 4;
const ENODEV: i32 = 19;
const PAGE: u64 = 65536;

pub struct Config {
    pub memory_mib: u32,
    /// `/dev/wda`, `/dev/wdb`, ... in this order.
    pub disks: Vec<Disk>,
    /// One end of a [`cable`], for a machine with a network.
    pub net: Option<UnixDatagram>,
    /// Console output of the guest.
    pub output: Box<dyn FnMut(&[u8]) + Send>,
}

/// Why the machine stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    PowerOff,
    Halt,
    Restart,
    Panic(String),
    /// [`Handle::stop`].
    Stopped,
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Exit {}

/// Controls a machine from other threads.
#[derive(Clone, Default)]
pub struct Handle(Arc<Shared>);

#[derive(Default)]
pub(crate) struct Shared {
    input: Mutex<VecDeque<u8>>,
    /// Wakes an idle kernel; used with `input`.
    wake: Condvar,
    /// Interrupts to raise. Only the kernel's thread may touch its memory, so
    /// it moves them there itself ([`Host::take_irqs`]).
    irqs: AtomicU32,
    stop: AtomicBool,
    /// Rows << 16 | columns.
    console_size: AtomicU32,
}

impl Handle {
    pub fn send_input(&self, bytes: &[u8]) {
        self.0.input.lock().unwrap_or_else(PoisonError::into_inner).extend(bytes);
        self.raise(IRQ_CONSOLE);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.0.console_size.store(u32::from(rows) << 16 | u32::from(cols), SeqCst);
        self.raise(IRQ_CONSOLE);
    }

    /// Ends the machine at its next idle wait, yield or clock read. The guest
    /// is not told: unwritten data is lost.
    pub fn stop(&self) {
        self.0.stop.store(true, SeqCst);
        self.raise(0);
    }

    fn raise(&self, bits: u32) {
        // Under the lock, so that a kernel about to wait cannot miss it.
        let _input = self.0.input.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.irqs.fetch_or(bits, SeqCst);
        self.0.wake.notify_all();
    }
}

/// What the kernel module's bundle carries next to the code.
pub struct Bundle {
    pub initrd: Vec<u8>,
    pub cmdline: String,
    /// An empty data disk, for [`Disk::create`].
    pub data_disk: Vec<u8>,
}

impl Bundle {
    pub fn parse(wasm: &[u8]) -> Result<Bundle> {
        let mut b = Bundle { initrd: Vec::new(), cmdline: String::new(), data_disk: Vec::new() };
        for payload in wasmparser::Parser::new(0).parse_all(wasm) {
            if let wasmparser::Payload::CustomSection(c) = payload.map_err(|e| Error::msg(e.to_string()))? {
                match c.name() {
                    "unkernel.initrd" => b.initrd = c.data().to_vec(),
                    "unkernel.datadisk" => b.data_disk = c.data().to_vec(),
                    "unkernel.cmdline" => b.cmdline = String::from_utf8_lossy(c.data()).trim().to_string(),
                    _ => {}
                }
            }
        }
        if b.initrd.is_empty() {
            bail!("the kernel module carries no initramfs");
        }
        Ok(b)
    }
}

pub(crate) struct Host {
    memory: Option<Memory>,
    irq_addr: u64,
    jit: jit::Jit,
    sched: sched::Sched,
    shared: Arc<Shared>,
    output: Box<dyn FnMut(&[u8]) + Send>,
    disks: Vec<Disk>,
    net: Option<net::Net>,
    start: Instant,
    args: Vec<Vec<u8>>,
    initrd: Vec<u8>,
    /// Read position of the open initrd, if it is open.
    initrd_pos: Option<usize>,
    /// The end of what the kernel wrote to stderr: the panic message.
    stderr: Vec<u8>,
}

impl Host {
    /// Moves raised interrupts into the kernel's memory; fails once stopped.
    fn take_irqs(&mut self, mem: &mut [u8]) -> Result<()> {
        if self.shared.stop.load(SeqCst) {
            return Err(Exit::Stopped.into());
        }
        let bits = self.shared.irqs.swap(0, SeqCst);
        if bits != 0 {
            let word = bytes(mem, self.irq_addr, 4)?;
            let old = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            word.copy_from_slice(&(old | bits).to_le_bytes());
        }
        Ok(())
    }
}

/// `len` bytes of the kernel's memory at `addr`, or an error that ends the
/// machine if they are not all inside it.
pub(crate) fn bytes(mem: &mut [u8], addr: u64, len: u64) -> Result<&mut [u8]> {
    let end = addr.checked_add(len).filter(|&e| e <= mem.len() as u64);
    match end {
        Some(end) => Ok(&mut mem[addr as usize..end as usize]),
        None => bail!("the kernel passed a bad address: {addr:#x}+{len:#x}"),
    }
}

/// The kernel's memory and the host state, borrowed together.
pub(crate) fn parts<'a>(caller: &'a mut Caller<'_, Host>) -> Result<(&'a mut [u8], &'a mut Host)> {
    match caller.data().memory {
        Some(m) => Ok(m.data_and_store_mut(caller)),
        None => bail!("the kernel ran before its memory was set up"),
    }
}

/// Boots the kernel and runs it on this thread until it ends.
pub fn run(module: &Module, bundle: Bundle, config: Config, handle: &Handle) -> Result<Exit> {
    let net = config.net.map(|cable| net::Net::new(cable, handle.clone())).transpose()?;
    let mut store = Store::new(
        module.engine(),
        Host {
            memory: None,
            irq_addr: 0,
            jit: Default::default(),
            sched: Default::default(),
            shared: handle.0.clone(),
            output: config.output,
            disks: config.disks,
            net,
            start: Instant::now(),
            args: [b"vmlinux\0".to_vec(), [bundle.cmdline.as_bytes(), b" quiet\0"].concat()].into(),
            initrd: bundle.initrd,
            initrd_pos: None,
            stderr: Vec::new(),
        },
    );
    // Fixed size: the kernel takes its RAM size from it once, at boot.
    let pages = (u64::from(config.memory_mib) << 20).div_ceil(PAGE) as u32;
    let memory = Memory::new(&mut store, MemoryType::new(pages, Some(pages))?)?;
    store.data_mut().memory = Some(memory);

    let mut linker = Linker::new(module.engine());
    linker.define(&store, "env", "memory", memory)?;
    wasi::link(&mut linker)?;
    disk::link(&mut linker)?;
    sched::link(&mut linker)?;
    jit::link(&mut linker)?;
    net::link(&mut linker)?;
    link_kernel(&mut linker)?;
    stub_missing(&mut linker, &mut store, module)?;

    let instance = linker.instantiate(&mut store, module)?;
    let irqs = instance.get_global(&mut store, "wasm_host_irqs").and_then(|g| g.get(&mut store).i64());
    let Some(irqs) = irqs else { bail!("the kernel exports no wasm_host_irqs") };
    store.data_mut().irq_addr = irqs as u64;
    store.data_mut().jit.table = instance.get_table(&mut store, "__indirect_function_table");

    match sched::run(&mut store, &instance) {
        Ok(()) => bail!("the kernel ended without saying why"),
        Err(e) => match e.downcast_ref::<Exit>() {
            Some(exit) => Ok(exit.clone()),
            None => Err(e),
        },
    }
}

fn link_kernel(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap("unkernel", "wasm_driver_console_size", |caller: Caller<'_, Host>| -> i32 {
        caller.data().shared.console_size.load(SeqCst) as i32
    })?;
    linker.func_wrap(
        "unkernel",
        "wasm_dump_stacktrace",
        |mut caller: Caller<'_, Host>, buf: i64, max: i64| -> Result<()> {
            // No trace: an empty C string.
            if max > 0 {
                bytes(parts(&mut caller)?.0, buf as u64, 1)?[0] = 0;
            }
            Ok(())
        },
    )?;
    Ok(())
}

/// Devices this host does not have: their probe answers ENODEV, so the kernel
/// registers nothing and calls nothing else of them.
fn stub_missing(linker: &mut Linker<Host>, store: &mut Store<Host>, module: &Module) -> Result<()> {
    for import in module.imports() {
        let (from, name) = (import.module().to_string(), import.name().to_string());
        if linker.get(&mut *store, &from, &name).is_ok() {
            continue;
        }
        let ExternType::Func(ty) = import.ty() else { bail!("unknown kernel import {from}.{name}") };
        let probe = name.starts_with("wasm_driver_") && name.ends_with("_init");
        let label = name.clone();
        let wide = ty.results().next().is_some_and(|t| t.is_i64());
        let func = Func::new(&mut *store, ty, move |_, _, results| {
            if !probe {
                bail!("the kernel called {label}, which this host does not have");
            }
            results[0] = if wide { Val::I64(-i64::from(ENODEV)) } else { Val::I32(-ENODEV) };
            Ok(())
        });
        linker.define(&*store, &from, &name, func)?;
    }
    Ok(())
}

/// Engine settings for the kernel. Its memory is checked by the hardware (4 GiB
/// of address space and a signal handler), which is 1.75 times as fast as
/// checks in the code. The guard is larger than any constant offset that the
/// kernel adds to an address; a small one brings most checks back. So this engine belongs in a process of its own; PLAN.md,
/// "Easy to break", rules 2 and 3 are for the process that runs the app.
pub fn engine() -> Result<Engine> {
    Engine::new(&engine_config())
}

pub fn engine_config() -> wasmtime::Config {
    let mut config = wasmtime::Config::new();
    config
        .signals_based_traps(true)
        .memory_reservation(1 << 32)
        .memory_guard_size(32 << 20)
        .wasm_wide_arithmetic(true)
        // Only where in a function a trap was; it is a seventh of the kernel.
        .generate_address_map(false)
        .max_wasm_stack(1 << 20);
    config
}

#[cfg(test)]
pub(crate) fn test_host(disks: Vec<Disk>) -> Host {
    Host {
        memory: None,
        irq_addr: 0,
        jit: Default::default(),
        sched: Default::default(),
        shared: Arc::default(),
        output: Box::new(|_| {}),
        disks,
        net: None,
        start: Instant::now(),
        args: Vec::new(),
        initrd: Vec::new(),
        initrd_pos: None,
        stderr: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_outside_the_memory_are_errors() {
        let mut mem = [0; 16];
        assert_eq!(bytes(&mut mem, 8, 8).unwrap().len(), 8);
        for (addr, len) in [(8, 9), (17, 0), (u64::MAX, 1), (1, u64::MAX)] {
            assert!(bytes(&mut mem, addr, len).is_err());
        }
    }

    #[test]
    fn interrupts_reach_the_kernel_once_and_stop_ends_it() {
        let mut host = test_host(vec![]);
        let handle = Handle(host.shared.clone());
        let mut mem = [0; 16];
        handle.send_input(b"ls\n");
        host.take_irqs(&mut mem).unwrap();
        assert_eq!(mem[0], IRQ_CONSOLE as u8);
        mem[0] = 0;
        host.take_irqs(&mut mem).unwrap();
        assert_eq!(mem[0], 0);
        handle.stop();
        let stopped = host.take_irqs(&mut mem).unwrap_err();
        assert_eq!(stopped.downcast_ref::<Exit>(), Some(&Exit::Stopped));
    }
}
