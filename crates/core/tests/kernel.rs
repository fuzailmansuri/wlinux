//! Runtime tests: processes, pipes, signals, terminals, sandbox, packages,
//! lnx_gfx. Guests: crates/core/tests/guests (one binary `t`), built here
//! with a nested cargo into target/core-test-guests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wlx_api::{
    DisplayInfo, Errno, GuestEvent, Mode, Pid, ProcessControl, TtyPort, TtySink, WindowHost, WindowId, ev,
};
use wlx_core::{FsGrant, FsMode, Grants, Kernel, KernelConfig, Kind, Manifest, ProcState};

const WAIT: Duration = Duration::from_secs(30);

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
}

fn base() -> PathBuf {
    target_dir().join("core-tests")
}

/// The test guest. Built once per test run (never through scripts/build:
/// the outer build already holds its lock).
fn guest() -> &'static [u8] {
    static WASM: OnceLock<Vec<u8>> = OnceLock::new();
    WASM.get_or_init(|| {
        let target = target_dir().join("core-test-guests");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests"))
            .args(["build", "--release", "--offline", "--target", "wasm32-wasip1"])
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .expect("running cargo for the test guests");
        assert!(status.success(), "building crates/core/tests/guests failed");
        std::fs::read(target.join("wasm32-wasip1/release/t.wasm")).expect("t.wasm")
    })
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn grants(system: bool, proc: bool, gfx: bool, fs: &[(&str, FsMode)]) -> Grants {
    Grants {
        gfx,
        proc,
        system,
        fs: fs.iter().map(|&(p, mode)| FsGrant { path: p.into(), mode }).collect(),
        ..Grants::default()
    }
}

fn manifest(name: &str, kind: Kind, g: Grants) -> Manifest {
    Manifest {
        name: name.into(),
        title: String::new(),
        version: "1".into(),
        kind,
        commands: vec![name.into()],
        icon: None,
        launcher: true,
        grants: g,
    }
}

use FsMode::{Ro, Rw};

fn install_apps(k: &Kernel) {
    let w = guest();
    let apps = [
        manifest("t", Kind::Cli, grants(true, true, false, &[("/home/user", Rw), ("/tmp", Rw)])),
        manifest("user", Kind::Cli, grants(false, true, false, &[("/home/user", Rw)])),
        manifest("ro", Kind::Cli, grants(false, true, false, &[("/home/user", Ro), ("/bin", Ro)])),
        manifest("noproc", Kind::Cli, grants(false, false, false, &[("/home/user", Rw)])),
        manifest("gfx", Kind::Gui, grants(false, false, true, &[("/home/user", Rw)])),
    ];
    for m in apps {
        k.install(w, m).unwrap();
    }
}

fn new_kernel(root: &Path, cache: &Path, win: Arc<FakeWindows>) -> Kernel {
    Kernel::new(KernelConfig { rootfs: root.into(), cache_dir: cache.into(), windows: win }).unwrap()
}

/// Compiles the guest into the shared cache once, so parallel tests load it.
fn warm() {
    static WARM: OnceLock<()> = OnceLock::new();
    WARM.get_or_init(|| {
        let root = base().join("warm");
        let _ = std::fs::remove_dir_all(&root);
        let k = new_kernel(&root, &base().join("cache"), Arc::default());
        install_apps(&k);
        let sink = Arc::new(Sink::default());
        let (pid, _) = k.spawn_on_tty(&s(&["t", "exit", "0"]), sink, 80, 24).unwrap();
        assert_eq!(k.wait_exit(pid, WAIT), Some(0));
    });
}

struct Env {
    k: Kernel,
    win: Arc<FakeWindows>,
    root: PathBuf,
}

fn setup(name: &str) -> Env {
    warm();
    let root = base().join(name);
    let _ = std::fs::remove_dir_all(&root);
    let win = Arc::new(FakeWindows::default());
    let k = new_kernel(&root, &base().join("cache"), win.clone());
    install_apps(&k);
    Env { k, win, root: root.canonicalize().unwrap() }
}

impl Env {
    fn start(&self, argv: &[&str]) -> (Pid, Arc<dyn TtyPort>, Arc<Sink>) {
        let sink = Arc::new(Sink::default());
        let (pid, port) = self.k.spawn_on_tty(&s(argv), sink.clone(), 80, 24).unwrap();
        (pid, port, sink)
    }

