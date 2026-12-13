//! The kernel proper: engine, module cache, process lifecycle, signals,
//! app installation.

use crate::fs;
use crate::manifest::{FsMode, Grants, Manifest, check_module, default_manifest, rw_allowed, valid_name};
use crate::proc::{Entry, Fail, Handle, Proc, ProcCtx, Procs, Stdio, Table, lock};
use crate::tty::Tty;
use crate::{ProcInfo, ProcState};
use rustix::fs::OFlags;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use wasmtime::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder, TypedFunc, UpdateDeadline};
use wasmtime_wasi::p1::WasiP1Ctx;
use wasmtime_wasi::{FsPerms, I32Exit, WasiCtxBuilder};
use wlx_api::{Errno, Pid, TtySink, WindowHost};

pub(crate) const SIGHUP: u32 = 1;
pub(crate) const SIGINT: u32 = 2;
const MAX_PROCS: usize = 512;
const MAX_MODULE: u64 = 64 << 20;
/// One guest's linear memory: past this, memory.grow fails (malloc returns
/// null) instead of the whole app being killed by Android's low-memory killer.
const MAX_MEMORY: usize = 512 << 20;
/// Function table entries (8 bytes each); Rust and C guests use a few thousand.
const MAX_TABLE: usize = 1 << 20;
/// Kill also bumps the epoch, so this only bounds the worst case.
const EPOCH_TICK: Duration = Duration::from_millis(100);
const HOST_EXITS_KEPT: usize = 64;

const FILE_READ: u32 = 1;
const FILE_WRITE: u32 = 2;
const FILE_CREATE: u32 = 4;
const FILE_TRUNC: u32 = 8;
const FILE_APPEND: u32 = 16;

pub(crate) struct KernelInner {
    pub engine: Engine,
    engine_hash: String,
    linker: Linker<ProcCtx>,
    pub rootfs: PathBuf,
    cache_dir: PathBuf,
    pub windows: Arc<dyn WindowHost>,
    pub procs: Arc<Procs>,
    modules: Mutex<HashMap<[u8; 32], Module>>,
    compiled: AtomicUsize,
    /// Serializes install/uninstall.
    admin: Mutex<()>,
}

/// A process to start, fully decided (path resolved, grants intersected).
pub(crate) struct SpawnReq {
    pub ppid: Pid,
    /// Resolved guest path of the module.
    pub module: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub grants: Grants,
    pub stdio: [Stdio; 3],
    pub ctty: Option<Arc<Tty>>,
    pub new_session: bool,
}

/// lnx_proc.spawn as the guest asked for it.
pub(crate) struct ChildReq {
    pub path: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub stdio: [StdioReq; 3],
}

pub(crate) enum StdioReq {
    Inherit,
    Handle(u32),
    Null,
    File(String, u32),
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A stable fingerprint of everything that makes compiled code compatible.
fn engine_hash(engine: &Engine) -> String {
    struct H(Sha256);
    impl Hasher for H {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, bytes: &[u8]) {
            self.0.update(bytes);
        }
    }
    let mut h = H(Sha256::new());
    engine.precompile_compatibility_hash().hash(&mut h);
    hex(&h.0.finalize()[..8])
}

fn proc_name(argv: &[String], module: &str) -> String {
    let first = argv.first().map(String::as_str).unwrap_or(module);
    let base = first.rsplit('/').next().unwrap_or(first);
    let name: String = base
        .chars()
        .take(64)
        .map(|c| if c.is_whitespace() || c.is_control() { '?' } else { c })
        .collect();
    if name.is_empty() { "?".into() } else { name }
}

/// Host-started processes start in /home/user when they can see it.
fn default_cwd(g: &Grants) -> String {
    if g.mode_for("/home/user").is_some() {
        return "/home/user".into();
    }
    g.view().into_iter().map(|(p, _)| p).next().unwrap_or_else(|| "/".into())
}

