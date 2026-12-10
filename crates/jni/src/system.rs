//! `System`: the runtime (wlx-core) and the display server (wlx-display)
//! wired together, with the JSON shapes the Kotlin side reads
//! (docs/ARCHITECTURE.md, "JNI surface").

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use wlx_api::{Compositor, Errno, Pid, WindowId};
use wlx_core::{Kernel, KernelConfig, Manifest};
use wlx_display::Display;

/// abi/lnx_proc.h: a WASI process has no handlers, so the UI's "kill" is final.
const LNX_SIGKILL: u32 = 9;

pub struct System {
    pub kernel: Arc<Kernel>,
    pub display: Arc<Display>,
}

impl System {
    pub fn new(rootfs: PathBuf, cache_dir: PathBuf) -> anyhow::Result<System> {
        let display = wlx_display::new();
        let kernel = Arc::new(Kernel::new(KernelConfig { rootfs, cache_dir, windows: display.clone() })?);
        // Closing an app window twice kills an app that ignores LNX_EV_CLOSE.
        display.set_process_control(kernel.clone());
        Ok(System { kernel, display })
    }

    /// A gui app starts as is; a cli or tui app gets a terminal window. Returns the pid.
    pub fn launch(&self, app: &str) -> Result<Pid, Errno> {
        let manifest = self.kernel.apps().into_iter().find(|m| m.name == app).ok_or(Errno::Noent)?;
        if manifest.kind == "gui" {
            self.kernel.launch(app, &[])
        } else {
            self.terminal(&manifest.title, &[app.to_string()]).map(|(_, pid)| pid)
        }
    }

    /// A terminal window running the default shell. Returns the window id.
    pub fn open_terminal(&self) -> Result<WindowId, Errno> {
        self.terminal("Terminal", &[]).map(|(id, _)| id)
    }

    /// Create a terminal window and start `argv` (empty: the default shell) on its tty.
    fn terminal(&self, title: &str, argv: &[String]) -> Result<(WindowId, Pid), Errno> {
        let (id, sink) = self.display.create_terminal(title);
        let (cols, rows) = self.display.terminal_size(id).unwrap_or((80, 24));
        match self.kernel.spawn_on_tty(argv, sink, cols, rows) {
            Ok((pid, port)) => {
                self.display.attach_tty(id, port);
                Ok((id, pid))
            }
            Err(e) => {
                self.display.close(id);
                Err(e)
            }
        }
    }

    pub fn kill(&self, pid: Pid) {
        self.kernel.kill(pid, LNX_SIGKILL);
    }

    pub fn windows_json(&self) -> String {
        let list: Vec<Value> = self
            .display
            .windows()
            .into_iter()
            .map(|w| json!({"id": w.id, "owner": w.owner, "title": w.title, "focused": w.focused}))
            .collect();
        Value::Array(list).to_string()
    }

    pub fn apps_json(&self) -> String {
        to_json(&self.kernel.apps())
    }

    pub fn processes_json(&self) -> String {
        to_json(&self.kernel.processes())
    }

    pub fn inspect_package(&self, path: &str) -> String {
        let result = std::fs::read(path)
            .map_err(|e| format!("cannot read {path}: {e}"))
            .and_then(|wasm| self.kernel.inspect_package(&wasm));
        match result {
            Ok(manifest) => json!({ "manifest": manifest }).to_string(),
            Err(e) => error_json(&e),
        }
    }

    pub fn install_package(&self, path: &str, manifest_json: &str) -> String {
        let result = serde_json::from_str::<Manifest>(manifest_json)
            .map_err(|e| format!("bad manifest: {e}"))
            .and_then(|manifest| {
                let wasm = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
                self.kernel.install(&wasm, manifest)
            });
        match result {
            Ok(()) => json!({ "ok": true }).to_string(),
            Err(e) => error_json(&e),
        }
    }

    pub fn uninstall(&self, app: &str) -> bool {
        self.kernel.uninstall(app).map_err(|e| log::warn!("uninstall {app}: {e}")).is_ok()
    }
}

pub fn error_json(message: &str) -> String {
    json!({ "error": message }).to_string()
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| {
        log::error!("JSON encoding failed: {e}");
        "[]".into()
    })
}