    fn exit(&self, pid: Pid) -> i32 {
        self.k.wait_exit(pid, WAIT).unwrap_or_else(|| panic!("pid {pid} did not exit"))
    }

    /// Runs `argv` on a terminal to the end: (status, output without \r).
    fn run(&self, argv: &[&str]) -> (i32, String) {
        let (pid, _port, sink) = self.start(argv);
        let st = self.exit(pid);
        (st, sink.text())
    }

    fn output(&self, argv: &[&str]) -> String {
        let (st, out) = self.run(argv);
        assert_eq!(st, 0, "{argv:?} failed: {out}");
        out
    }
}

// ------------------------------------------------------------ fakes

#[derive(Default)]
struct Sink {
    st: Mutex<(Vec<u8>, bool)>,
    cond: Condvar,
}

impl TtySink for Sink {
    fn output(&self, b: &[u8]) {
        self.st.lock().unwrap().0.extend_from_slice(b);
        self.cond.notify_all();
    }
    fn hangup(&self) {
        self.st.lock().unwrap().1 = true;
        self.cond.notify_all();
    }
}

impl Sink {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.st.lock().unwrap().0).replace('\r', "")
    }

    fn wait_until(&self, what: &str, f: impl Fn(&(Vec<u8>, bool)) -> bool) {
        let deadline = Instant::now() + WAIT;
        let mut st = self.st.lock().unwrap();
        while !f(&st) {
            let now = Instant::now();
            assert!(now < deadline, "timed out waiting for {what}; output: {:?}", String::from_utf8_lossy(&st.0));
            st = self.cond.wait_timeout(st, deadline - now).unwrap().0;
        }
    }

    fn wait_for(&self, pat: &str) {
        self.wait_until(pat, |st| String::from_utf8_lossy(&st.0).replace('\r', "").contains(pat));
    }

    fn wait_hangup(&self) {
        self.wait_until("hangup", |st| st.1);
    }
}

#[derive(Default)]
struct WinState {
    next: u32,
    windows: Vec<(WindowId, Pid, String, u32, u32)>,
    events: Vec<(Pid, GuestEvent)>,
    /// (window, w, h, stride, first pixel, byte length)
    presents: Vec<(WindowId, u32, u32, u32, Vec<u8>, usize)>,
    woken: Vec<Pid>,
    exited: Vec<Pid>,
}

#[derive(Default)]
struct FakeWindows {
    st: Mutex<WinState>,
    cond: Condvar,
}

impl FakeWindows {
    fn find(s: &WinState, owner: Pid, id: WindowId) -> Result<usize, Errno> {
        s.windows.iter().position(|w| w.0 == id && w.1 == owner).ok_or(Errno::Badf)
    }
}

impl WindowHost for FakeWindows {
    fn create_window(&self, owner: Pid, title: &str, w: u32, h: u32, _flags: u32) -> Result<WindowId, Errno> {
        let mut s = self.st.lock().unwrap();
        s.next += 1;
        let id = s.next;
        s.windows.push((id, owner, title.into(), w, h));
        let e = GuestEvent { kind: ev::RESIZE, window: id, x: w as i32, y: h as i32, ..Default::default() };
        s.events.push((owner, e));
        self.cond.notify_all();
        Ok(id)
    }
    fn destroy_window(&self, owner: Pid, id: WindowId) -> Result<(), Errno> {
        let mut s = self.st.lock().unwrap();
        let i = Self::find(&s, owner, id)?;
        s.windows.remove(i);
        Ok(())
    }
    fn set_title(&self, owner: Pid, id: WindowId, title: &str) -> Result<(), Errno> {
        let mut s = self.st.lock().unwrap();
        let i = Self::find(&s, owner, id)?;
        s.windows[i].2 = title.into();
        Ok(())
    }
    fn window_size(&self, owner: Pid, id: WindowId) -> Result<(u32, u32), Errno> {
        let s = self.st.lock().unwrap();
        let w = &s.windows[Self::find(&s, owner, id)?];
        Ok((w.3, w.4))
    }
    fn present(&self, owner: Pid, id: WindowId, px: &[u8], w: u32, h: u32, stride: u32) -> Result<(), Errno> {
        let mut s = self.st.lock().unwrap();
        Self::find(&s, owner, id)?;
        s.presents.push((id, w, h, stride, px[..4].to_vec(), px.len()));
        Ok(())
    }
    fn poll_event(&self, owner: Pid, timeout: Option<Duration>) -> Option<GuestEvent> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut s = self.st.lock().unwrap();
        loop {
            if let Some(i) = s.events.iter().position(|e| e.0 == owner) {
                return Some(s.events.remove(i).1);
            }
            if s.woken.contains(&owner) {
                return None;
            }
            s = match deadline {
                None => self.cond.wait(s).unwrap(),
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return None;
                    }
                    self.cond.wait_timeout(s, d - now).unwrap().0
                }
            };
        }
    }
    fn wake(&self, owner: Pid) {
        self.st.lock().unwrap().woken.push(owner);
        self.cond.notify_all();
    }
    fn display_info(&self) -> DisplayInfo {
        DisplayInfo { width: 1080, height: 2400, dpi: 440, mode: Mode::Phone }
    }
    fn process_exited(&self, owner: Pid) {
        let mut s = self.st.lock().unwrap();
        s.exited.push(owner);
        s.windows.retain(|w| w.1 != owner);
    }
}

