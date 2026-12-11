//! `System`: the runtime (wlx-core) and the display server (wlx-display)
//! wired together, with the JSON shapes the Kotlin side reads
//! (docs/ARCHITECTURE.md, "JNI surface").

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use wlx_api::{Compositor, Errno, Pid, WindowId};
use wlx_core::{Kernel, KernelConfig, Kind, Manifest};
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
        // Compile the apps now, so the first `ls` does not wait ~10 s for the compiler.
        let k = kernel.clone();
        if let Err(e) = std::thread::Builder::new().name("wlx-warm".into()).spawn(move || k.warm_cache()) {
            log::warn!("cannot start the cache warmer: {e}");
        }
        Ok(System { kernel, display })
    }

    /// A gui app starts as is; a cli or tui app gets a terminal window. Returns the pid.
    pub fn launch(&self, app: &str) -> Result<Pid, Errno> {
        let manifest = self.kernel.apps().into_iter().find(|m| m.name == app).ok_or(Errno::Noent)?;
        if manifest.kind == Kind::Gui {
            self.kernel.launch(app, &[])
        } else {
            // The module path: a bare name would need a /bin command link of that name.
            self.terminal(&manifest.title, &[format!("/bin/{app}.wasm")]).map(|(_, pid)| pid)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A System on an empty rootfs (no apps, no shell) in a fresh temp dir.
    fn system(name: &str) -> System {
        let dir = std::env::temp_dir().join(format!("wlx-jni-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        System::new(dir.join("rootfs"), dir.join("cache")).unwrap()
    }

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn empty_system_lists_nothing() {
        let s = system("empty");
        assert_eq!(parse(&s.windows_json()), json!([]));
        assert_eq!(parse(&s.apps_json()), json!([]));
        assert!(parse(&s.processes_json()).is_array());
    }

    #[test]
    fn failures_are_errnos_and_leave_no_window() {
        let s = system("errors");
        assert_eq!(s.launch("nope"), Err(Errno::Noent));
        // No /bin/sh: the shell cannot start and its terminal window goes away again.
        assert!(s.open_terminal().is_err());
        assert_eq!(parse(&s.windows_json()), json!([]));
        assert!(!s.uninstall("nope"));
    }

    #[test]
    fn package_errors_are_json() {
        let s = system("pkg");
        assert!(parse(&s.inspect_package("/nonexistent.wasm"))["error"].is_string());
        assert!(parse(&s.install_package("/nonexistent.wasm", "not json"))["error"].is_string());
        // Not a wasm module at all.
        let junk = std::env::temp_dir().join(format!("wlx-jni-junk-{}.wasm", std::process::id()));
        std::fs::write(&junk, b"not wasm").unwrap();
        assert!(parse(&s.inspect_package(junk.to_str().unwrap()))["error"].is_string());
    }
}
