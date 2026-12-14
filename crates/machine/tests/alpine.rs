// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! Boots the real Alpine Linux. It needs the files that scripts/kernel makes:
//!   scripts/build cargo test --release -p wlx-machine -- --ignored

use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use wasmtime::Module;
use wlx_machine::{Apps, Bundle, Disk, backup, cable, engine, gateway, remote};

/// The compiled kernel, as it is in the APK.
static KERNEL: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let wasm = std::fs::read(files().join("kernel.wasm")).expect("run scripts/kernel first");
    let code = Module::new(&engine().unwrap(), &wasm).unwrap().serialize().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&code).unwrap();
    gz.finish().unwrap()
});

/// A machine put together as the app does it, but in one process.
struct Machine {
    remote: Arc<remote::Remote>,
    output: Receiver<Vec<u8>>,
    reason: std::thread::JoinHandle<Option<String>>,
    allow_local: Arc<AtomicBool>,
    apps: Arc<Apps>,
}

impl Machine {
    fn boot(data: &Path) -> Machine {
        let boot = std::fs::read(files().join("boot.wasm")).unwrap();
        if !data.exists() {
            Disk::create(&Bundle::parse(&boot).unwrap().data_disk, data).unwrap();
        }
        let system = File::open(files().join("alpine.erofs")).unwrap();
        let size = system.metadata().unwrap().len();
        let disk = File::options().read(true).write(true).open(data).unwrap();
        let disks = vec![Disk::part(system, 0, size), Disk::new(disk, false).unwrap()];

        let (net, far_end) = cable().unwrap();
        let allow_local = Arc::new(AtomicBool::new(false));
        let (allow, files) = (allow_local.clone(), data.with_file_name("shared"));
        let _ = std::fs::create_dir(&files); // there already after the first start
        let apps = Arc::new(Apps::new());
        let calls = apps.clone();
        std::thread::spawn(move || gateway::run(far_end, &allow, Some(&files), Some(&calls)).unwrap());
        let (ours, console) = cable().unwrap();
        LazyLock::force(&KERNEL);
        let thread = std::thread::Builder::new().stack_size(4 << 20);
        thread.spawn(move || remote::serve(console, &KERNEL[..], &boot, disks, net, 256)).unwrap();

        let remote = Arc::new(remote::Remote::new(ours));
        remote.resize(132, 43);
        let (send, output) = channel();
        let r = remote.clone();
        let reason = std::thread::spawn(move || r.wait(|b| drop(send.send(b.to_vec()))));
        let machine = Machine { remote, output, reason, allow_local, apps };
        machine.wait_for("⇒");
        machine
    }

    /// Everything printed until `text` appears.
    fn wait_for(&self, text: &str) -> String {
        let (mut seen, end) = (Vec::new(), Instant::now() + Duration::from_secs(60));
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let seen_text = String::from_utf8_lossy(&seen).into_owned();
            if seen_text.contains(text) {
                return seen_text;
            }
            match self.output.recv_timeout(left) {
                Ok(b) => seen.extend(b),
                Err(e) => panic!("no {text:?} ({e}) in: {seen_text}"),
            }
        }
    }

    fn shell(&self, command: &str) -> String {
        // The quotes keep the echoed command line from matching.
        self.remote.input(format!("{command}; echo do''ne\n").as_bytes());
        self.wait_for("done")
    }

    /// An apk command from the app. What it prints, and its exit status.
    fn apk(&self, args: &str) -> (String, i32) {
        let mut call = self.apps.wait(Duration::from_secs(30)).expect("Linux calls");
        call.write_all(format!("{args}\n").as_bytes()).unwrap();
        let mut out = String::new();
        call.read_to_string(&mut out).unwrap();
        let (_, status) = out.trim_end().rsplit_once("end ").expect(&out);
        let status = status.parse().unwrap();
        (out, status)
    }

    fn ended(self) -> Option<String> {
        self.reason.join().unwrap()
    }

    fn power_off(self) {
        self.remote.input(b"sudo poweroff\n");
        assert_eq!(self.ended().as_deref(), Some(""));
    }
}