#[test]
fn warm_cache_compiles_installed_apps_once() {
    let root = base().join("warm-cache");
    let cache = base().join("warm-cache-modules");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&cache);
    let k = new_kernel(&root, &cache, Arc::default());
    install_apps(&k); // five apps, one module
    k.warm_cache();
    assert_eq!(k.modules_compiled(), 1);
    let again = new_kernel(&root, &cache, Arc::default());
    again.warm_cache();
    assert_eq!(again.modules_compiled(), 0, "the second start loads from the cache");
}

// ------------------------------------------------------------ processes

#[test]
fn kernel_is_send_sync() {
    fn check<T: Send + Sync + Clone>() {}
    check::<Kernel>();
}

#[test]
fn spawn_and_exit_codes() {
    let e = setup("spawn");
    assert_eq!(e.run(&["t", "exit", "3"]).0, 3);
    assert_eq!(e.run(&["t", "exit", "255"]).0, 255);
    let pid = e.k.launch("t", &s(&["exit", "5"])).unwrap();
    assert_eq!(e.exit(pid), 5);
    assert!(e.output(&["t", "spawnx", "/bin/t", "--", "t", "exit", "7"]).contains("spawn=0 wait=0 status=7"));
    assert!(e.output(&["t", "spawnx", "/nonexistent", "--", "x"]).contains("spawn=44"));
    assert!(e.output(&["t", "spawnx", "/bin/t", "cwd=/tmp", "--", "t", "env"]).contains("PWD=/tmp A=1"));
    assert_eq!(e.k.launch("nope", &[]), Err(Errno::Noent));
    let sink: Arc<dyn TtySink> = Arc::new(Sink::default());
    assert_eq!(e.k.spawn_on_tty(&s(&["nope"]), sink.clone(), 80, 24).err(), Some(Errno::Noent));
    assert_eq!(e.k.spawn_on_tty(&s(&["/../../../etc/passwd"]), sink, 80, 24).err(), Some(Errno::Noent));
    assert!(e.k.processes().is_empty(), "{:?}", e.k.processes());
}

#[test]
fn pipes_and_handles() {
    let e = setup("pipes");
    let out = e.output(&["t", "pipeline"]);
    assert!(out.contains("count=12\n") && out.contains("pipeline 0 0"), "{out}");
    let out = e.output(&["t", "handles"]);
    assert!(
        out.contains("read=abc wr_on_r=8 rd_on_w=8 wrongdir=28 unknown=8 close=0 close2=8"),
        "{out}"
    );
    assert!(e.output(&["t", "epipe"]).contains("epipe=64"));
}