fn default_env(cwd: &str, tty: bool) -> Vec<(String, String)> {
    let mut env = vec![
        ("PATH".to_string(), "/bin".to_string()),
        ("HOME".to_string(), "/home/user".to_string()),
        ("PWD".to_string(), cwd.to_string()),
    ];
    if tty {
        env.push(("TERM".into(), "xterm-256color".into()));
    }
    env
}

impl KernelInner {
    pub fn new(rootfs: &Path, cache_dir: &Path, windows: Arc<dyn WindowHost>) -> anyhow::Result<Arc<Self>> {
        std::fs::create_dir_all(rootfs)?;
        std::fs::create_dir_all(cache_dir)?;
        let rootfs = rootfs.canonicalize()?;
        let cache_dir = cache_dir.canonicalize()?;
        anyhow::ensure!(
            !cache_dir.starts_with(&rootfs),
            "cache_dir must be outside the rootfs: guests could plant compiled code there"
        );
        fs::setup_rootfs(&rootfs)?;

        // Settings proven on Android (crates/core/tests/smoke.rs, docs/ARCHITECTURE.md).
        let mut config = Config::new();
        config
            .signals_based_traps(false)
            .memory_reservation(64 << 20)
            .memory_guard_size(0)
            .epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let mut linker: Linker<ProcCtx> = Linker::new(&engine);
        wasmtime_wasi::p1::add_to_linker_sync(&mut linker, |c: &mut ProcCtx| &mut c.wasi)?;
        crate::abi::add_to_linker(&mut linker)?;

        let k = Arc::new(KernelInner {
            engine_hash: engine_hash(&engine),
            engine,
            linker,
            rootfs,
            cache_dir,
            windows,
            procs: Arc::new(Procs {
                table: Mutex::new(Table { next_pid: 1, procs: BTreeMap::new(), host_exits: VecDeque::new() }),
                cond: Condvar::new(),
            }),
            modules: Mutex::new(HashMap::new()),
            compiled: AtomicUsize::new(0),
            admin: Mutex::new(()),
        });
        for m in k.apps() {
            for c in &m.commands {
                k.link_command(c, &m.name);
            }
        }
        let weak = Arc::downgrade(&k);
        std::thread::Builder::new().name("wlx-epoch".into()).spawn(move || {
            loop {
                std::thread::sleep(EPOCH_TICK);
                match weak.upgrade() {
                    Some(k) => k.engine.increment_epoch(),
                    None => break,
                }
            }
        })?;
        Ok(k)
    }

    pub fn modules_compiled(&self) -> usize {
        self.compiled.load(Ordering::Relaxed)
    }

    // ------------------------------------------------------------ modules