/// A folder of its own for a test, and where to put the data disk in it.
fn data_disk(test: &str) -> (PathBuf, PathBuf) {
    let dir = files().join(format!("test-{test}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let data = dir.join("data.ext4");
    (dir, data)
}

fn files() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/machine")
}

#[test]
#[ignore = "needs scripts/kernel"]
fn alpine_runs_programs_and_keeps_files() {
    let (dir, data) = data_disk("files");

    let m = Machine::boot(&data);
    assert!(m.shell("uname -sm").contains("Linux aarch64"));
    // Long enough for the kernel to compile the loop: both ways must agree.
    let sum = m.shell("head -c 8000000 /dev/zero | sha256sum");
    assert!(sum.contains("6506614505e113daab08b3f894ca46d4d61867c7b007c413b47a669abe8aae67"), "{sum}");
    assert!(m.shell("stty size").contains("43 132"));
    m.shell("echo still here > ~/note.txt");
    m.power_off();

    let m = Machine::boot(&data);
    assert!(m.shell("cat ~/note.txt").contains("still here"));
    m.power_off();

    // Closing the window stops a busy machine, and what it wrote is kept.
    let m = Machine::boot(&data);
    m.remote.input(b"echo and this > ~/last.txt; while :; do :; done\n");
    std::thread::sleep(Duration::from_secs(2));
    m.remote.stop();
    assert_eq!(m.ended().as_deref(), Some(""));
    let m = Machine::boot(&data);
    assert!(m.shell("cat ~/last.txt").contains("and this"));
    m.power_off();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs scripts/kernel"]
fn local_addresses_are_refused_unless_allowed() {
    // This computer's address in its network (nothing is sent to find it).
    let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
    probe.connect("192.0.2.1:9").expect("this test needs a network");
    let server = TcpListener::bind((probe.local_addr().unwrap().ip(), 0)).unwrap();
    let at = server.local_addr().unwrap();
    let served = Arc::new(AtomicBool::new(false));
    let seen = served.clone();
    std::thread::spawn(move || {
        for s in server.incoming() {
            seen.store(true, Relaxed);
            let s = s.unwrap();
            // Sends everything back, then closes.
            std::io::copy(&mut &s, &mut &s).unwrap();
        }
    });

    let (dir, data) = data_disk("net");
    let m = Machine::boot(&data);
    let send = format!("head -c 8000000 /dev/zero | nc {} {} | sha256sum", at.ip(), at.port());
    let same = "6506614505e113daab08b3f894ca46d4d61867c7b007c413b47a669abe8aae67";
    let out = m.shell(&format!("wget http://{at}; sudo wget http://{at}"));
    assert_eq!(out.matches("Connection refused").count(), 2, "{out}");
    assert!(!m.shell(&send).contains(same));
    assert!(!served.load(Relaxed), "Linux reached the local network");

    m.allow_local.store(true, Relaxed);
    let out = m.shell(&send);
    assert!(out.contains(same), "{out}");

    // The gateway's own addresses lead nowhere.
    let out = m.shell("wget http://10.0.2.2; wget http://10.0.2.3");
    assert_eq!(out.matches("Connection refused").count(), 2, "{out}");
    m.power_off();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs scripts/kernel"]
fn the_folder_is_shared_both_ways_and_nothing_else_is() {
    let (dir, data) = data_disk("shared");
    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(dir.join("secret"), "the app's own").unwrap();
    std::fs::write(shared.join("from phone.txt"), "hello Linux").unwrap();
    // A link that a .wasm app may have left there.
    std::os::unix::fs::symlink("../secret", shared.join("way-out")).unwrap();

    let m = Machine::boot(&data);
    let out = m.shell("cat ~/Files/'from phone.txt'; ls -ld ~/Files; stat -c '%U %a' ~/Files/*.txt");
    assert!(out.contains("hello Linux") && out.contains("user 6"), "{out}");

    // Files, folders, programs, big files, renaming and deleting.
    let out = m.shell(
        "cd ~/Files && mkdir -p a/b && echo one > a/b/1 && mv a c && echo two >> c/b/1 && cat c/b/1 && \\
         printf '#!/bin/sh\\necho it-runs' > run.sh && chmod +x run.sh && ./run.sh && \\
         head -c 20000000 /dev/urandom > big && sha256sum big && rm -r c && ls; cd",
    );
    assert!(out.contains("one\r\ntwo") && out.contains("it-runs\r\n"), "{out}");
    let big = std::fs::read(shared.join("big")).unwrap();
    assert_eq!(big.len(), 20_000_000);
    let sum = std::process::Command::new("sha256sum").arg(shared.join("big")).output().unwrap().stdout;
    assert!(out.contains(std::str::from_utf8(&sum[..64]).unwrap()), "{out}");
    assert!(!shared.join("c").exists() && !shared.join("a").exists());

    // What the phone changes, Linux sees.
    std::fs::write(shared.join("from phone.txt"), "changed").unwrap();
    std::fs::write(shared.join("new.txt"), "a new one").unwrap();
    let out = m.shell("cat ~/Files/*.txt");
    assert!(out.contains("changed") && out.contains("a new one"), "{out}");

    // No way out, also not for root.
    let out = m.shell("sudo cat ~/Files/way-out ~/Files/../secret; sudo ln -s /etc ~/Files/link; sudo ln ~/Files/big ~/big2");
    assert!(!out.contains("the app's own"), "{out}");
    assert!(std::fs::symlink_metadata(shared.join("link")).is_err(), "{out}");

    // It is there again after a restart.
    m.power_off();
    let m = Machine::boot(&data);
    assert!(m.shell("cat ~/Files/new.txt").contains("a new one"));
    m.power_off();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs scripts/kernel and the internet"]
fn the_app_installs_and_removes_programs() {
    let (dir, data) = data_disk("apps");
    let m = Machine::boot(&data);
    assert_eq!(m.apk("info -e nano").1, 1);
    let (out, status) = m.apk("add nano");
    assert!(status == 0 && out.contains("Installing nano"), "{out}");
    assert!(m.shell("nano --version").contains("GNU nano"));
    let (out, status) = m.apk("add no-such-program");
    assert!(status != 0 && out.contains("ERROR"), "{out}");

    // Still there after a restart; leaving the shell does not end the helper.
    m.power_off();
    let m = Machine::boot(&data);
    m.remote.input(b"exit\n");
    m.wait_for("⇒");
    let (out, status) = m.apk("info -e nano vim");
    assert!(out.contains("nano\n") && !out.contains("vim") && status != 0, "{out}");
    assert_eq!(m.apk("del nano").1, 0);
    assert!(m.shell("command -v nano || echo none").contains("none\r\n"));
    m.power_off();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs scripts/kernel and the internet"]
fn a_backup_brings_linux_back() {
    let (dir, data) = data_disk("backup");
    let m = Machine::boot(&data);
    assert_eq!(m.apk("add nano").1, 0);
    m.shell("echo mine > ~/note.txt; echo shared > ~/Files/shared.txt");
    m.power_off();
    let copied = AtomicU64::new(0);
    let file = dir.join("backup.tar.gz");
    backup::save(&mut File::open(&data).unwrap(), &dir.join("shared"), File::create(&file).unwrap(), &copied).unwrap();
    println!("{} bytes, packed from {}", file.metadata().unwrap().len(), copied.load(Relaxed));

    // On another phone, where Linux has been used too.
    let (new_dir, new_data) = data_disk("restore");
    let m = Machine::boot(&new_data);
    m.shell("echo other > ~/other.txt");
    m.power_off();
    backup::restore(File::open(&file).unwrap(), &new_data, &new_dir.join("shared"), &copied).unwrap();
    let m = Machine::boot(&new_data);
    let out = m.shell("cat ~/note.txt ~/Files/shared.txt; nano --version; ls ~");
    assert!(out.contains("mine") && out.contains("shared") && out.contains("GNU nano"), "{out}");
    assert!(!out.contains("other.txt"), "{out}");
    m.power_off();
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&new_dir).unwrap();
}
