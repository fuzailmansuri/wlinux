//! The Linux machine (wlx-machine) in the app. The engine runs in an isolated
//! process (`runLinux`); this process has its terminal window, its disk file
//! and its way to the internet (`openLinux`, `serveLinux`). The two ends are
//! joined by sockets that Kotlin passes over.

use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use jni::EnvUnowned;
use jni::objects::{JIntArray, JLongArray, JObject, JString};
use jni::sys::{jboolean, jint, jlong};
use wlx_api::{Compositor, TtyPort, TtySink, WindowId};
use wlx_display::Display;
use wlx_machine::remote::{Remote, serve};
use wlx_machine::{Bundle, Disk, Line, backup, cable, gateway};

use crate::{call, start_logging, sys};

/// The terminal window of the running machine, and its console.
struct Running {
    window: WindowId,
    sink: Arc<dyn TtySink>,
    remote: Arc<Remote>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// Windows of machines that stopped unexpectedly: they say why until Linux starts again.
static ENDED: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());
/// Whether Linux may connect to the home network.
static ALLOW_LOCAL: AtomicBool = AtomicBool::new(false);
/// Linux's calls for the app's commands: to install programs, and for files.
/// The third is where each further terminal calls (crates/guest-term).
static LINES: [Line; 3] = [Line::new(), Line::new(), Line::new()];
/// LinuxCall.FILES in Kotlin: its commands are quick.
const FILES: usize = 1;
const TERMINALS: usize = 2;
/// One further terminal at a time: each takes the next call of its line.
static OPENING: Mutex<()> = Mutex::new(());
/// How long a further terminal may take to call.
const TERMINAL_TIME: Duration = Duration::from_secs(10);
/// Bytes that the backup being saved or restored has come to.
static COPIED: AtomicU64 = AtomicU64::new(0);
/// How long a machine that is starting may take until it calls.
const START_TIME: Duration = Duration::from_secs(60);
/// How long a machine that is stopping may take.
const STOP_TIME: Duration = Duration::from_secs(10);

fn running() -> MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

struct Port(Arc<Remote>);

impl TtyPort for Port {
    fn input(&self, bytes: &[u8]) {
        self.0.input(bytes);
    }
    fn resize(&self, cols: u16, rows: u16) {
        self.0.resize(cols, rows);
    }
    /// The window was closed: Linux writes its files and ends.
    fn close(&self) {
        self.0.stop();
    }
}

/// A further terminal: the connection to its program in Linux (crates/guest-term),
/// which reads packets: INPUT, a length (u16) and bytes, or SIZE with columns and
/// rows (u16 each).
struct Shell {
    stream: UnixStream,
    /// One packet at a time.
    writing: Mutex<()>,
}

impl Shell {
    const INPUT: u8 = 0;
    const SIZE: u8 = 1;

    fn send(&self, packet: &[u8]) {
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let _ = (&self.stream).write_all(packet);
    }
}

