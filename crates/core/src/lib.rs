//! wlinux runtime (B1): runs WASI preview1 modules as processes, with pipes,
//! terminals, sandboxed filesystems and the lnx_* host calls.
//! See docs/ARCHITECTURE.md "Runtime (wlx-core, B1)".

mod abi;
mod fs;
mod kernel;
mod manifest;
mod net;
mod pipe;
mod proc;
mod tty;

pub use manifest::{FsGrant, FsMode, Grants, Kind, Manifest};
pub use wlx_api::{Errno, Pid};

use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use wlx_api::{ProcessControl, TtyPort, TtySink, WindowHost};

pub struct KernelConfig {
    /// The guest's "/". Created if missing.
    pub rootfs: PathBuf,
    /// Compiled modules. Must be app-private and outside `rootfs`.
    pub cache_dir: PathBuf,
    pub windows: Arc<dyn WindowHost>,
}

/// Serialized as "running" / "zombie".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcState {
    Running,
    /// Exited, not yet waited for by its parent.
    Zombie,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcInfo {
    pub pid: Pid,
    /// 0 for processes started by the host.
    pub ppid: Pid,
    pub name: String,
    pub state: ProcState,
}

/// The runtime. Cheap to clone; Send + Sync.
#[derive(Clone)]
pub struct Kernel {
    k: Arc<kernel::KernelInner>,
}

impl Kernel {
    pub fn new(cfg: KernelConfig) -> anyhow::Result<Kernel> {
        Ok(Kernel { k: kernel::KernelInner::new(&cfg.rootfs, &cfg.cache_dir, cfg.windows)? })
    }

    /// Starts an installed app with its own grants; stdout/stderr go to the log.
    pub fn launch(&self, app: &str, args: &[String]) -> Result<Pid, Errno> {
        self.k.launch(app, args)
    }

    /// Starts `argv` (default `/bin/sh -l`; a bare name means `/bin/<name>`)
    /// as the leader of a new session on a new terminal.
    pub fn spawn_on_tty(
        &self,
        argv: &[String],
        sink: Arc<dyn TtySink>,
        cols: u16,
        rows: u16,
    ) -> Result<(Pid, Arc<dyn TtyPort>), Errno> {
        let (pid, tty) = self.k.spawn_on_tty(argv, sink, cols, rows)?;
        Ok((pid, tty))
    }

    /// Signals `pid` and all its descendants.
    pub fn kill(&self, pid: Pid, sig: u32) {
        self.k.kill_tree(pid, sig);
    }

    pub fn processes(&self) -> Vec<ProcInfo> {
        self.k.processes()
    }

    pub fn apps(&self) -> Vec<Manifest> {
        self.k.apps()
    }

    /// Compiles every installed app into the cache (blocking: call it on
    /// a background thread at start-up).
    pub fn warm_cache(&self) {
        self.k.warm_cache()
    }

    /// The manifest embedded in the package (custom section
    /// `wlinux.manifest`), or a default one. Errors explain why the file
    /// is not a runnable wasm32-wasip1 command.
    pub fn inspect_package(&self, wasm: &[u8]) -> Result<Manifest, String> {
        self.k.inspect_package(wasm)
    }

    pub fn install(&self, wasm: &[u8], manifest: Manifest) -> Result<(), String> {
        self.k.install(wasm, manifest)
    }

    pub fn uninstall(&self, app: &str) -> Result<(), String> {
        self.k.uninstall(app)
    }

    /// Addition: waits up to `timeout` for a host-started process (launch,
    /// spawn_on_tty) to exit and returns its status (0-255, or 128 + signal).
    /// Statuses of the last 64 such exits are kept.
    pub fn wait_exit(&self, pid: Pid, timeout: Duration) -> Option<i32> {
        self.k.wait_exit(pid, timeout)
    }

    /// For tests: how many modules were compiled (not loaded from a cache).
    #[doc(hidden)]
    pub fn modules_compiled(&self) -> usize {
        self.k.modules_compiled()
    }
}

impl ProcessControl for Kernel {
    fn kill(&self, pid: Pid, sig: u32) {
        self.k.kill_tree(pid, sig);
    }
}