#[test]
fn wait_nohang_and_zombies() {
    let e = setup("wait");
    let out = e.output(&["t", "wnohang"]);
    assert!(out.contains("nohang=6 kill=0 pid_ok=true status=143 echild=12"), "{out}");
    // Fresh kernels, so the pids are 1 (parent) and 2 (child).
    let out = setup("zombie").output(&["t", "zombie"]);
    assert!(out.contains("2 1 Z t\n") && out.contains("status=4"), "{out}");
    let out = setup("ps").output(&["t", "ps"]);
    assert!(out.contains("1 0 R t\n2 1 R t\n") && out.contains("small=28 need_ok=true me=1"), "{out}");

    // A child outlives its parent: no longer waitable, reaped at exit.
    let parent = e.k.launch("t", &s(&["orphan"])).unwrap();
    assert_eq!(e.exit(parent), 0);
    let child = e.k.processes().into_iter().find(|p| p.ppid == parent).expect("orphan listed");
    assert_eq!((child.name.as_str(), child.state), ("t", ProcState::Running));
    e.k.kill(child.pid, 9);
    let deadline = Instant::now() + WAIT;
    while e.k.processes().iter().any(|p| p.pid == child.pid) {
        assert!(Instant::now() < deadline, "orphan not reaped");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn kill_blocked_and_spinning() {
    let e = setup("kill");
    for argv in [
        &["t", "kill_child", "/bin/t", "spin"][..],
        &["t", "kill_child", "/bin/t", "sleep", "100000"],
        &["t", "kill_child", "pipe", "/bin/t", "cat"],
    ] {
        let out = e.output(argv);
        assert!(out.contains("kill=0 status=137"), "{argv:?}: {out}");
    }

    // Blocked in lnx_proc.handle_read.
    let (pid, _port, sink) = e.start(&["t", "readpipe"]);
    sink.wait_for("reading");
    e.k.kill(pid, 9);
    assert_eq!(e.exit(pid), 137);
    assert!(!sink.text().contains("returned"));

    // Spinning, killed through ProcessControl.
    let (pid, _port, _sink) = e.start(&["t", "spin"]);
    std::thread::sleep(Duration::from_millis(200));
    ProcessControl::kill(&e.k, pid, 15);
    assert_eq!(e.exit(pid), 143);

    // Only descendants.
    let (other, _p, _s) = e.start(&["t", "sleep", "100000"]);
    assert!(e.output(&["t", "kill_other", &other.to_string()]).contains("kill=63"));
    assert!(e.output(&["t", "kill_other", "999"]).contains("kill=8"));
    e.k.kill(other, 9);
    assert_eq!(e.exit(other), 137);
}

#[test]
fn hostile_pointers() {
    let e = setup("badptr");
    let out = e.output(&["t", "badptr"]);
    assert!(
        out.contains("pipe=21 wait=21 list=21 read=8 spawn=21 argc=28 close=8 sig=28 size=21 mode=28"),
        "{out}"
    );
}

// ------------------------------------------------------------ terminals

#[test]
fn tty_cooked_mode() {
    let e = setup("cooked");
    let (pid, port, sink) = e.start(&["t", "readline"]);
    port.input(b"ab\x7fc\r");
    sink.wait_for("got:ac");
    assert!(sink.text().contains("ab\x08 \x08c\n"), "{:?}", sink.text());
    port.input(b"x\x15yz\r");
    sink.wait_for("got:yz");
    // ^C with the leader in the foreground: discards the line, no signal.
    port.input(b"abc\x03");
    sink.wait_for("^C\n");
    port.input(b"d\r");
    sink.wait_for("got:d\n");
    port.input(b"\x04");
    sink.wait_for("eof");
    assert_eq!(e.exit(pid), 0);
    sink.wait_hangup();
}

#[test]
fn tty_raw_mode_and_isatty() {
    let e = setup("raw");
    assert!(e.output(&["t", "tty"]).contains("isatty=true true size=0:80x24"));
    let (pid, port, sink) = e.start(&["t", "rawecho"]);
    sink.wait_for("raw on");
    port.input(b"a\x03b");
    port.input(b"q");
    assert_eq!(e.exit(pid), 0);
    assert!(sink.text().ends_with("raw on\nraw:610362\n"), "{:?}", sink.text());
}

#[test]
fn tty_foreground_and_signals() {
    let e = setup("fg");
    // ^C goes to the foreground child only.
    let (pid, port, sink) = e.start(&["t", "fg", "/bin/t", "sleep", "100000"]);
    sink.wait_for("fg set 0");
    port.input(b"\x03");
    sink.wait_for("child=130");
    sink.wait_for("back");
    port.input(b"ok\r");
    sink.wait_for("got:ok");
    assert_eq!(e.exit(pid), 0);

    // A foreground child that leaves raw mode on: cooked mode is restored.
    let (pid, port, sink) = e.start(&["t", "fg", "/bin/t", "setraw"]);
    sink.wait_for("back");
    port.input(b"zz\r");
    sink.wait_for("got:zz");
    assert!(sink.text().contains("back\nzz\ngot:zz\n"), "{:?}", sink.text());
    assert_eq!(e.exit(pid), 0);

    assert!(e.output(&["t", "fg_bad", "999"]).contains("fg=8"));
    let (other, _p, _s) = e.start(&["t", "sleep", "100000"]);
    assert!(e.output(&["t", "fg_bad", &other.to_string()]).contains("fg=63"));
    e.k.kill(other, 9);

    // No terminal: ENOTTY (the guest exits with the errno).
    let pid = e.k.launch("t", &s(&["notty"])).unwrap();
    assert_eq!(e.exit(pid), 59);

    // Closing the window hangs up the session.
    let (pid, port, sink) = e.start(&["t", "readline"]);
    port.close();
    assert_eq!(e.exit(pid), 129);
    sink.wait_hangup();

    // Killed while blocked reading the terminal.
    let (pid, _port, _sink) = e.start(&["t", "readline"]);
    e.k.kill(pid, 15);
    assert_eq!(e.exit(pid), 143);
}

// ------------------------------------------------------------ sandbox

#[test]
fn sandbox_escapes() {
    let e = setup("sandbox");
    let home = e.root.join("home/user");
    std::fs::write(home.join("f"), "data").unwrap();
    symlink("/etc/apps/t.toml", home.join("esc1")).unwrap();
    symlink("../../etc/apps/t.toml", home.join("esc2")).unwrap();
    symlink("/etc/passwd", home.join("esc3")).unwrap();
    symlink("/bin/t.wasm", home.join("tlink")).unwrap();

    let out = e.output(&[
        "user",
        "fs",
        "r:/etc/apps/t.toml",
        "r:/home/user/../../etc/apps/t.toml",
        "r:/home/user/esc1",
        "r:/home/user/esc2",
        "r:/home/user/esc3",
        "l:/",
        "r:/home/user/f",
        "w:/home/user/new",
    ]);
    assert!(
        out.contains(
            "r:/etc/apps/t.toml=err r:/home/user/../../etc/apps/t.toml=err r:/home/user/esc1=err \
             r:/home/user/esc2=err r:/home/user/esc3=err l:/=err r:/home/user/f=ok w:/home/user/new=ok"
        ),
        "{out}"
    );

    // System app: "/" read-only, but the longer /home/user preopen is writable.
    let out = e.output(&[
        "t",
        "fs",
        "w:/bin/x",
        "w:/etc/x",
        "r:/etc/apps/t.toml",
        "w:/home/user/lp",
        "w:/x",
        "w:/tmp/y",
    ]);
    assert!(
        out.contains("w:/bin/x=err w:/etc/x=err r:/etc/apps/t.toml=ok w:/home/user/lp=ok w:/x=err w:/tmp/y=ok"),
        "{out}"
    );
    assert!(!e.root.join("bin/x").exists() && !e.root.join("etc/x").exists() && !e.root.join("x").exists());
    assert!(home.join("lp").exists());

    // A child never exceeds its parent: t (rw) under ro gets read-only.
    let out = e.output(&["ro", "spawnx", "/bin/t", "--", "t", "fs", "w:/home/user/x", "r:/home/user/f"]);
    assert!(out.contains("w:/home/user/x=err r:/home/user/f=ok") && out.contains("spawn=0"), "{out}");
    assert!(e.output(&["ro", "spawnx", "/bin/t", "out=/home/user/o2", "--", "t", "echo", "x"]).contains("spawn=76"));

    // Programs the caller cannot see.
    for path in ["/bin/t", "/home/user/../bin/t", "/home/user/tlink"] {
        let out = e.output(&["user", "spawnx", path, "--", "t", "echo", "hi"]);
        assert!(out.contains("spawn=76"), "{path}: {out}");
    }
    assert!(e.output(&["noproc", "spawnx", "/bin/t", "--", "t", "echo", "hi"]).contains("spawn=63"));
    // The child's cwd must be inside the child's own sandbox.
    assert!(e.output(&["t", "spawnx", "/bin/user", "cwd=/tmp", "--", "user", "env"]).contains("spawn=76"));

    // LNX_STDIO_FILE is opened in the child's sandbox, never rw under /etc.
    let out = e.output(&["t", "spawnx", "/bin/t", "out=/home/user/out.txt", "--", "t", "echo", "filed"]);
    assert!(out.contains("spawn=0 wait=0 status=0"), "{out}");
    assert_eq!(std::fs::read_to_string(home.join("out.txt")).unwrap(), "filed\n");
    assert!(e.output(&["t", "spawnx", "/bin/t", "out=/etc/evil", "--", "t", "echo", "x"]).contains("spawn=76"));
    assert!(!e.root.join("etc/evil").exists());
}

#[test]
fn guest_memory_is_limited() {
    let e = setup("memory");
    assert!(e.output(&["t", "grow", "16"]).contains("grow=ok"));
    // 64 KiB pages: 1 GiB more.
    assert!(e.output(&["t", "grow", "16384"]).contains("grow=err"));
}

#[test]
fn granted_dir_symlink_stays_in_grants() {
    let e = setup("grantlink");
    e.k.install(guest(), manifest("docs", Kind::Cli, grants(false, false, false, &[("/home/user/docs", Rw)]))).unwrap();
    std::fs::write(e.root.join("tmp/secret"), "s").unwrap();
    // Another app with /home/user rw can point the granted directory elsewhere.
    symlink("../../tmp", e.root.join("home/user/docs")).unwrap();
    let out = e.output(&["docs", "fs", "r:/home/user/docs/secret", "w:/home/user/docs/new"]);
    assert!(out.contains("r:/home/user/docs/secret=err w:/home/user/docs/new=err"), "{out}");
    assert!(!e.root.join("tmp/new").exists());
}

// ------------------------------------------------------------ packages

fn leb(mut n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            v.push(b);
            return v;
        }
        v.push(b | 0x80);
    }
}