impl TtyPort for Shell {
    fn input(&self, bytes: &[u8]) {
        for chunk in bytes.chunks(usize::from(u16::MAX)) {
            let len = (chunk.len() as u16).to_le_bytes();
            self.send(&[&[Shell::INPUT][..], &len, chunk].concat());
        }
    }
    fn resize(&self, cols: u16, rows: u16) {
        let [a, b] = cols.to_le_bytes();
        let [c, d] = rows.to_le_bytes();
        self.send(&[Shell::SIZE, a, b, c, d]);
    }
    /// The window was closed: its shell ends, and Linux goes on.
    fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// A read-only part of the APK: an uncompressed asset.
struct Asset {
    file: File,
    at: u64,
    end: u64,
}

impl Read for Asset {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min((self.end - self.at).try_into().unwrap_or(usize::MAX));
        let n = self.file.read_at(&mut buf[..n], self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

/// Shows the machine's window. If the machine has to be started for it, also
/// returns what its process needs: its console, its network cable and its disk.
/// The folder `files` is shared with Linux.
fn open(display: &Arc<Display>, disk: &Path, files: PathBuf, mut boot: Asset) -> anyhow::Result<(WindowId, Option<[OwnedFd; 3]>)> {
    let deadline = Instant::now() + STOP_TIME;
    let mut running = running();
    while let Some(r) = &*running {
        if display.terminal_size(r.window).is_some() {
            display.focus(r.window);
            return Ok((r.window, None));
        }
        // Its window is closed, but it has not ended yet.
        if Instant::now() > deadline {
            bail!("Linux is still stopping");
        }
        drop(running);
        std::thread::sleep(Duration::from_millis(50));
        running = self::running();
    }

    backup::clean(disk);
    if !disk.exists() {
        let mut bundle = Vec::new();
        boot.read_to_end(&mut bundle)?;
        let bundle = Bundle::parse(&bundle).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        Disk::create(&bundle.data_disk, disk).context("cannot create the disk")?;
    }
    let disk = lock_disk(disk, deadline)?;

    LINES.iter().for_each(Line::clear);
    let (net, far_end) = cable()?;
    std::thread::Builder::new().name("linux-gateway".into()).spawn(move || {
        if let Err(e) = gateway::run(far_end, &ALLOW_LOCAL, Some(&files), &LINES) {
            log::error!("Linux lost its network: {e}");
        }
    })?;
    let (ours, console) = cable()?;
    let remote = Arc::new(Remote::new(ours));
    let (window, sink) = display.create_terminal("Terminal");
    display.attach_tty(window, Arc::new(Port(remote.clone())));
    *running = Some(Running { window, sink, remote });
    // After the new one: with no window left, phone mode would go home.
    for old in ENDED.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        display.close(old);
    }
    Ok((window, Some([console.into(), net.into(), disk.into()])))
}

/// Opens another terminal in the running Linux, with a shell of its own: "Terminal
/// 2" and so on. None if Linux is not running.
fn new_terminal(display: &Arc<Display>) -> anyhow::Result<Option<WindowId>> {
    let _one = OPENING.lock().unwrap_or_else(|e| e.into_inner());
    if running().is_none() {
        return Ok(None);
    }
    LINES[TERMINALS].clear();
    let mut call = LINES[FILES].wait(START_TIME).context("Linux does not answer")?;
    call.write_all(b"setsid /usr/libexec/wlinux-term < /dev/null > /dev/null 2>&1 &\n")?;
    call.set_read_timeout(Some(TERMINAL_TIME))?;
    let mut end = [0; 6];
    call.read_exact(&mut end)?;
    if &end != b"end 0\n" {
        bail!("Linux could not start the terminal");
    }
    let stream = LINES[TERMINALS].wait(TERMINAL_TIME).context("the terminal did not call")?;
    let titles: Vec<String> = display.windows().into_iter().map(|w| w.title).collect();
    let title = (2..).map(|n| format!("Terminal {n}")).find(|t| !titles.contains(t)).expect("a free number");
    let mut output = stream.try_clone()?;
    let (window, sink) = display.create_terminal(&title);
    display.attach_tty(window, Arc::new(Shell { stream, writing: Mutex::new(()) }));
    std::thread::Builder::new().name("linux-terminal".into()).spawn(move || {
        let mut buf = vec![0; 16 << 10];
        while let Ok(n @ 1..) = output.read(&mut buf) {
            sink.output(&buf[..n]);
        }
        sink.hangup();
    })?;
    Ok(Some(window))
}

/// Opens the disk for one machine only: two would destroy its files. The lock
/// goes with the file to the machine's process and lasts as long as it has it,
/// also when this app was ended and started again in the meantime.
fn lock_disk(path: &Path, deadline: Instant) -> anyhow::Result<File> {
    let file = File::options().read(true).write(true).open(path).context("cannot open the disk")?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e).context("the disk is in use"),
        }
    }
}

/// Deletes the disk. False if Linux is using it.
fn reset(path: &Path) -> anyhow::Result<bool> {
    let running = running();
    if running.is_some() {
        return Ok(false);
    }
    if path.exists() {
        let _file = lock_disk(path, Instant::now())?;
        std::fs::remove_file(path)?;
    }
    Ok(true)
}

/// Closes Linux if it is running, then does something with its disk. Linux
/// cannot start in the meantime.
fn while_closed<T>(display: &Display, disk: &Path, work: impl FnOnce(Option<File>) -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + STOP_TIME;
    let busy = || io::Error::from(ErrorKind::ResourceBusy);
    let mut running = running();
    if let Some(window) = running.as_ref().map(|r| r.window) {
        display.close(window);
    }
    while running.is_some() {
        if Instant::now() > deadline {
            return Err(busy());
        }
        drop(running);
        std::thread::sleep(Duration::from_millis(50));
        running = self::running();
    }
    let file = if disk.exists() { Some(lock_disk(disk, deadline).map_err(|_| busy())?) } else { None };
    COPIED.store(0, Relaxed);
    work(file)
}

