// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// Copyright (c) 2026 Pooya Parsa <pooya@pi0.io>
//! Compiled mode. The kernel's CPU emulator turns guest code that runs often
//! into small wasm modules, and the host compiles each and puts its function
//! in a slot of the kernel's function table. Translated from js/core/jit.ts.
//!
//! These modules are as untrusted as the kernel and get no more than it has:
//! its memory and its function table.

use crate::{Host, bytes, parts};
use std::collections::HashMap;
use wasmtime::{AsContextMut, Caller, Extern, Instance, Linker, Module, Ref, Result, Table, bail, format_err};

const CAP_AVAILABLE: i32 = 1;
const CAP_MEM32: i32 = 2;
const CAP_TABLE: i32 = 16;
const CAP_SIMD: i32 = 32;
/// Relaxed multiply-adds are fused: always so on arm64, not on every x86.
const CAP_FMA: i32 = if cfg!(target_arch = "aarch64") { 64 } else { 0 };
const CAP_TAIL: i32 = 128;
const CAP_CHAIN: i32 = 512;
const CAP_WIDE_MUL: i32 = 1024;

/// The emulator's buffer is 32 KiB; anything much larger is not from it.
const MAX_MODULE: u64 = 1 << 20;
/// wasmtime frees no compiled code before the machine ends. Once there is this
/// much of it, the emulator interprets whatever is new.
const MAX_CODE: usize = 128 << 20;

#[derive(Default)]
pub(crate) struct Jit {
    /// The kernel's function table.
    pub table: Option<Table>,
    /// The function that each filled slot held before.
    saved: HashMap<u32, Ref>,
    /// Bytes of code compiled so far.
    code: usize,
}

pub(crate) fn link(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap("unkernel", "kw_host_jit_caps", |caller: Caller<'_, Host>| -> i32 {
        if caller.data().jit.table.is_none() {
            return 0;
        }
        CAP_AVAILABLE | CAP_MEM32 | CAP_TABLE | CAP_SIMD | CAP_FMA | CAP_TAIL | CAP_CHAIN | CAP_WIDE_MUL
    })?;
    linker.func_wrap(
        "unkernel",
        "kw_host_jit_compile",
        |mut caller: Caller<'_, Host>, ptr: i64, len: i64, slot: i32, _flags: i32| -> i32 {
            match compile(&mut caller, ptr as u64, len as u64, slot as u32) {
                // 2: compiling is slow here, so compile only what runs a lot.
                Ok(()) => 2,
                // The emulator interprets that code for good.
                Err(_) => -1,
            }
        },
    )?;
    linker.func_wrap(
        "unkernel",
        "kw_host_jit_free",
        |mut caller: Caller<'_, Host>, slot: i32| -> Result<()> {
            let jit = &mut caller.data_mut().jit;
            let (table, original) = (jit.table, jit.saved.remove(&(slot as u32)));
            if let (Some(table), Some(original)) = (table, original) {
                table.set(&mut caller, slot as u32 as u64, original)?;
            }
            Ok(())
        },
    )?;
    Ok(())
}

fn compile(caller: &mut Caller<'_, Host>, ptr: u64, len: u64, slot: u32) -> Result<()> {
    let Jit { table: Some(table), code, .. } = caller.data().jit else { bail!("no function table") };
    if len > MAX_MODULE || code >= MAX_CODE {
        bail!("too much code");
    }
    // The emulator owns its slots: they hold a function already. Slot 0 is null.
    let held = table.get(caller.as_context_mut(), slot.into());
    let Some(held @ Ref::Func(Some(_))) = held else { bail!("bad slot {slot}") };
    let Some(memory) = caller.data().memory else { bail!("no memory") };
    let engine = caller.engine().clone();
    let module = Module::new(&engine, bytes(parts(caller)?.0, ptr, len)?)?;
    let mut imports: Vec<Extern> = Vec::new();
    for import in module.imports() {
        imports.push(match (import.module(), import.name()) {
            ("env", "memory") => memory.into(),
            ("env", "table") => table.into(),
            (from, name) => bail!("unknown import {from}.{name}"),
        });
    }
    let instance = Instance::new(caller.as_context_mut(), &module, &imports)?;
    let f = instance.get_func(caller.as_context_mut(), "f").ok_or_else(|| format_err!("no function f"))?;
    table.set(caller.as_context_mut(), slot.into(), Ref::Func(Some(f)))?;
    let range = module.image_range();
    let jit = &mut caller.data_mut().jit;
    jit.code += range.end as usize - range.start as usize;
    jit.saved.entry(slot).or_insert(held);
    Ok(())
}