fn with_manifest(wasm: &[u8], toml: &str) -> Vec<u8> {
    let name = b"wlinux.manifest";
    let mut payload = leb(name.len());
    payload.extend_from_slice(name);
    payload.extend_from_slice(toml.as_bytes());
    let mut out = wasm.to_vec();
    out.push(0);
    out.extend(leb(payload.len()));
    out.extend(payload);
    out
}

#[test]
fn manifests_install_uninstall() {
    let e = setup("install");
    let m = e.k.inspect_package(guest()).unwrap();
    assert!(m.name.starts_with("app-") && m.commands == vec![m.name.clone()], "{m:?}");
    assert_eq!(m.grants, Grants::unknown_module());
    assert!(m.grants.gfx && !m.grants.proc && !m.grants.system && !m.grants.net, "rule 3: {:?}", m.grants);
    assert_eq!(m.grants.fs, vec![FsGrant { path: "/home/user".into(), mode: Rw }]);

    let toml = "name = \"embedded\"\ntitle = \"Embedded\"\ncommands = [\"emb\"]\n\
                [grants]\nproc = true\nfs = [{ path = \"/etc\", mode = \"rw\" }, { path = \"/home/user\", mode = \"rw\" }]\n";
    let wasm = with_manifest(guest(), toml);
    let m = e.k.inspect_package(&wasm).unwrap();
    assert_eq!((m.name.as_str(), m.title.as_str()), ("embedded", "Embedded"));
    assert_eq!(m.grants.fs[0], FsGrant { path: "/etc".into(), mode: Ro }, "rw on /etc is downgraded");

    let err = e.k.inspect_package(b"\0asm\x0d\0\x01\0").unwrap_err();
    assert!(err.contains("component"), "{err}");
    let err = e.k.inspect_package(b"\0asm\x01\0\0\0").unwrap_err();
    assert!(err.contains("_start"), "{err}");
    assert!(e.k.inspect_package(b"not wasm").is_err());
    assert!(e.k.install(b"not wasm", manifest("junk", Kind::Cli, Grants::default())).is_err());

    e.k.install(&wasm, m.clone()).unwrap();
    assert!(e.k.apps().iter().any(|a| a.name == "embedded" && a.grants.fs[0].mode == Ro));
    let link = e.root.join("bin/emb");
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("embedded.wasm"));
    assert!(e.output(&["emb", "echo", "hi"]).contains("hi"));

    let err = e.k.install(guest(), manifest("other", Kind::Cli, Grants::default()).with_commands(&["t"])).unwrap_err();
    assert!(err.contains("already belongs"), "{err}");
    assert!(e.k.install(guest(), manifest("Bad_Name", Kind::Cli, Grants::default())).is_err());

    // Reinstall with other commands: stale links go.
    e.k.install(&wasm, m.clone().with_commands(&["emb2"])).unwrap();
    assert!(link.symlink_metadata().is_err() && e.root.join("bin/emb2").symlink_metadata().is_ok());

    e.k.uninstall("embedded").unwrap();
    assert!(e.root.join("bin/emb2").symlink_metadata().is_err());
    assert!(!e.root.join("bin/embedded.wasm").exists() && !e.root.join("etc/apps/embedded.toml").exists());
    assert!(!e.k.apps().iter().any(|a| a.name == "embedded"));
    assert!(e.k.uninstall("embedded").is_err());

    // Kernel::new recreates command links, empties /tmp.
    std::fs::remove_file(e.root.join("bin/t")).unwrap();
    std::fs::write(e.root.join("tmp/junk"), "x").unwrap();
    let k2 = new_kernel(&e.root, &base().join("cache"), Arc::default());
    assert_eq!(std::fs::read_link(e.root.join("bin/t")).unwrap(), Path::new("t.wasm"));
    assert!(!e.root.join("tmp/junk").exists() && e.root.join("home/user").is_dir());
    assert_eq!(k2.apps().len(), 5);

    // The compiled-code cache may not live where guests can write.
    let bad = KernelConfig { rootfs: e.root.clone(), cache_dir: e.root.join("home/user/c"), windows: Arc::new(FakeWindows::default()) };
    assert!(Kernel::new(bad).is_err());
}