/// What to tell the user. Empty if all went well.
fn outcome(result: io::Result<()>) -> String {
    let Err(e) = result else { return String::new() };
    log::error!("backup: {e}");
    match e.kind() {
        ErrorKind::StorageFull => "There is not enough free space.".into(),
        ErrorKind::ResourceBusy => "Linux is still closing. Please try again.".into(),
        ErrorKind::InvalidData | ErrorKind::InvalidInput | ErrorKind::UnexpectedEof => {
            "This file is not a wlinux backup, or it is damaged.".into()
        }
        _ => format!("It did not work: {e}."),
    }
}

/// # Safety
/// `fd` is open, at least until this returns.
unsafe fn asset(fd: RawFd, start: jlong, len: jlong) -> io::Result<Asset> {
    // SAFETY: as above.
    let file = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?.into();
    let (at, len) = (start.max(0) as u64, len.max(0) as u64);
    Ok(Asset { file, at, end: at.saturating_add(len) })
}

// ---------------------------------------------------------------- in the app

/// `[window]`, or `[window, console, net, disk]` (file descriptors that the
/// caller owns) when the machine must be started; null if it cannot be.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_openLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    disk: JString<'a>,
    files: JString<'a>,
    boot_fd: jint,
    boot_start: jlong,
    boot_len: jlong,
) -> JIntArray<'a> {
    call(&mut env, |env| {
        let (disk, files) = (disk.try_to_string(env)?, files.try_to_string(env)?);
        let Some(s) = sys() else { return Ok(JIntArray::default()) };
        // SAFETY: Kotlin keeps the descriptor open during this call.
        let boot = unsafe { asset(boot_fd, boot_start, boot_len) };
        let opened = boot.map_err(Into::into).and_then(|boot| open(&s.display, Path::new(&disk), files.into(), boot));
        let mut out = Vec::new();
        match opened {
            Ok((window, fds)) => {
                out.push(window as jint);
                out.extend(fds.into_iter().flatten().map(|fd| fd.into_raw_fd()));
            }
            Err(e) => {
                log::error!("cannot open Linux: {e:#}");
                return Ok(JIntArray::default());
            }
        }
        let array = env.new_int_array(out.len())?;
        array.set_region(env, 0, &out)?;
        Ok(array)
    })
}

/// Shows the machine's output in its window until the machine ends.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_serveLinux<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) {
    call(&mut env, |_| {
        let Some((window, sink, remote)) = running().as_ref().map(|r| (r.window, r.sink.clone(), r.remote.clone()))
        else {
            return Ok(());
        };
        let reason = remote.wait(|bytes| sink.output(bytes));
        let reason = reason.unwrap_or_else(|| "Linux stopped unexpectedly".into());
        if !reason.is_empty() {
            // The window stays, so that the reason can be read, until Linux starts again.
            ENDED.lock().unwrap_or_else(|e| e.into_inner()).push(window);
        }
        *running() = None;
        if reason.is_empty() {
            sink.hangup();
        } else {
            log::error!("{reason}");
            let reason = reason.replace('\n', "\r\n");
            sink.output(format!("\r\n\x1b[0;1m[{reason}. Tap + or open Terminal again to restart it.]\x1b[0m").as_bytes());
        }
        Ok(())
    })
}

/// A socket for one command in Linux (wlx_machine::Line), the caller's from now on; -1
/// if Linux does not answer.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_callLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    line: jint,
) -> jint {
    // Not the terminals' line: it has no commands.
    let line = LINES[..TERMINALS].get(line as usize);
    call(&mut env, |_| Ok(line.and_then(|l| l.wait(START_TIME)).map_or(-1, |s| s.into_raw_fd())))
}

/// Another terminal in the running Linux: its window; -1 if it cannot be opened,
/// -2 if Linux is not running.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_newLinuxTerminal<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) -> jint {
    call(&mut env, |_| {
        let Some(s) = sys() else { return Ok(-1) };
        Ok(match new_terminal(&s.display) {
            Ok(Some(window)) => window as jint,
            Ok(None) => -2,
            Err(e) => {
                log::error!("cannot open another terminal: {e:#}");
                -1
            }
        })
    })
}

