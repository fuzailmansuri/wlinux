//! Phase 0 smoke test: the toolchain can build a wasm32-wasip1 guest and run
//! it with the engine settings wlinux uses on Android.
//! Needs userland built first: (cd userland && ../scripts/build cargo build --release)

use wasmtime::{Config, Engine, Linker, Module, Store};
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

#[test]
fn hello_runs_under_wasi_p1() -> anyhow::Result<()> {
    run(None)
}

/// armeabi-v7a phones interpret Pulley bytecode; pulley64 is its 64-bit twin.
#[test]
fn hello_runs_on_pulley() -> anyhow::Result<()> {
    run(Some("pulley64"))
}

fn run(isa: Option<&str>) -> anyhow::Result<()> {
    let target = std::env::var("CARGO_TARGET_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").into());
    let wasm = std::path::Path::new(&target).join("wasm32-wasip1/release/hello.wasm");
    let bytes = std::fs::read(&wasm)
        .map_err(|e| anyhow::anyhow!("{}: {e} (build userland first)", wasm.display()))?;

    let mut cfg = Config::new();
    cfg.signals_based_traps(false)
        .memory_reservation(64 << 20)
        .memory_guard_size(0)
        .epoch_interruption(true);
    if let Some(t) = isa {
        cfg.target(t)?;
    }
    let engine = Engine::new(&cfg)?;

    // Android rule: load compiled code from bytes (anonymous memory), never from a file mapping.
    let compiled = engine.precompile_module(&bytes)?;
    let module = unsafe { Module::deserialize(&engine, &compiled)? };

    let stdout = MemoryOutputPipe::new(4096);
    let ctx = WasiCtxBuilder::new()
        .args(&["hello", "phase", "0"])
        .stdout(stdout.clone())
        .build_p1();
    let mut store = Store::new(&engine, ctx);
    store.set_epoch_deadline(u64::MAX / 2);

    let mut linker: Linker<WasiP1Ctx> = Linker::new(&engine);
    p1::add_to_linker_sync(&mut linker, |c| c)?;
    let instance = linker.instantiate(&mut store, &module)?;
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;

    let err = start.call(&mut store, ()).expect_err("guest calls exit(3)");
    assert_eq!(err.downcast_ref::<I32Exit>().map(|e| e.0), Some(3));
    assert_eq!(String::from_utf8_lossy(&stdout.contents()), "hello from wasm: phase 0\n");
    Ok(())
}
