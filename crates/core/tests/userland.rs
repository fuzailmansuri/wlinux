//! The real userland (sh, coreutils) through the real kernel, as on the
//! phone. Needs the modules: `(cd userland && ../scripts/build cargo build --release)`;
//! skipped (with a note) when they are missing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use wlx_api::{DisplayInfo, Errno, GuestEvent, Mode, Pid, TtyPort, TtySink, WindowHost, WindowId};
use wlx_core::{Kernel, KernelConfig};

const WAIT: Duration = Duration::from_secs(120);

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
}

/// Lays out a rootfs like the APK's (android/app/build.gradle.kts, UserlandRootfs).
fn rootfs(name: &str) -> Option<PathBuf> {
    let userland = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../userland");
    let wasm = target_dir().join("wasm32-wasip1/release");
    let root = target_dir().join("userland-tests").join(name);
    let _ = std::fs::remove_dir_all(&root);
    for d in ["bin", "etc/apps"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for f in ["profile", "motd"] {
        std::fs::copy(userland.join("rootfs/etc").join(f), root.join("etc").join(f)).unwrap();
    }
    for app in ["sh", "coreutils"] {
        let m = wasm.join(format!("{app}.wasm"));
        if !m.is_file() {
            eprintln!("skipped: {} not built", m.display());
            return None;
        }
        std::fs::copy(m, root.join(format!("bin/{app}.wasm"))).unwrap();
        std::fs::copy(userland.join(app).join("app.toml"), root.join(format!("etc/apps/{app}.toml"))).unwrap();
    }
    Some(root)
}

#[derive(Default)]
struct Sink {
    st: Mutex<Vec<u8>>,
    cond: Condvar,
}

impl TtySink for Sink {
    fn output(&self, b: &[u8]) {
        self.st.lock().unwrap().extend_from_slice(b);
        self.cond.notify_all();
    }
    fn hangup(&self) {}
}

impl Sink {
    /// Waits until the output after `from` has a line break followed by
    /// `pat`, and returns what follows that first line break. (The line
    /// editor redraws the prompt on every key, so only output after Enter's
    /// line break counts.)
    fn wait_for(&self, from: usize, pat: &str) -> String {
        let deadline = Instant::now() + WAIT;
        let mut st = self.st.lock().unwrap();
        loop {
            let text = String::from_utf8_lossy(&st[from.min(st.len())..]).replace('\r', "");
            if let Some((_, rest)) = text.split_once('\n').filter(|(_, rest)| rest.contains(pat)) {
                return rest.to_string();
            }
            let now = Instant::now();
            assert!(now < deadline, "timed out waiting for {pat:?}; output: {text:?}");
            st = self.cond.wait_timeout(st, deadline - now).unwrap().0;
        }
    }
    fn len(&self) -> usize {
        self.st.lock().unwrap().len()
    }
}

struct NoWindows;

impl WindowHost for NoWindows {
    fn create_window(&self, _: Pid, _: &str, _: u32, _: u32, _: u32) -> Result<WindowId, Errno> {
        Err(Errno::Perm)
    }
    fn destroy_window(&self, _: Pid, _: WindowId) -> Result<(), Errno> {
        Err(Errno::Badf)
    }
    fn set_title(&self, _: Pid, _: WindowId, _: &str) -> Result<(), Errno> {
        Err(Errno::Badf)
    }
    fn window_size(&self, _: Pid, _: WindowId) -> Result<(u32, u32), Errno> {
        Err(Errno::Badf)
    }
    fn present(&self, _: Pid, _: WindowId, _: &[u8], _: u32, _: u32, _: u32) -> Result<(), Errno> {
        Err(Errno::Badf)
    }
    fn poll_event(&self, _: Pid, _: Option<Duration>) -> Option<GuestEvent> {
        None
    }
    fn wake(&self, _: Pid) {}
    fn display_info(&self) -> DisplayInfo {
        DisplayInfo { width: 1080, height: 2400, dpi: 440, mode: Mode::Phone }
    }
    fn process_exited(&self, _: Pid) {}
}

/// Types `line` + Enter into the shell and returns everything up to the next prompt.
fn run(port: &Arc<dyn TtyPort>, sink: &Sink, line: &str) -> String {
    let from = sink.len();
    port.input(format!("{line}\r").as_bytes());
    sink.wait_for(from, "$ ")
}

#[test]
fn shell_pipelines_files_and_errors() {
    let Some(root) = rootfs("shell") else { return };
    let cache = target_dir().join("userland-tests/cache");
    let k = Kernel::new(KernelConfig { rootfs: root, cache_dir: cache, windows: Arc::new(NoWindows) }).unwrap();
    let sink = Arc::new(Sink::default());
    let (pid, port) = k.spawn_on_tty(&[], sink.clone(), 80, 24).unwrap();
    sink.wait_for(0, "$ ");

    let out = run(&port, &sink, "ls /bin | wc -l");
    let n: usize = out.lines().next().unwrap_or("").trim().parse().unwrap_or_else(|_| panic!("{out:?}"));
    assert!(n > 80, "{n} entries in /bin");
    assert!(run(&port, &sink, "echo hi > f.txt; cat f.txt").contains("hi\n"));
    assert!(run(&port, &sink, "pwd").contains("/home/user\n"));
    assert!(run(&port, &sink, "seq 1 5 | sort -r | head -n 2").contains("5\n4\n"));
    assert!(run(&port, &sink, "cat /nonexistent").contains("No such file"));
    // A builtin writing more than a pipe holds (64 KiB) into a pipeline.
    assert!(run(&port, &sink, "type $(yes cd | head -n 5000) | wc -l").contains("5000\n"));

    port.input(b"exit 4\r");
    assert_eq!(k.wait_exit(pid, WAIT), Some(4));
}