/// Linux writes its files to the disk now, in case Android ends the app.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_syncLinux<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) {
    call(&mut env, |_| {
        if let Some(r) = &*running() {
            r.remote.sync();
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_setLinuxLocalNetwork<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    allow: jboolean,
) {
    call(&mut env, |_| {
        ALLOW_LOCAL.store(allow, Relaxed);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_resetLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    disk: JString<'a>,
) -> jboolean {
    call(&mut env, |env| {
        let disk = disk.try_to_string(env)?;
        Ok(reset(Path::new(&disk)).unwrap_or_else(|e| {
            log::warn!("reset Linux: {e:#}");
            false
        }))
    })
}

/// Closes Linux and writes a backup of it and of the folder `files` to `fd`.
/// Returns what to tell the user, or nothing if all went well.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_saveLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    disk: JString<'a>,
    files: JString<'a>,
    fd: jint,
) -> JString<'a> {
    call(&mut env, |env| {
        let (disk, files) = (disk.try_to_string(env)?, files.try_to_string(env)?);
        let Some(s) = sys() else { return env.new_string("wlinux is still starting.") };
        // SAFETY: Kotlin keeps the descriptor open during this call.
        let out = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map(File::from);
        let saved = while_closed(&s.display, Path::new(&disk), |disk| {
            let mut disk = disk.ok_or(ErrorKind::NotFound)?;
            let mut out = io::BufWriter::with_capacity(256 << 10, out?);
            backup::save(&mut disk, Path::new(&files), &mut out, &COPIED)?;
            out.flush()
        });
        env.new_string(match saved {
            Err(e) if e.kind() == ErrorKind::NotFound => "Linux has not been used yet, so there is nothing to save.".into(),
            saved => outcome(saved),
        })
    })
}

/// Closes Linux and replaces it with the backup in `fd`. Returns the same.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_restoreLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    disk: JString<'a>,
    files: JString<'a>,
    fd: jint,
) -> JString<'a> {
    call(&mut env, |env| {
        let (disk, files) = (disk.try_to_string(env)?, files.try_to_string(env)?);
        let Some(s) = sys() else { return env.new_string("wlinux is still starting.") };
        // SAFETY: Kotlin keeps the descriptor open during this call.
        let backup = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map(File::from);
        let disk = Path::new(&disk);
        env.new_string(outcome(while_closed(&s.display, disk, |_locked| {
            let backup = io::BufReader::with_capacity(256 << 10, backup?);
            backup::restore(backup, disk, Path::new(&files), &COPIED)
        })))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_linuxCopied<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) -> jlong {
    call(&mut env, |_| Ok(COPIED.load(Relaxed) as jlong))
}

// ---------------------------------------------------------------- in the isolated process

/// Runs the machine until it ends. `fds`: console, net, disk, and the APK three
/// times, for which `ranges` has the start and length of the kernel, the boot
/// files and the system disk. `time_zone` is the phone's.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_runLinux<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    fds: JIntArray<'a>,
    ranges: JLongArray<'a>,
    memory_mib: jint,
    time_zone: JString<'a>,
) {
    call(&mut env, |env| {
        start_logging();
        let (mut fd, mut range) = ([0; 6], [0; 6]);
        fds.get_region(env, 0, &mut fd)?;
        ranges.get_region(env, 0, &mut range)?;
        let time_zone = time_zone.try_to_string(env)?;
        // SAFETY: Kotlin detached them, so they are ours.
        let [console, net, disk, kernel, boot, system] = fd.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
        let part = |fd: &OwnedFd, i: usize| unsafe { asset(fd.as_raw_fd(), range[2 * i], range[2 * i + 1]) };
        let start = || -> anyhow::Result<()> {
            let (kernel, mut boot, system) = (part(&kernel, 0)?, part(&boot, 1)?, part(&system, 2)?);
            let mut bundle = Vec::new();
            boot.read_to_end(&mut bundle)?;
            let disks = vec![
                Disk::part(system.file, system.at, system.end - system.at),
                Disk::new(disk.into(), false)?,
            ];
            // The kernel's code needs more stack than a Java thread has.
            let machine = std::thread::Builder::new().name("linux".into()).stack_size(4 << 20).spawn(move || {
                serve(console.into(), kernel, &bundle, disks, net.into(), memory_mib.max(0) as u32, &time_zone);
            })?;
            machine.join().map_err(|_| anyhow::anyhow!("the machine's thread panicked"))
        };
        if let Err(e) = start() {
            log::error!("Linux failed: {e:#}");
        }
        Ok(())
    })
}