trait WithCommands {
    fn with_commands(self, c: &[&str]) -> Self;
}

impl WithCommands for Manifest {
    fn with_commands(mut self, c: &[&str]) -> Self {
        self.commands = s(c);
        self
    }
}

#[test]
fn module_cache_hit() {
    let _ = guest();
    let cache = base().join("cache-test");
    let _ = std::fs::remove_dir_all(&cache);
    let run = |name: &str| {
        let root = base().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let k = new_kernel(&root, &cache, Arc::default());
        install_apps(&k);
        for _ in 0..2 {
            let (pid, _) = k.spawn_on_tty(&s(&["t", "exit", "0"]), Arc::new(Sink::default()), 80, 24).unwrap();
            assert_eq!(k.wait_exit(pid, WAIT), Some(0));
        }
        k.modules_compiled()
    };
    assert_eq!(run("cache-a"), 1, "first kernel compiles once");
    assert_eq!(run("cache-b"), 0, "second kernel loads from the cache");
    let files: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
}

// ------------------------------------------------------------ gfx

#[test]
fn gfx_calls() {
    let e = setup("gfx");
    let (pid, _port, sink) = e.start(&["gfx", "gfx"]);
    assert_eq!(e.exit(pid), 0);
    let out = sink.text();
    assert!(
        out.contains(
            "create=0 ev=1 type=8 xy=64x32 present=0 stride=28 fault=21 size=0:64x32 \
             display=0:1080x2400:440:0 title=0 destroy=0 destroy2=8"
        ),
        "{out}"
    );
    {
        let w = e.win.st.lock().unwrap();
        assert_eq!(w.presents, vec![(1, 64, 32, 256, vec![1, 2, 3, 255], 64 * 32 * 4)]);
        assert!(w.exited.contains(&pid));
    }
    assert!(e.output(&["user", "gfx"]).contains("create=63 ev=0 "));

    // Killed while waiting in poll_event.
    let (pid, _port, sink) = e.start(&["gfx", "gfx", "wait"]);
    sink.wait_for("waiting");
    e.k.kill(pid, 9);
    assert_eq!(e.exit(pid), 137);
    assert!(e.win.st.lock().unwrap().woken.contains(&pid));
}

