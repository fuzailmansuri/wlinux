//! Guest paths and the rootfs.
//!
//! Host paths are only ever built from the rootfs plus guest components that
//! contain no "..", and host-side opens walk one component at a time with
//! O_NOFOLLOW, so a guest-made symlink can never lead outside the rootfs.

use rustix::fs::{CWD, Mode, OFlags, openat};
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use wlx_api::Errno;

const MAX_SYMLINKS: usize = 40;

/// "/a/./b//c/.." → "/a/b". ".." stops at "/".
pub(crate) fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    format!("/{}", out.join("/"))
}

/// `path` made absolute against `cwd`, normalized.
pub(crate) fn absolute(cwd: &str, path: &str) -> String {
    if path.starts_with('/') { normalize(path) } else { normalize(&format!("{cwd}/{path}")) }
}

/// Whether the normalized `path` is `dir` or lies below it.
pub(crate) fn is_under(path: &str, dir: &str) -> bool {
    dir == "/"
        || path == dir
        || (path.starts_with(dir) && path.as_bytes().get(dir.len()) == Some(&b'/'))
}

pub(crate) fn host_path(rootfs: &Path, guest: &str) -> PathBuf {
    rootfs.join(guest.trim_start_matches('/'))
}

fn is_missing(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// Resolves every symlink in the absolute guest path `path`. Link targets are
/// guest paths: absolute ones restart at the rootfs root and ".." stops there,
/// so the result always names something inside the rootfs. With
/// `missing_leaf_ok`, a missing last component is accepted (for O_CREAT).
pub(crate) fn resolve(rootfs: &Path, path: &str, missing_leaf_ok: bool) -> Result<String, Errno> {
    if path.contains('\0') {
        return Err(Errno::Inval);
    }
    let mut todo: VecDeque<String> = path.split('/').map(str::to_owned).collect();
    let mut done: Vec<String> = Vec::new();
    let mut links = 0;
    while let Some(c) = todo.pop_front() {
        match c.as_str() {
            "" | "." => continue,
            ".." => {
                done.pop();
                continue;
            }
            _ => {}
        }
        let mut host = rootfs.to_path_buf();
        host.extend(&done);
        host.push(&c);
        match std::fs::symlink_metadata(&host) {
            Ok(m) if m.file_type().is_symlink() => {
                links += 1;
                if links > MAX_SYMLINKS {
                    return Err(Errno::Inval);
                }
                let target = std::fs::read_link(&host).map_err(|_| Errno::Io)?;
                let target = target.to_str().ok_or(Errno::Inval)?;
                if target.starts_with('/') {
                    done.clear();
                }
                for part in target.split('/').rev() {
                    todo.push_front(part.to_owned());
                }
            }
            Ok(_) => done.push(c),
            Err(e) if is_missing(&e) => {
                if missing_leaf_ok && todo.iter().all(|t| t.is_empty()) {
                    done.push(c);
                } else {
                    return Err(Errno::Noent);
                }
            }
            Err(_) => return Err(Errno::Io),
        }
    }
    Ok(format!("/{}", done.join("/")))
}

/// Opens the resolved guest path `path` below `rootfs`, one component at a
/// time with O_NOFOLLOW: a symlink swapped in after `resolve` makes the open
/// fail (ELOOP/ENOTDIR) instead of escaping.
pub(crate) fn open(rootfs: &Path, path: &str, flags: OFlags) -> io::Result<File> {
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir = openat(CWD, rootfs, dir_flags, Mode::empty())?;
    let parts: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
    let Some((leaf, parents)) = parts.split_last() else {
        return Ok(File::from(dir));
    };
    for p in parents {
        dir = openat(&dir, *p, dir_flags | OFlags::NOFOLLOW, Mode::empty())?;
    }
    let mode = Mode::from_bits_truncate(0o644);
    Ok(File::from(openat(&dir, *leaf, flags | OFlags::NOFOLLOW | OFlags::CLOEXEC, mode)?))
}

pub(crate) fn io_errno(e: io::Error) -> Errno {
    if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
        // A symlink appeared after resolution: someone is racing us.
        return Errno::Notcapable;
    }
    match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Errno::Noent,
        io::ErrorKind::PermissionDenied => Errno::Perm,
        io::ErrorKind::IsADirectory => Errno::Inval,
        _ => Errno::Io,
    }
}

/// Creates the standard directories and empties /tmp.
pub(crate) fn setup_rootfs(rootfs: &Path) -> io::Result<()> {
    for d in ["bin", "etc/apps", "home/user", "tmp"] {
        std::fs::create_dir_all(rootfs.join(d))?;
    }
    for e in std::fs::read_dir(rootfs.join("tmp"))? {
        let e = e?;
        // DirEntry::file_type does not follow symlinks, and neither does remove_dir_all.
        if e.file_type()?.is_dir() {
            std::fs::remove_dir_all(e.path())?;
        } else {
            std::fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

/// Write to a temporary name, then rename: readers never see half a file.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(normalize("/a/./b//c/.."), "/a/b");
        assert_eq!(normalize("/../../etc"), "/etc");
        assert_eq!(normalize("/"), "/");
        assert_eq!(absolute("/home/user", "../../etc/x"), "/etc/x");
        assert_eq!(absolute("/home/user", "/tmp/"), "/tmp");
        assert!(is_under("/home/user/x", "/home/user"));
        assert!(is_under("/home/user", "/home/user"));
        assert!(!is_under("/home/username", "/home/user"));
        assert!(is_under("/etc", "/"));
    }
}
