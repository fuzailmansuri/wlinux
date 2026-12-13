// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! Task switching. Every kernel task has a wasm stack of its own, and
//! `wasm_switch_to` leaves one for another. wasmtime runs a module on one
//! stack, so the kernel module is transformed with Binaryen's Asyncify pass
//! (its protocol: the header of Binaryen's src/passes/Asyncify.cpp): a call can
//! unwind its frames into memory, return to us, and later be rewound.
//!
//! The frames go through a second memory of the module, "stacks". Linux's own
//! code only ever addresses its first memory, so it cannot reach them.

use crate::{Exit, Host};
use std::collections::HashMap;
use std::sync::atomic::Ordering::SeqCst;
use wasmtime::{Caller, Instance, Linker, Memory, Result, Store, TypedFunc, bail, format_err};

/// Asyncify's data structure is at address 0 of "stacks": the position in the
/// frames and their limit, two u32. The frames follow it.
const DATA: i32 = 0;
const FRAMES: usize = 16;

type Task = i64;

#[derive(Clone)]
struct Control {
    stacks: Memory,
    start_unwind: TypedFunc<i32, ()>,
    stop_unwind: TypedFunc<(), ()>,
    start_rewind: TypedFunc<i32, ()>,
    stop_rewind: TypedFunc<(), ()>,
}

#[derive(Default)]
pub(crate) struct Sched {
    control: Option<Control>,
    /// The switch that the unwinding kernel asked for.
    switch: Option<Switch>,
    /// Rewinding: the task that switched back, which `wasm_switch_to` returns.
    resumed_by: Option<Task>,
}

struct Switch {
    prev: Task,
    next: Task,
    /// `next` starts on a fresh stack; one it had before is dropped.
    fresh: bool,
    /// `prev` never runs again.
    dead: bool,
}

/// The call that a task's stack began with; a rewind starts with it again.
#[derive(Clone, Copy)]
enum Entry {
    Boot,
    Fork(Task, Task),
}

struct Parked {
    entry: Entry,
    frames: Vec<u8>,
}

pub(crate) fn link(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap(
        "unkernel",
        "wasm_switch_to",
        |mut caller: Caller<'_, Host>, prev: i64, next: i64, fresh: i32, dead: i32| -> Result<i64> {
            let host = caller.data_mut();
            let control = host.sched.control.clone().ok_or_else(|| format_err!("task switch before start"))?;
            if let Some(by) = host.sched.resumed_by.take() {
                control.stop_rewind.call(&mut caller, ())?;
                return Ok(by);
            }
            if host.shared.stop.load(SeqCst) {
                return Err(Exit::Stopped.into());
            }
            host.sched.switch = Some(Switch { prev, next, fresh: fresh != 0, dead: dead != 0 });
            set_position(&control, &mut caller, FRAMES)?;
            control.start_unwind.call(&mut caller, DATA)?;
            Ok(0) // not used: the kernel is unwinding
        },
    )?;
    Ok(())
}

fn set_position(control: &Control, mut store: impl wasmtime::AsContextMut, at: usize) -> Result<()> {
    let stacks = control.stacks.data_mut(&mut store);
    let end = stacks.len() as u32;
    stacks[..4].copy_from_slice(&(at as u32).to_le_bytes());
    stacks[4..8].copy_from_slice(&end.to_le_bytes());
    Ok(())
}

/// Boots the kernel and runs its tasks until one ends the machine, which is
/// always an error: an [`Exit`], or a trap.
pub(crate) fn run(store: &mut Store<Host>, instance: &Instance) -> Result<()> {
    let stacks = instance.get_memory(&mut *store, "stacks");
    let Some(stacks) = stacks.filter(|m| m.data_size(&mut *store) > FRAMES) else {
        bail!("this kernel is not prepared for task switching");
    };
    let control = Control {
        stacks,
        start_unwind: instance.get_typed_func(&mut *store, "asyncify_start_unwind")?,
        stop_unwind: instance.get_typed_func(&mut *store, "asyncify_stop_unwind")?,
        start_rewind: instance.get_typed_func(&mut *store, "asyncify_start_rewind")?,
        stop_rewind: instance.get_typed_func(&mut *store, "asyncify_stop_rewind")?,
    };
    store.data_mut().sched.control = Some(control.clone());
    let boot = instance.get_typed_func::<(), ()>(&mut *store, "_start")?;
    let fork = instance.get_typed_func::<(i64, i64), ()>(&mut *store, "ret_from_fork")?;
    // A guest that starts very many tasks must not take more from the phone
    // than it was given: the parked frames may use as much as its own memory.
    let limit = store.data().memory.map_or(0, |m| m.data_size(&*store));

    let mut parked: HashMap<Task, Parked> = HashMap::new();
    let mut parked_bytes = 0;
    let mut entry = Entry::Boot;
    loop {
        match entry {
            Entry::Boot => boot.call(&mut *store, ())?,
            Entry::Fork(prev, next) => fork.call(&mut *store, (prev, next))?,
        }
        let Some(switch) = store.data_mut().sched.switch.take() else { bail!("a kernel task returned") };
        // Also checks that the frames fitted.
        control.stop_unwind.call(&mut *store, ())?;

        if !switch.dead {
            let data = control.stacks.data(&*store);
            let at = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            let frames = data.get(FRAMES..at).ok_or_else(|| format_err!("bad unwind position"))?.to_vec();
            parked_bytes += frames.len();
            if parked_bytes > limit {
                bail!("the guest runs too many tasks");
            }
            parked.insert(switch.prev, Parked { entry, frames });
        }
        let next = parked.remove(&switch.next);
        parked_bytes -= next.as_ref().map_or(0, |p| p.frames.len());
        if switch.fresh {
            entry = Entry::Fork(switch.prev, switch.next);
            continue;
        }
        let Some(next) = next else { bail!("switch to an unknown task {:#x}", switch.next) };
        let end = FRAMES + next.frames.len();
        control.stacks.data_mut(&mut *store)[FRAMES..end].copy_from_slice(&next.frames);
        set_position(&control, &mut *store, end)?;
        store.data_mut().sched.resumed_by = Some(switch.prev);
        control.start_rewind.call(&mut *store, DATA)?;
        entry = next.entry;
    }
}