// ------------------------------------------------------------ net

/// `net` (no proc) and `netsh` (net and proc), besides the usual apps.
fn install_net(k: &Kernel) {
    let home = [("/home/user", Rw), ("/bin", Ro)];
    k.install(guest(), manifest("net", Kind::Cli, Grants { net: true, ..grants(false, false, false, &home) })).unwrap();
    k.install(guest(), manifest("netsh", Kind::Cli, Grants { net: true, ..grants(false, true, false, &home) })).unwrap();
}

/// A listener whose accept queue is full: further connects hang.
fn full_listener() -> (TcpListener, Vec<TcpStream>, String) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    rustix::net::listen(&l, 0).unwrap();
    let addr = l.local_addr().unwrap();
    let mut held = Vec::new();
    while let Ok(c) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        held.push(c);
        assert!(held.len() < 50, "the accept queue never fills");
    }
    let port = addr.port().to_string();
    (l, held, port)
}

#[test]
fn net_stdio_and_socket_together() {
    let e = setup("net");
    install_net(&e.k);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port().to_string();
    let (pid, tty, sink) = e.start(&["netsh", "net", "localhost", &port, "10000"]);
    let (mut peer, _) = l.accept().unwrap();
    sink.wait_for("connect=0");
    // 6 = EAGAIN; the socket is writable (2) at once.
    sink.wait_for("again=6 idle=true timeout=0 writable=0:1:2");
    // Both directions, from one blocking poll.
    tty.input(b"typed\r");
    let mut b = [0u8; 5];
    peer.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"typed");
    peer.write_all(b"hello").unwrap();
    sink.wait_for("sock:hello");
    drop(peer);
    sink.wait_for("end=0");
    sink.wait_for("read=8 stdio=28 close=0 send=8 poll=8");
    assert_eq!(e.exit(pid), 0);
}

