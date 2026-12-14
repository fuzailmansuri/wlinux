// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! Boots a kernel in this terminal, for tests on a computer:
//!   boot KERNEL.wasm MEMORY_MIB SECONDS [DISK[:ro]]...
//! It stops after SECONDS. A DISK that does not exist is created as an empty
//! data disk. The compiled kernel is kept next to KERNEL.wasm.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use wasmtime::{Error, Module, Result};
use wlx_machine::{Bundle, Config, Disk, Handle, cable, engine, gateway, run};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, kernel, memory, seconds, disks @ ..] = &args[..] else {
        return Err(Error::msg("usage: boot KERNEL.wasm MEMORY_MIB SECONDS [DISK[:ro]]..."));
    };
    let (memory_mib, seconds) = (memory.parse()?, seconds.parse()?);
    let engine = engine()?;
    let wasm = std::fs::read(kernel)?;
    let bundle = Bundle::parse(&wasm)?;

    let t = Instant::now();
    let cache = Path::new(kernel).with_extension("cwasm");
    let module = match std::fs::read(&cache) {
        // SAFETY: this tool wrote the file itself; wasmtime checks that it is
        // for this version and these settings.
        Ok(bytes) => unsafe { Module::deserialize(&engine, bytes)? },
        Err(_) => {
            let m = Module::new(&engine, &wasm)?;
            std::fs::write(&cache, m.serialize()?)?;
            m
        }
    };
    eprintln!("[boot] kernel ready after {:.2?}", t.elapsed());

    let mut open = Vec::new();
    for d in disks {
        let (path, ro) = d.strip_suffix(":ro").map_or((d.as_str(), false), |p| (p, true));
        if !ro && !Path::new(path).exists() {
            Disk::create(&bundle.data_disk, Path::new(path))?;
        }
        open.push(Disk::new(std::fs::File::options().read(true).write(!ro).open(path)?, ro)?);
    }
    let handle = Handle::default();
    let (stdin, timer) = (handle.clone(), handle.clone());
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut buf) {
            stdin.send_input(&buf[..n]);
        }
    });
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds));
        timer.stop();
    });

    let (net, far_end) = cable()?;
    std::thread::spawn(move || {
        if let Err(e) = gateway::run(far_end, &AtomicBool::new(false), None, None) {
            eprintln!("[boot] the network failed: {e}");
        }
    });

    let t = Instant::now();
    let output = Box::new(|b: &[u8]| {
        let mut out = std::io::stdout();
        let _ = out.write_all(b).and_then(|()| out.flush());
    });
    let machine = std::thread::Builder::new().stack_size(4 << 20).spawn(move || {
        run(&module, bundle, Config { memory_mib, disks: open, net: Some(net), output }, &handle)
    })?;
    let exit = machine.join().map_err(|_| Error::msg("the machine's thread panicked"))?;
    eprintln!("\n[boot] ended after {:.2?}: {exit:?}", t.elapsed());
    Ok(())
}
