// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! Compiles the kernel for phones, at build time (needs --features cross):
//!   precompile KERNEL.wasm OUT_DIR ABI...
//! writes OUT_DIR/kernel-ABI.cwz, gzipped, unless it is up to date.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use wasmtime::{Engine, Error, Result};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, kernel, out, abis @ ..] = &args[..] else {
        return Err(Error::msg("usage: precompile KERNEL.wasm OUT_DIR ABI..."));
    };
    let wasm = std::fs::read(kernel)?;
    for abi in abis {
        let mut config = wlx_machine::engine_config();
        config.target(match abi.as_str() {
            "arm64-v8a" => "aarch64-linux-android",
            "x86_64" => "x86_64-linux-android",
            _ => return Err(Error::msg(format!("Linux cannot run on {abi}"))),
        })?;
        let engine = Engine::new(&config)?;
        let mut key = DefaultHasher::new();
        (&wasm, engine.precompile_compatibility_hash()).hash(&mut key);
        let key = format!("{:x}", key.finish());

        let file = Path::new(out).join(format!("kernel-{abi}.cwz"));
        let key_file = file.with_extension("key");
        if file.exists() && std::fs::read_to_string(&key_file).is_ok_and(|k| k == key) {
            continue;
        }
        println!("compiling the Linux kernel for {abi}");
        let _ = std::fs::remove_file(&key_file);
        let code = engine.precompile_module(&wasm)?;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut gz, &code)?;
        std::fs::write(&file, gz.finish()?)?;
        std::fs::write(&key_file, &key)?;
    }
    Ok(())
}