#[test]
fn net_needs_the_grant() {
    let e = setup("net-grant");
    install_net(&e.k);
    let denied = "denied=63,63,63,63";
    assert!(e.output(&["t", "netdenied"]).contains(denied));
    // A parent without the grant cannot get it through a child that has it,
    // and a child without it does not inherit it.
    assert!(e.output(&["t", "spawnx", "/bin/net", "--", "net", "netdenied"]).contains(denied));
    assert!(e.output(&["netsh", "spawnx", "/bin/ro", "--", "ro", "netdenied"]).contains(denied));
    let out = e.output(&["netsh", "spawnx", "/bin/net", "--", "net", "netdenied"]);
    assert!(out.contains("denied=14,8,8,0"), "granted, so refused by the (closed) port only: {out}");
}

#[test]
fn net_errors_and_hostile_arguments() {
    let e = setup("net-errors");
    install_net(&e.k);
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
    assert!(e.output(&["net", "net", "127.0.0.1", &closed, "5000"]).contains("connect=14"));
    assert!(e.output(&["net", "net", "no-such-host.invalid", "22", "20000"]).contains("connect=44"));
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let out = e.output(&["net", "netbad", &l.local_addr().unwrap().port().to_string()]);
    assert!(
        out.contains("ok=0 host=21 ret=21 port0=28 port_big=28 forever=28 empty=28 recv=21 send=21\n")
            && out.contains("many=28 none=28 ptr=21 id=8 fd=8 kind=28 events=28"),
        "{out}"
    );
}

#[test]
fn net_timeout_and_kill() {
    let e = setup("net-kill");
    install_net(&e.k);
    let (_l, _held, port) = full_listener();
    assert!(e.output(&["net", "net", "127.0.0.1", &port, "400"]).contains("connect=73"));
    // Killed while connecting.
    let (pid, _tty, _sink) = e.start(&["net", "net", "127.0.0.1", &port, "60000"]);
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    e.k.kill(pid, 9);
    assert_eq!(e.exit(pid), 137);
    assert!(t.elapsed() < Duration::from_secs(5));
    // Killed while waiting in poll: the peer sees the connection close.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port().to_string();
    let (pid, _tty, sink) = e.start(&["net", "net", "127.0.0.1", &port, "5000"]);
    let (mut peer, _) = l.accept().unwrap();
    sink.wait_for("writable=0");
    e.k.kill(pid, 9);
    assert_eq!(e.exit(pid), 137);
    assert_eq!(peer.read(&mut [0u8; 8]).unwrap(), 0);
}
