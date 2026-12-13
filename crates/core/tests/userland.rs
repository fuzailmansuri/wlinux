//! The real userland (sh, coreutils, ssh) through the real kernel, as on the
//! phone. Needs the modules: `(cd userland && ../scripts/build cargo build --release)`;
//! skipped (with a note) when they are missing.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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
    for app in ["sh", "coreutils", "ssh"] {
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

// ------------------------------------------------------------ ssh

/// Stops the server however the test ends.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `cmd`'s stdout; `None` if it cannot run or fails.
fn host(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn host_keygen(file: &Path) {
    host("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", file.to_str().unwrap()]).expect("ssh-keygen");
}

struct Shell {
    _k: Kernel,
    root: PathBuf,
    port: Arc<dyn TtyPort>,
    sink: Arc<Sink>,
}

impl Shell {
    fn new(name: &str) -> Option<Shell> {
        let root = rootfs(name)?;
        let cache = target_dir().join("userland-tests/cache");
        let k = Kernel::new(KernelConfig { rootfs: root.clone(), cache_dir: cache, windows: Arc::new(NoWindows) }).unwrap();
        let sink = Arc::new(Sink::default());
        // Wide, so that the long commands here do not wrap.
        let (_, port) = k.spawn_on_tty(&[], sink.clone(), 200, 24).unwrap();
        sink.wait_for(0, "$ ");
        Some(Shell { _k: k, root, port, sink })
    }

    fn run(&self, line: &str) -> String {
        run(&self.port, &self.sink, line)
    }

    /// Runs `line`, whose output must contain `pat`.
    fn check(&self, line: &str, pat: &str) {
        let out = self.run(line);
        assert!(out.contains(pat), "{line}: no {pat:?} in {out:?}");
    }

    /// Types `text` and waits for `pat` in what follows (not only in later lines).
    fn type_and_wait(&self, text: &str, pat: &str) -> String {
        let from = self.sink.len();
        self.port.input(text.as_bytes());
        self.wait_after(from, pat)
    }

    fn wait_after(&self, from: usize, pat: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let text = String::from_utf8_lossy(&self.sink.st.lock().unwrap()[from..]).replace('\r', "");
            if text.contains(pat) {
                return text;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {pat:?}; output: {text:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn home(&self, file: &str) -> PathBuf {
        self.root.join("home/user").join(file)
    }
}

/// OpenSSH's own server as the current user, keys only. Without a command a
/// session gets a plain sh, whatever that user's login shell prints.
fn openssh(dir: &Path) -> Option<(Server, u16)> {
    if !Path::new("/usr/sbin/sshd").is_file() {
        eprintln!("skipped: no /usr/sbin/sshd");
        return None;
    }
    host_keygen(&dir.join("host"));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let d = dir.display();
    let cfg = format!(
        "HostKey {d}/host\nPort {port}\nListenAddress 127.0.0.1\nPidFile none\nUsePAM no\nStrictModes no\n\
         PasswordAuthentication no\nKbdInteractiveAuthentication no\nAuthorizedKeysFile {d}/authorized\n\
         Banner {d}/banner\nRekeyLimit 4M\n\
         ForceCommand sh -c 'if [ -n \"$SSH_ORIGINAL_COMMAND\" ]; then exec sh -c \"$SSH_ORIGINAL_COMMAND\"; else PS1=\"remote> \" exec sh; fi'\n"
    );
    std::fs::write(dir.join("banner"), "Welcome\x1b[2J\n").unwrap();
    std::fs::write(dir.join("cfg"), cfg).unwrap();
    let log = std::fs::File::create(dir.join("log")).unwrap();
    let child = Command::new("/usr/sbin/sshd").args(["-D", "-e", "-f"]).arg(dir.join("cfg")).stderr(log).spawn().unwrap();
    let server = Server(child);
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "sshd: {}", std::fs::read_to_string(dir.join("log")).unwrap());
        std::thread::sleep(Duration::from_millis(50));
    }
    Some((server, port))
}

fn server_dir(name: &str) -> PathBuf {
    let dir = target_dir().join("userland-tests").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn ssh_with_keys_to_openssh() {
    // The space in this project's path would split sshd_config's values.
    let dir = std::env::temp_dir().join(format!("wlx-ssh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sh) = Shell::new("ssh") else { return };
    let Some((_server, port)) = openssh(&dir) else { return };
    let user = host("id", &["-un"]).unwrap();
    let ssh = format!("ssh -p {port} {user}@127.0.0.1");

    // A key with a passphrase, typed twice, that OpenSSH can open.
    let q = sh.type_and_wait("ssh-keygen\r", "File for the key (/home/user/.ssh/id_ed25519): ");
    assert!(!q.contains("overwrite"), "{q}");
    sh.type_and_wait("\r", "Passphrase (empty for none): ");
    sh.type_and_wait("pass phrase\r", "again: ");
    let out = sh.type_and_wait("pass phrase\r", "authorized_keys");
    assert!(out.contains("SHA256:") && !out.contains("pass phrase"), "{out}");
    let key = sh.home(".ssh/id_ed25519");
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let public = std::fs::read_to_string(sh.home(".ssh/id_ed25519.pub")).unwrap();
    assert_eq!(host("ssh-keygen", &["-y", "-P", "pass phrase", "-f", key.to_str().unwrap()]).unwrap(), public.trim());
    assert!(host("ssh-keygen", &["-y", "-P", "wrong", "-f", key.to_str().unwrap()]).is_none());

    // Not authorized yet: refused, with no password prompt (the server takes none).
    std::fs::write(dir.join("authorized"), "").unwrap();
    let q = sh.type_and_wait(&format!("{ssh} true\r"), "(yes/no)? ");
    let print = host("ssh-keygen", &["-l", "-f", dir.join("host.pub").to_str().unwrap()]).unwrap();
    let print = print.split(' ').nth(1).unwrap();
    assert!(q.contains(&format!("[127.0.0.1]:{port}")) && q.contains(print), "{q}");
    assert!(sh.type_and_wait("no\r", "$ ").contains("not accepted"));
    assert!(!sh.home(".ssh/known_hosts").exists());
    sh.type_and_wait(&format!("{ssh} true\r"), "(yes/no)? ");
    // The banner arrives without its escape sequence.
    let out = sh.type_and_wait("yes\r", "Enter passphrase");
    assert!(out.contains("Welcome?[2J"), "{out}");
    let out = sh.type_and_wait("pass phrase\r", "$ ");
    assert!(out.contains("permission denied") && !out.contains("password:"), "{out}");

    // Authorized: output, exit status, and no question about the host again.
    std::fs::write(dir.join("authorized"), &public).unwrap();
    let out = sh.type_and_wait(&format!("{ssh} 'echo out; echo err >&2; exit 3'\r"), "Enter passphrase");
    assert!(!out.contains("authenticity"), "{out}");
    sh.type_and_wait("wrong\r", "Wrong passphrase.");
    let out = sh.type_and_wait("pass phrase\r", "$ ");
    assert!(out.contains("out\n") && out.contains("err\n"), "{out}");
    sh.check("echo status=$?", "status=3\n");

    // A key without one, so that stdin can be a pipe. -i is relative to the
    // current directory.
    sh.check("mkdir k; cd k; ssh-keygen -t ed25519 -f plain -N '' -C me", "SHA256:");
    std::fs::write(dir.join("authorized"), std::fs::read(sh.home("k/plain.pub")).unwrap()).unwrap();
    let ssh = format!("ssh -i plain -p {port} {user}@127.0.0.1");
    sh.check(&format!("echo piped | {ssh} 'cat; echo end'"), "piped\nend\n");
    sh.check(&format!("{ssh} 'echo one; echo two >&2' 2>/dev/null | wc -l"), "1\n");
    // Bigger than every buffer and window, and past the server's rekey limit.
    let t = Instant::now();
    sh.check(&format!("{ssh} 'head -c 20000000 /dev/zero' | wc -c"), "20000000\n");
    let down = t.elapsed();
    let t = Instant::now();
    sh.check(&format!("seq 1500000 | {ssh} 'wc -c'"), "10888896\n");
    eprintln!("ssh: 20 MB down in {down:?}, 11 MB up in {:?}", t.elapsed());

    // A remote terminal: size, resize, Ctrl-C, exit status.
    sh.type_and_wait(&format!("{ssh}\r"), "remote> ");
    sh.type_and_wait("stty size\r", "24 200\n");
    sh.port.resize(100, 30);
    std::thread::sleep(Duration::from_millis(1500));
    sh.type_and_wait("stty size\r", "30 100\n");
    sh.type_and_wait("sleep 1000\r", "sleep 1000\n");
    sh.type_and_wait("\x03", "remote> ");
    let out = sh.type_and_wait("exit 5\r", "$ ");
    assert!(!out.contains("ssh:"), "{out}");
    sh.check("echo status=$?", "status=5\n");
    // "~." ends it from this side; "~~" sends one.
    sh.type_and_wait(&format!("{ssh}\r"), "remote> ");
    sh.type_and_wait("~~x\r", "~x");
    assert!(sh.type_and_wait("~.", "$ ").contains("ended with ~."));
    sh.check("echo status=$?", "status=255\n");

    // The host key changed: refused, before any login.
    let known = std::fs::read_to_string(sh.home(".ssh/known_hosts")).unwrap();
    assert_eq!(known.lines().count(), 1, "{known}");
    std::fs::write(sh.home(".ssh/known_hosts"), format!("[127.0.0.1]:{port} {public}")).unwrap();
    let out = sh.run(&format!("{ssh} echo never"));
    assert!(out.contains("HAS CHANGED") && out.contains(print) && !out.contains("never\n"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ssh_with_a_password() {
    let Some(sh) = Shell::new("ssh-password") else { return };
    if host("python3", &["-W", "ignore", "-c", "import paramiko"]).is_none() {
        eprintln!("skipped: python3 with paramiko not installed");
        return;
    }
    let dir = server_dir("ssh-password-host");
    host_keygen(&dir.join("host"));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/password_sshd.py");
    let mut child = Command::new("python3")
        .arg(script)
        .arg(dir.join("host"))
        .args(["bob", "sesame"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut port).unwrap();
    let _server = Server(child);
    let ssh = format!("ssh -p {} bob@localhost", port.trim());

    sh.type_and_wait(&format!("{ssh} ls -l\r"), "(yes/no)? ");
    sh.type_and_wait("yes\r", "bob@localhost's password: ");
    sh.type_and_wait("guess\r", "try again.\nbob@localhost's password: ");
    // Ctrl-U and Backspace edit what is not shown.
    let out = sh.type_and_wait("oops\x15sesamX\x7fe\r", "$ ");
    assert!(out.contains("ran: ls -l\n") && !out.contains("sesam"), "{out}");
    sh.check("echo status=$?", "status=7\n");

    // Three wrong ones, then it gives up.
    sh.type_and_wait(&format!("{ssh} ls\r"), "password: ");
    sh.type_and_wait("a\r", "try again.\nbob@localhost's password: ");
    sh.type_and_wait("b\r", "try again.\nbob@localhost's password: ");
    assert!(sh.type_and_wait("c\r", "$ ").contains("permission denied"));
    // Ctrl-C at the prompt leaves a usable terminal.
    sh.type_and_wait(&format!("{ssh} ls\r"), "password: ");
    sh.type_and_wait("abc\x03", "$ ");
    sh.check("echo status=$?", "status=130\n");
    // No terminal to ask on.
    sh.check(&format!("echo x | {ssh} ls"), "permission denied");
}
