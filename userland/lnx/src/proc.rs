//! Process control (`lnx_proc`): spawn, wait, kill, pipes, process list.

use crate::Errno;
use crate::sys::{self, RawStdio};

pub type Pid = i32;

pub const SIGHUP: u32 = 1;
pub const SIGINT: u32 = 2;
pub const SIGKILL: u32 = 9;
pub const SIGTERM: u32 = 15;

/// Flags for [`Stdio::File`].
pub const FILE_READ: u32 = 1;
pub const FILE_WRITE: u32 = 2;
pub const FILE_CREATE: u32 = 4;
pub const FILE_TRUNC: u32 = 8;
pub const FILE_APPEND: u32 = 16;

/// One stdio slot of a child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stdio {
    /// Same stream as the parent's slot.
    Inherit,
    /// /dev/null.
    Null,
    /// A pipe end from [`pipe`] (raw handle; the child gets its own reference).
    Handle(u32),
    /// Open `path` (relative to the child's cwd) with `FILE_*` flags.
    File { path: String, flags: u32 },
}

impl Stdio {
    fn raw(&self) -> RawStdio {
        match self {
            Stdio::Inherit => RawStdio { kind: 0, ..Default::default() },
            Stdio::Handle(h) => RawStdio { kind: 1, handle: *h, ..Default::default() },
            Stdio::Null => RawStdio { kind: 2, ..Default::default() },
            Stdio::File { path, flags } => RawStdio {
                kind: 3,
                path_ptr: path.as_ptr() as usize as u32,
                path_len: path.len() as u32,
                flags: *flags,
                ..Default::default()
            },
        }
    }
}

/// NUL-terminated strings back to back. Strings containing NUL are invalid.
fn nul_list<S: AsRef<str>>(items: &[S]) -> Result<Vec<u8>, Errno> {
    let mut buf = Vec::new();
    for s in items {
        let s = s.as_ref().as_bytes();
        if s.contains(&0) {
            return Err(Errno::INVAL);
        }
        buf.extend_from_slice(s);
        buf.push(0);
    }
    Ok(buf)
}

/// Start the module at `path` with `argv` (argv[0] included), `env`
/// ("KEY=VALUE" strings), working directory `cwd` and stdin/stdout/stderr.
pub fn spawn<A: AsRef<str>, E: AsRef<str>>(
    path: &str,
    argv: &[A],
    env: &[E],
    cwd: &str,
    stdio: &[Stdio; 3],
) -> Result<Pid, Errno> {
    let argv_buf = nul_list(argv)?;
    let env_buf = nul_list(env)?;
    let raw = [stdio[0].raw(), stdio[1].raw(), stdio[2].raw()];
    let mut pid = 0;
    // SAFETY: every pointer/length pair covers a live buffer for the call.
    let rc = unsafe {
        sys::proc::spawn(
            path.as_ptr(), path.len() as u32,
            argv_buf.as_ptr(), argv_buf.len() as u32, argv.len() as u32,
            env_buf.as_ptr(), env_buf.len() as u32, env.len() as u32,
            cwd.as_ptr(), cwd.len() as u32,
            raw.as_ptr(),
            &mut pid,
        )
    };
    Errno::check(rc).map(|()| pid)
}

/// Wait for child `pid` (-1 = any). Returns (pid, status); status is the exit
/// code or 128 + signal. With `nohang`, `Err(Errno::AGAIN)` while it runs.
pub fn wait(pid: Pid, nohang: bool) -> Result<(Pid, i32), Errno> {
    let (mut got, mut status) = (0, 0);
    // SAFETY: out-pointers to locals.
    let rc = unsafe { sys::proc::wait(pid, nohang as u32, &mut got, &mut status) };
    Errno::check(rc).map(|()| (got, status))
}

/// Terminate a descendant process (exit status becomes 128 + `sig`).
pub fn kill(pid: Pid, sig: u32) -> Result<(), Errno> {
    // SAFETY: plain values.
    Errno::check(unsafe { sys::proc::kill(pid, sig) })
}

pub fn getpid() -> Pid {
    // SAFETY: no arguments.
    unsafe { sys::proc::getpid() }
}

/// An owned pipe end; closed on drop.
#[derive(Debug)]
pub struct Handle(u32);

impl Handle {
    /// The raw handle, e.g. for [`Stdio::Handle`].
    pub fn raw(&self) -> u32 {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: plain value.
        unsafe { sys::proc::handle_close(self.0) };
    }
}

impl std::io::Read for Handle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut n = 0;
        // SAFETY: buf is a live, writable buffer of buf.len() bytes.
        let rc = unsafe { sys::proc::handle_read(self.0, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        Errno::check(rc)?;
        Ok(n as usize)
    }
}

impl std::io::Write for Handle {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut n = 0;
        // SAFETY: buf is a live buffer of buf.len() bytes.
        let rc = unsafe { sys::proc::handle_write(self.0, buf.as_ptr(), buf.len() as u32, &mut n) };
        Errno::check(rc)?;
        Ok(n as usize)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Create a pipe: (read end, write end).
pub fn pipe() -> Result<(Handle, Handle), Errno> {
    let mut h = [0u32; 2];
    // SAFETY: out-pointer to a 2-element array.
    Errno::check(unsafe { sys::proc::pipe(h.as_mut_ptr()) })?;
    Ok((Handle(h[0]), Handle(h[1])))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: Pid,
    pub ppid: Pid,
    /// 'R' running, 'Z' exited but not yet waited for.
    pub state: char,
    pub name: String,
}

/// Processes visible to the caller.
pub fn list() -> Result<Vec<ProcInfo>, Errno> {
    let mut buf = vec![0u8; 4096];
    loop {
        let mut len = 0;
        // SAFETY: buf is a live, writable buffer of buf.len() bytes.
        let rc = unsafe { sys::proc::proc_list(buf.as_mut_ptr(), buf.len() as u32, &mut len) };
        if rc == Errno::INVAL.0 && len as usize > buf.len() {
            buf.resize(len as usize, 0);
            continue;
        }
        Errno::check(rc)?;
        buf.truncate((len as usize).min(buf.len()));
        return Ok(parse_list(&String::from_utf8_lossy(&buf)));
    }
}

/// Parses "<pid> <ppid> <state> <name>\n" lines; malformed lines are skipped.
pub fn parse_list(text: &str) -> Vec<ProcInfo> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.splitn(4, ' ');
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let state = it.next()?.chars().next()?;
            let name = it.next().unwrap_or("").to_string();
            Some(ProcInfo { pid, ppid, state, name })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_list() {
        let l = parse_list("1 0 R sh\n7 1 Z cat file.txt\nbad line\n");
        assert_eq!(l.len(), 2);
        assert_eq!(l[1], ProcInfo { pid: 7, ppid: 1, state: 'Z', name: "cat file.txt".into() });
    }

    #[test]
    fn nul_lists() {
        assert_eq!(nul_list(&["ls", "-l"]).unwrap(), b"ls\0-l\0");
        assert_eq!(nul_list(&["a\0b"]), Err(Errno::INVAL));
    }

    #[test]
    fn host_stubs_fail_cleanly() {
        let r = spawn("/bin/ls", &["ls"], &["A=1"], "/", &[Stdio::Inherit, Stdio::Null, Stdio::Inherit]);
        assert_eq!(r, Err(Errno::NOSYS));
        assert_eq!(wait(-1, false), Err(Errno::CHILD));
    }
}