    fn read_module(&self, path: &str) -> Result<Vec<u8>, Errno> {
        let mut f = fs::open(&self.rootfs, path, OFlags::RDONLY).map_err(fs::io_errno)?;
        let meta = f.metadata().map_err(fs::io_errno)?;
        if !meta.is_file() || meta.len() > MAX_MODULE {
            return Err(Errno::Noexec);
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        f.read_to_end(&mut bytes).map_err(|_| Errno::Io)?;
        Ok(bytes)
    }

    /// Compiled module for `wasm`: from memory, else from
    /// `<cache_dir>/<sha256>-<engine>.cwasm`, else compiled and cached.
    /// Always loaded from bytes in memory (Android forbids executing
    /// file-mapped app data, so never `Module::deserialize_file`).
    fn module(&self, wasm: &[u8]) -> Result<Module, Errno> {
        let key: [u8; 32] = Sha256::digest(wasm).into();
        if let Some(m) = lock(&self.modules).get(&key) {
            return Ok(m.clone());
        }
        let file = self.cache_dir.join(format!("{}-{}.cwasm", hex(&key), self.engine_hash));
        let cached = std::fs::read(&file).ok().and_then(|bytes| {
            // SAFETY: cache_dir is app-private and outside the rootfs (checked
            // in `new`), and only this function writes it.
            unsafe { Module::deserialize(&self.engine, &bytes) }
                .inspect_err(|e| log::warn!("{}: unusable cache entry: {e}", file.display()))
                .ok()
        });
        let module = match cached {
            Some(m) => m,
            None => {
                if let Err(e) = check_module(wasm) {
                    log::info!("not runnable: {e}");
                    return Err(Errno::Noexec);
                }
                let compiled = self.engine.precompile_module(wasm).map_err(|e| {
                    log::warn!("compile failed: {e}");
                    Errno::Noexec
                })?;
                self.compiled.fetch_add(1, Ordering::Relaxed);
                if let Err(e) = fs::write_atomic(&file, &compiled) {
                    log::warn!("{}: cannot cache: {e}", file.display());
                }
                // SAFETY: produced by `precompile_module` of this engine just now.
                unsafe { Module::deserialize(&self.engine, &compiled) }.map_err(|_| Errno::Noexec)?
            }
        };
        lock(&self.modules).insert(key, module.clone());
        Ok(module)
    }

    // ------------------------------------------------------------ manifests

    pub fn load_manifest(&self, name: &str) -> Result<Manifest, String> {
        if !valid_name(name) {
            return Err(format!("invalid app name {name:?}"));
        }
        let path = self.rootfs.join("etc/apps").join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
        let m = Manifest::parse(&text)?;
        if m.name != name {
            return Err(format!("{name}.toml names app {:?}", m.name));
        }
        Ok(m)
    }

    /// Grants of the app whose module is `module` (rule 3 if there is none).
    fn module_grants(&self, module: &str) -> Grants {
        module
            .strip_prefix("/bin/")
            .and_then(|n| n.strip_suffix(".wasm"))
            .and_then(|n| self.load_manifest(n).ok())
            .map(|m| m.grants)
            .unwrap_or_else(Grants::unknown_module)
    }

    /// Compiles every installed app into the module cache, so no first run
    /// waits for the compiler (coreutils takes about 10 s on a phone).
    pub fn warm_cache(&self) {
        for m in self.apps() {
            if let Ok(wasm) = self.read_module(&format!("/bin/{}.wasm", m.name)) {
                let _ = self.module(&wasm);
            }
        }
    }

    pub fn apps(&self) -> Vec<Manifest> {
        let Ok(dir) = std::fs::read_dir(self.rootfs.join("etc/apps")) else {
            return Vec::new();
        };
        let mut apps: Vec<Manifest> = dir
            .flatten()
            .filter_map(|e| {
                let file = e.file_name().into_string().ok()?;
                let name = file.strip_suffix(".toml")?;
                self.load_manifest(name).inspect_err(|err| log::warn!("skipping app: {err}")).ok()
            })
            .collect();
        apps.sort_by(|a, b| a.name.cmp(&b.name));
        apps
    }

    fn link_command(&self, cmd: &str, app: &str) {
        let link = self.rootfs.join("bin").join(cmd);
        let target = format!("{app}.wasm");
        match std::fs::symlink_metadata(&link) {
            Ok(m) if m.file_type().is_symlink() => {
                if std::fs::read_link(&link).is_ok_and(|t| t == Path::new(&target)) {
                    return;
                }
                let _ = std::fs::remove_file(&link);
            }
            Ok(_) => {
                log::warn!("/bin/{cmd} is not a symlink; not replacing it");
                return;
            }
            Err(_) => {}
        }
        if let Err(e) = std::os::unix::fs::symlink(&target, &link) {
            log::warn!("/bin/{cmd}: {e}");
        }
    }

    fn unlink_command(&self, cmd: &str, app: &str) {
        let link = self.rootfs.join("bin").join(cmd);
        if std::fs::read_link(&link).is_ok_and(|t| t == Path::new(&format!("{app}.wasm"))) {
            let _ = std::fs::remove_file(&link);
        }
    }

    pub fn inspect_package(&self, wasm: &[u8]) -> Result<Manifest, String> {
        let info = check_module(wasm)?;
        match info.manifest {
            Some(m) => m,
            None => Ok(default_manifest(wasm, info.imports_gfx)),
        }
    }

    pub fn install(&self, wasm: &[u8], manifest: Manifest) -> Result<(), String> {
        check_module(wasm)?;
        let m = manifest.validated()?;
        let _admin = lock(&self.admin);
        for other in self.apps().iter().filter(|o| o.name != m.name) {
            if let Some(c) = m.commands.iter().find(|c| other.commands.contains(c)) {
                return Err(format!("command {c:?} already belongs to {}", other.name));
            }
        }
        let bin = self.rootfs.join("bin");
        for c in &m.commands {
            if bin.join(c).symlink_metadata().is_ok_and(|md| !md.file_type().is_symlink()) {
                return Err(format!("/bin/{c} exists and is not a command link"));
            }
        }
        let old = self.load_manifest(&m.name).ok();
        let text = toml::to_string(&m).map_err(|e| e.to_string())?;
        fs::write_atomic(&bin.join(format!("{}.wasm", m.name)), wasm)
            .map_err(|e| format!("writing the module: {e}"))?;
        fs::write_atomic(&self.rootfs.join("etc/apps").join(format!("{}.toml", m.name)), text.as_bytes())
            .map_err(|e| format!("writing the manifest: {e}"))?;
        for c in old.iter().flat_map(|o| &o.commands).filter(|c| !m.commands.contains(c)) {
            self.unlink_command(c, &m.name);
        }
        for c in &m.commands {
            self.link_command(c, &m.name);
        }
        Ok(())
    }

    pub fn uninstall(&self, app: &str) -> Result<(), String> {
        if !valid_name(app) {
            return Err(format!("invalid app name {app:?}"));
        }
        let _admin = lock(&self.admin);
        let bin = self.rootfs.join("bin");
        let module = bin.join(format!("{app}.wasm"));
        let manifest = self.rootfs.join("etc/apps").join(format!("{app}.toml"));
        if module.symlink_metadata().is_err() && manifest.symlink_metadata().is_err() {
            return Err(format!("{app} is not installed"));
        }
        let target = PathBuf::from(format!("{app}.wasm"));
        for e in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_symlink()) && std::fs::read_link(e.path()).is_ok_and(|t| t == target) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        for p in [&module, &manifest] {
            match std::fs::remove_file(p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", p.display())),
                _ => {}
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ spawning

    pub fn launch(self: &Arc<Self>, app: &str, args: &[String]) -> Result<Pid, Errno> {
        let m = self.load_manifest(app).map_err(|_| Errno::Noent)?;
        let module = fs::resolve(&self.rootfs, &format!("/bin/{app}.wasm"), false)?;
        let cwd = default_cwd(&m.grants);
        let argv = std::iter::once(app.to_string()).chain(args.iter().cloned()).collect();
        let tag: Arc<str> = Arc::from(app);
        self.spawn(SpawnReq {
            ppid: 0,
            module,
            argv,
            env: default_env(&cwd, false),
            cwd,
            grants: m.grants,
            stdio: [Stdio::Null, Stdio::Log(tag.clone()), Stdio::Log(tag)],
            ctty: None,
            new_session: false,
        })
    }

    pub fn spawn_on_tty(
        self: &Arc<Self>,
        argv: &[String],
        sink: Arc<dyn TtySink>,
        cols: u16,
        rows: u16,
    ) -> Result<(Pid, Arc<Tty>), Errno> {
        let argv: Vec<String> =
            if argv.is_empty() { vec!["/bin/sh".into(), "-l".into()] } else { argv.to_vec() };
        let path = if argv[0].contains('/') {
            fs::absolute("/home/user", &argv[0])
        } else {
            format!("/bin/{}", argv[0])
        };
        let module = fs::resolve(&self.rootfs, &path, false)?;
        let grants = self.module_grants(&module);
        let cwd = default_cwd(&grants);
        let tty = Tty::new(sink, cols, rows, Arc::downgrade(self));
        let pid = self.spawn(SpawnReq {
            ppid: 0,
            module,
            argv,
            env: default_env(&cwd, true),
            cwd,
            grants,
            stdio: [Stdio::Tty(tty.clone()), Stdio::Tty(tty.clone()), Stdio::Tty(tty.clone())],
            ctty: Some(tty.clone()),
            new_session: true,
        })?;
        Ok((pid, tty))
    }

    /// lnx_proc.spawn: resolve and check everything in the caller's view.
    pub fn spawn_child(self: &Arc<Self>, parent: &ProcCtx, req: ChildReq) -> Result<Pid, Errno> {
        let pg = &parent.grants;
        if !pg.proc {
            return Err(Errno::Perm);
        }
        let cwd = if req.cwd.is_empty() { parent.cwd.clone() } else { fs::absolute(&parent.cwd, &req.cwd) };
        // Check the path as written first, so invisible paths reveal nothing.
        let lexical = fs::absolute(&cwd, &req.path);
        if pg.mode_for(&lexical).is_none() {
            return Err(Errno::Notcapable);
        }
        let module = fs::resolve(&self.rootfs, &lexical, false)?;
        if pg.mode_for(&module).is_none() {
            return Err(Errno::Notcapable);
        }
        let grants = self.module_grants(&module).intersect(pg);
        let cwd = if grants.view().is_empty() {
            "/".to_string()
        } else {
            if grants.mode_for(&cwd).is_none() {
                return Err(Errno::Notcapable);
            }
            let real = fs::resolve(&self.rootfs, &cwd, false)?;
            if grants.mode_for(&real).is_none() {
                return Err(Errno::Notcapable);
            }
            if !fs::host_path(&self.rootfs, &real).is_dir() {
                return Err(Errno::Noent);
            }
            cwd
        };
        let mut stdio = [Stdio::Null, Stdio::Null, Stdio::Null];
        for (i, s) in req.stdio.into_iter().enumerate() {
            stdio[i] = match s {
                StdioReq::Inherit => parent.stdio[i].clone(),
                StdioReq::Null => Stdio::Null,
                StdioReq::Handle(h) => match (i, parent.handles.get(&h)) {
                    (0, Some(Handle::Read(r))) => Stdio::Read(r.clone()),
                    (1 | 2, Some(Handle::Write(w))) => Stdio::Write(w.clone()),
                    (_, Some(_)) => return Err(Errno::Inval),
                    (_, None) => return Err(Errno::Badf),
                },
                StdioReq::File(path, flags) => {
                    Stdio::File(Arc::new(self.open_stdio_file(&grants, &cwd, &path, flags)?))
                }
            };
        }
        let mut env = req.env;
        env.retain(|(k, _)| k != "PWD");
        env.push(("PWD".into(), cwd.clone()));
        let argv = if req.argv.is_empty() { vec![req.path] } else { req.argv };
        self.spawn(SpawnReq {
            ppid: parent.proc.pid,
            module,
            argv,
            env,
            cwd,
            grants,
            stdio,
            ctty: parent.proc.ctty.clone(),
            new_session: false,
        })
    }

    /// LNX_STDIO_FILE: opened inside the child's sandbox, relative to its cwd.
    fn open_stdio_file(&self, g: &Grants, cwd: &str, path: &str, flags: u32) -> Result<std::fs::File, Errno> {
        let read = flags & FILE_READ != 0;
        let write = flags & (FILE_WRITE | FILE_CREATE | FILE_TRUNC | FILE_APPEND) != 0;
        if flags & !31 != 0 || !(read || write) {
            return Err(Errno::Inval);
        }
        let need = if write { FsMode::Rw } else { FsMode::Ro };
        let allowed = |p: &str| g.mode_for(p).is_some_and(|m| m >= need);
        let lexical = fs::absolute(cwd, path);
        if !allowed(&lexical) {
            return Err(Errno::Notcapable);
        }
        let real = fs::resolve(&self.rootfs, &lexical, flags & FILE_CREATE != 0)?;
        if !allowed(&real) || (write && !rw_allowed(&real)) {
            return Err(Errno::Notcapable);
        }
        let mut o = match (read, write) {
            (true, true) => OFlags::RDWR,
            (false, true) => OFlags::WRONLY,
            _ => OFlags::RDONLY,
        };
        for (bit, of) in [(FILE_CREATE, OFlags::CREATE), (FILE_TRUNC, OFlags::TRUNC), (FILE_APPEND, OFlags::APPEND)] {
            if flags & bit != 0 {
                o |= of;
            }
        }
        let f = fs::open(&self.rootfs, &real, o).map_err(fs::io_errno)?;
        if !f.metadata().is_ok_and(|m| m.is_file()) {
            return Err(Errno::Inval);
        }
        Ok(f)
    }

    fn wasi_ctx(&self, req: &SpawnReq, proc: &Arc<Proc>) -> WasiP1Ctx {
        let mut b = WasiCtxBuilder::new();
        b.args(&req.argv[..])
            .envs(&req.env[..])
            .allow_blocking_current_thread(true)
            .monotonic_clock(crate::abi::Monotonic);
        b.stdin(req.stdio[0].input(proc));
        b.stdout(req.stdio[1].output(proc));
        b.stderr(req.stdio[2].output(proc));
        for (path, mode) in req.grants.view() {
            let Ok(real) = fs::resolve(&self.rootfs, &path, false) else {
                log::info!("pid {}: granted {path} does not exist", proc.pid);
                continue;
            };
            // A guest-made symlink can point a granted directory anywhere:
            // what it leads to must be granted too.
            let Some(target) = req.grants.mode_for(&real) else {
                log::warn!("pid {}: granted {path} leads to {real}, outside the grants", proc.pid);
                continue;
            };
            // Hand wasmtime the directory opened without following links, not
            // a path it would follow (a link swapped in now could leave the rootfs).
            let Ok(dir) = fs::open(&self.rootfs, &real, OFlags::RDONLY | OFlags::DIRECTORY) else {
                continue;
            };
            let host = format!("/proc/self/fd/{}", dir.as_raw_fd());
            // rw_allowed again: rule 1 must hold even if a grant ever skipped validation.
            let rw = mode.min(target) == FsMode::Rw && rw_allowed(&real);
            let perms = if rw { FsPerms::ReadWrite } else { FsPerms::ReadOnly };
            if let Err(e) = b.preopened_dir(&host, &path, perms) {
                log::warn!("pid {}: preopen {path}: {e}", proc.pid);
            }
        }
        b.build_p1()
    }

    pub fn spawn(self: &Arc<Self>, req: SpawnReq) -> Result<Pid, Errno> {
        let wasm = self.read_module(&req.module)?;
        let module = self.module(&wasm)?;
        drop(wasm);
        let pid = {
            let mut t = lock(&self.procs.table);
            if t.procs.len() >= MAX_PROCS {
                return Err(Errno::Again);
            }
            let pid = t.next_pid;
            t.next_pid += 1;
            pid
        };
        let proc = Proc::new(pid, req.ctty.clone(), req.grants.gfx);
        let wasi = self.wasi_ctx(&req, &proc);
        let name = proc_name(&req.argv, &req.module);
        let ctx = ProcCtx {
            wasi,
            k: self.clone(),
            proc: proc.clone(),
            grants: req.grants,
            cwd: req.cwd,
            stdio: req.stdio,
            handles: BTreeMap::new(),
            next_handle: 1,
            poll_waker: None,
            // One memory and one table, so the per-item limits bound the total.
            limits: StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY)
                .memories(1)
                .table_elements(MAX_TABLE)
                .tables(1)
                .build(),
        };
        let mut store = Store::new(&self.engine, ctx);
        store.limiter(|c| &mut c.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|st| {
            Ok(if st.data().proc.killed() { UpdateDeadline::Interrupt } else { UpdateDeadline::Continue(1) })
        });
        let start = self
            .linker
            .instantiate(&mut store, &module)
            .and_then(|i| i.get_typed_func::<(), ()>(&mut store, "_start"))
            .map_err(|e| {
                log::warn!("{}: cannot start: {e:?}", req.module);
                Errno::Noexec
            })?;
        {
            let mut t = lock(&self.procs.table);
            t.procs.insert(pid, Entry { ppid: req.ppid, name, status: None, orphan: false, proc: proc.clone() });
            if let Some(tty) = &proc.ctty {
                let mut s = lock(&tty.st);
                s.procs += 1;
                if req.new_session {
                    s.leader = pid;
                    s.fg = pid;
                }
            }
        }
        let k = self.clone();
        let p = proc.clone();
        let thread = std::thread::Builder::new()
            .name(format!("wlx-{pid}"))
            .stack_size(8 << 20)
            .spawn(move || k.run(store, start, p));
        if let Err(e) = thread {
            log::error!("pid {pid}: no thread: {e}");
            self.exited(&proc, 255);
            lock(&self.procs.table).procs.remove(&pid);
            return Err(Errno::Again);
        }
        Ok(pid)
    }

    fn run(self: Arc<Self>, mut store: Store<ProcCtx>, start: TypedFunc<(), ()>, proc: Arc<Proc>) {
        let result = if proc.killed() { None } else { Some(start.call(&mut store, ())) };
        // Close its pipe ends and files before anyone can see it exit.
        drop(store);
        let killed = 128 + proc.signal_number() as i32;
        let status = match result {
            Some(Ok(())) => 0,
            Some(Err(e)) => match e.downcast_ref::<I32Exit>() {
                Some(exit) => exit.0 & 0xff,
                None if proc.killed() => killed,
                None => {
                    log::warn!("pid {}: {e:?}", proc.pid);
                    128 + 6 // a trap is an abort
                }
            },
            None => killed,
        };
        self.exited(&proc, status);
    }

    fn exited(&self, proc: &Arc<Proc>, status: i32) {
        let pid = proc.pid;
        if proc.gfx {
            self.windows.process_exited(pid);
        }
        let mut hangup = None;
        let mut sighup = Vec::new();
        {
            let mut t = lock(&self.procs.table);
            let children: Vec<Pid> = t.procs.iter().filter(|(_, e)| e.ppid == pid).map(|(&p, _)| p).collect();
            for c in children {
                if let Some(e) = t.procs.get_mut(&c) {
                    if e.status.is_some() {
                        t.procs.remove(&c);
                    } else {
                        e.orphan = true;
                    }
                }
            }
            let mut host = false;
            let reap = match t.procs.get_mut(&pid) {
                Some(e) => {
                    host = e.ppid == 0;
                    e.status = Some(status);
                    e.orphan || host
                }
                None => false,
            };
            if reap {
                t.procs.remove(&pid);
            }
            if host {
                t.host_exits.push_back((pid, status));
                if t.host_exits.len() > HOST_EXITS_KEPT {
                    t.host_exits.pop_front();
                }
            }
            if let Some(tty) = &proc.ctty {
                let mut s = lock(&tty.st);
                s.procs = s.procs.saturating_sub(1);
                if s.fg == pid {
                    s.fg = s.leader;
                    s.set_raw(false);
                }
                if s.procs == 0 {
                    if !std::mem::replace(&mut s.hung_up, true) {
                        hangup = Some(tty.clone());
                    }
                } else if s.leader == pid {
                    // The session ends with its leader.
                    sighup = t
                        .procs
                        .values()
                        .filter(|e| e.status.is_none() && e.proc.ctty.as_ref().is_some_and(|c| Arc::ptr_eq(c, tty)))
                        .map(|e| e.proc.clone())
                        .collect();
                }
            }
            self.procs.cond.notify_all();
        }
        for p in sighup {
            self.signal(&p, SIGHUP);
        }
        if let Some(tty) = hangup {
            tty.sink.hangup();
        }
    }

    // ------------------------------------------------------------ signals and waiting

    /// Kill = flag + wake its blocked host call + epoch interrupt.
    pub fn signal(&self, p: &Proc, sig: u32) {
        if sig == 0 || sig > 64 || !p.take_signal(sig) {
            return;
        }
        if p.gfx {
            self.windows.wake(p.pid);
        }
        self.engine.increment_epoch();
    }

    /// `pid` and all its descendants.
    pub fn kill_tree(&self, pid: Pid, sig: u32) {
        let targets: Vec<Arc<Proc>> = {
            let t = lock(&self.procs.table);
            t.procs
                .iter()
                .filter(|&(&p, e)| e.status.is_none() && (p == pid || t.is_descendant(p, pid)))
                .map(|(_, e)| e.proc.clone())
                .collect()
        };
        for p in targets {
            self.signal(&p, sig);
        }
    }

    /// Every live process whose controlling terminal is `tty`.
    pub fn kill_on_tty(&self, tty: &Tty, sig: u32) {
        let targets: Vec<Arc<Proc>> = {
            let t = lock(&self.procs.table);
            t.procs
                .values()
                .filter(|e| e.status.is_none() && e.proc.ctty.as_ref().is_some_and(|c| std::ptr::eq(Arc::as_ptr(c), tty)))
                .map(|e| e.proc.clone())
                .collect()
        };
        for p in targets {
            self.signal(&p, sig);
        }
    }

    /// lnx_proc.wait for `proc`: reaps a zombie child.
    pub fn wait_child(&self, proc: &Proc, pid: Pid, nohang: bool) -> Result<(Pid, i32), Fail> {
        let _b = proc.block_on(self.procs.clone());
        let mut t = lock(&self.procs.table);
        loop {
            if proc.killed() {
                return Err(Fail::killed());
            }
            let mut any = false;
            let mut found = None;
            for (&p, e) in &t.procs {
                if e.ppid == proc.pid && !e.orphan && (pid == -1 || p == pid) {
                    any = true;
                    if let Some(s) = e.status {
                        found = Some((p, s));
                        break;
                    }
                }
            }
            if let Some((p, s)) = found {
                t.procs.remove(&p);
                return Ok((p, s));
            }
            if !any {
                return Err(Errno::Child.into());
            }
            if nohang {
                return Err(Errno::Again.into());
            }
            t = self.procs.cond.wait(t).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn wait_exit(&self, pid: Pid, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        let mut t = lock(&self.procs.table);
        loop {
            if let Some(&(_, s)) = t.host_exits.iter().find(|(p, _)| *p == pid) {
                return Some(s);
            }
            if let Some(s) = t.procs.get(&pid)?.status {
                return Some(s);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            t = self.procs.cond.wait_timeout(t, deadline - now).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    pub fn set_foreground(&self, me: &Proc, pid: Pid) -> Result<(), Errno> {
        let tty = me.ctty.as_ref().ok_or(Errno::Notty)?;
        let target = if pid == 0 { me.pid } else { pid };
        let t = lock(&self.procs.table);
        let e = t.procs.get(&target).ok_or(Errno::Badf)?;
        if target != me.pid && !t.is_descendant(target, me.pid) {
            return Err(Errno::Perm);
        }
        let mut s = lock(&tty.st);
        if e.status.is_some() {
            // Already exited: as if it exited while in the foreground.
            s.fg = s.leader;
            s.set_raw(false);
        } else {
            s.fg = target;
        }
        Ok(())
    }

    pub fn processes(&self) -> Vec<ProcInfo> {
        let t = lock(&self.procs.table);
        t.procs
            .iter()
            .map(|(&pid, e)| ProcInfo {
                pid,
                ppid: e.ppid,
                name: e.name.clone(),
                state: if e.status.is_some() { ProcState::Zombie } else { ProcState::Running },
            })
            .collect()
    }
}
