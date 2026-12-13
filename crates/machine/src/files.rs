// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! The folder that Linux shares with the phone: a small 9P2000.L server, which
//! Linux mounts over its network cable ([`crate::gateway`]). It runs outside the
//! sandbox and treats each message as hostile. Linux gets this one folder: every
//! path is opened from it one name at a time, never through a link.
//!
//! Everything belongs to Linux's first user. Linux cannot make links here, nor
//! take the owner's right to read and write (the app could not open the file),
//! nor use the phone's last free space.

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, RawMode, Stat, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT};
use rustix::fs::{fchmod, fstat, fstatvfs, ftruncate, mkdirat, open, openat, readlinkat, renameat, statat, unlinkat, utimensat};
use rustix::io::Errno;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

/// Where Linux finds it, at the router's address.
pub(crate) const PORT: u16 = 564;

/// The largest message: 128 KiB of data and a header.
const MAX_MESSAGE: usize = (128 << 10) + 24;
const MAX_SESSIONS: usize = 4;
const MAX_FIDS: usize = 1 << 16;
const MAX_OPEN: usize = 256;
const MAX_PATH: usize = 4000;
/// What Linux leaves free on the phone.
const KEEP_FREE: u64 = 512 << 20;
/// Alpine's first user and group.
const OWNER: u32 = 1000;

type Result<T> = std::result::Result<T, Errno>;

/// The shared folder, for any number of mounts up to a limit.
#[derive(Clone)]
pub(crate) struct Folder(Arc<Path>);

impl Folder {
    pub(crate) fn new(path: &Path) -> Folder {
        Folder(path.into())
    }

    /// Serves a new connection on a thread of its own. Returns the other end.
    pub(crate) fn connect(&self) -> io::Result<TcpStream> {
        // One is the gateway's, one this connection's.
        if Arc::strong_count(&self.0) > MAX_SESSIONS + 1 {
            return Err(ErrorKind::QuotaExceeded.into());
        }
        let folder = self.clone();
        let root = open(&*self.0, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        let (ours, theirs) = UnixStream::pair()?;
        std::thread::Builder::new().name("linux-files".into()).stack_size(256 << 10).spawn(move || {
            let _folder = folder;
            // It ends when Linux hangs up or breaks the protocol.
            let _ = Session::new(root).serve(ours);
        })?;
        // The gateway only reads, writes and shuts down, which is the same for
        // every stream socket.
        Ok(OwnedFd::from(theirs).into())
    }
}

/// What a number of Linux's stands for: a path from the folder, without links,
/// and what is open there.
struct Fid {
    path: Vec<u8>,
    open: Open,
}

enum Open {
    No,
    /// With a share of [`Session::open`], which counts them.
    File(File, #[allow(dead_code)] Arc<()>),
    Dir(Vec<Entry>),
}

struct Entry {
    ino: u64,
    kind: FileType,
    name: Vec<u8>,
}

struct Session {
    root: OwnedFd,
    fids: HashMap<u32, Fid>,
    open: Arc<()>,
    max_message: usize,
}

/// The rest of a message.
struct Args<'a>(&'a [u8]);

impl<'a> Args<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, rest) = self.0.split_at_checked(n).ok_or(Errno::PROTO)?;
        self.0 = rest;
        Ok(a)
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<&'a [u8]> {
        let n = self.u16()?;
        self.take(n.into())
    }
    /// A file's name in its folder, and nothing else.
    fn name(&mut self) -> Result<&'a [u8]> {
        match self.string()? {
            b"" | b"." | b".." => Err(Errno::INVAL),
            name if name.iter().any(|&b| b == b'/' || b == 0) => Err(Errno::INVAL),
            name => Ok(name),
        }
    }
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    out.extend((s.len() as u16).to_le_bytes());
    out.extend(s);
}

/// The identity of a file: a type byte, a version (not kept), its number.
fn put_qid(out: &mut Vec<u8>, kind: FileType, ino: u64) {
    out.push(match kind {
        FileType::Directory => 0x80,
        FileType::Symlink => 0x02,
        _ => 0,
    });
    out.extend([0; 4]);
    out.extend(ino.to_le_bytes());
}

fn put_stat_qid(out: &mut Vec<u8>, s: &Stat) {
    put_qid(out, kind(s), s.st_ino as u64);
}

fn kind(s: &Stat) -> FileType {
    FileType::from_raw_mode(s.st_mode as RawMode)
}

/// The phone's side must always be able to read and change a file.
fn mode(linux: u32, dir: bool) -> Mode {
    Mode::from_raw_mode((linux & 0o777 | if dir { 0o700 } else { 0o600 }) as RawMode)
}

fn join(dir: &[u8], name: &[u8]) -> Result<Vec<u8>> {
    if dir.len() + 1 + name.len() > MAX_PATH {
        return Err(Errno::NAMETOOLONG);
    }
    Ok(if dir.is_empty() { name.to_vec() } else { [dir, b"/", name].concat() })
}

impl Session {
    fn new(root: OwnedFd) -> Session {
        Session { root, fids: HashMap::new(), open: Arc::new(()), max_message: MAX_MESSAGE }
    }

    fn serve(mut self, mut linux: UnixStream) -> io::Result<()> {
        let mut message = Vec::new();
        loop {
            let mut size = [0; 4];
            linux.read_exact(&mut size)?;
            let size = u32::from_le_bytes(size) as usize;
            if !(7..=self.max_message).contains(&size) {
                return Err(ErrorKind::InvalidData.into());
            }
            message.resize(size - 4, 0);
            linux.read_exact(&mut message)?;
            linux.write_all(&self.answer(&message))?;
        }
    }

    /// `message` and the answer: a type, a tag (u16) and the rest. The answer
    /// has its size in front.
    fn answer(&mut self, message: &[u8]) -> Vec<u8> {
        let mut out = vec![0; 7];
        out[5..7].copy_from_slice(&message[1..3]);
        out[4] = match self.handle(message[0], Args(&message[3..]), &mut out) {
            Ok(()) => message[0] + 1,
            Err(e) => {
                out.truncate(7);
                out.extend(e.raw_os_error().to_le_bytes());
                7 // Rlerror
            }
        };
        let size = out.len() as u32;
        out[..4].copy_from_slice(&size.to_le_bytes());
        out
    }

    fn fid(&self, fid: u32) -> Result<&Fid> {
        self.fids.get(&fid).ok_or(Errno::BADF)
    }

    fn file(&self, fid: u32) -> Result<&File> {
        match &self.fid(fid)?.open {
            Open::File(file, _) => Ok(file),
            Open::Dir(_) => Err(Errno::ISDIR),
            Open::No => Err(Errno::BADF),
        }
    }

    fn add(&mut self, fid: u32, path: Vec<u8>) -> Result<()> {
        if self.fids.contains_key(&fid) {
            return Err(Errno::BADF);
        }
        if self.fids.len() >= MAX_FIDS {
            return Err(Errno::NFILE);
        }
        self.fids.insert(fid, Fid { path, open: Open::No });
        Ok(())
    }

    /// The folder at `path`. No part of the path may be a link, so it cannot
    /// lead out of the shared folder.
    fn dir(&self, path: &[u8]) -> Result<OwnedFd> {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut dir = openat(&self.root, ".", flags, Mode::empty())?;
        for name in path.split(|&b| b == b'/').filter(|n| !n.is_empty()) {
            dir = openat(&dir, name, flags, Mode::empty())?;
        }
        Ok(dir)
    }

    /// The folder that has `path`, and the name there.
    fn parent<'p>(&self, path: &'p [u8]) -> Result<(OwnedFd, &'p [u8])> {
        match path.iter().rposition(|&b| b == b'/') {
            Some(at) => Ok((self.dir(&path[..at])?, &path[at + 1..])),
            None => Ok((self.dir(b"")?, if path.is_empty() { b"." } else { path })),
        }
    }

    fn stat(&self, path: &[u8]) -> Result<Stat> {
        let (dir, name) = self.parent(path)?;
        statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)
    }

    fn open_at(&self, path: &[u8], flags: OFlags, mode: Mode) -> Result<File> {
        let (dir, name) = self.parent(path)?;
        // Not waiting: whatever is there, the server must go on.
        Ok(openat(&dir, name, flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, mode)?.into())
    }

    /// The flags of an open in Linux's numbers, which are the same on arm64
    /// and x86-64 for these.
    fn open_flags(&self, linux: u32) -> Result<OFlags> {
        if Arc::strong_count(&self.open) > MAX_OPEN {
            return Err(Errno::MFILE);
        }
        let mut flags = match linux & 3 {
            0 => OFlags::RDONLY,
            1 => OFlags::WRONLY,
            2 => OFlags::RDWR,
            _ => return Err(Errno::INVAL),
        };
        flags.set(OFlags::EXCL, linux & 0o200 != 0);
        flags.set(OFlags::TRUNC, linux & 0o1000 != 0);
        Ok(flags)
    }

    /// Fails when the phone is nearly full.
    fn room(&self) -> Result<()> {
        let s = fstatvfs(&self.root)?;
        if s.f_bavail * s.f_frsize < KEEP_FREE { Err(Errno::NOSPC) } else { Ok(()) }
    }

    fn list(&self, path: &[u8]) -> Result<Vec<Entry>> {
        let dir = self.open_at(path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty())?;
        let mut entries = Vec::new();
        for e in Dir::read_from(&dir)? {
            let e = e?;
            entries.push(Entry { ino: e.ino(), kind: e.file_type(), name: e.file_name().to_bytes().to_vec() });
        }
        Ok(entries)
    }

    fn handle(&mut self, message: u8, mut a: Args, out: &mut Vec<u8>) -> Result<()> {
        match message {
            // Tversion: a new start
            100 => {
                let (size, version) = (a.u32()? as usize, a.string()?);
                if size < 4096 {
                    return Err(Errno::INVAL);
                }
                self.fids.clear();
                self.max_message = size.min(MAX_MESSAGE);
                out.extend((self.max_message as u32).to_le_bytes());
                put_string(out, if version == b"9P2000.L" { version } else { b"unknown" });
            }
            // Tattach
            104 => {
                let fid = a.u32()?;
                let root = self.stat(b"")?;
                self.add(fid, Vec::new())?;
                put_stat_qid(out, &root);
            }
            // Tflush: each message is answered before the next is read
            108 => {}
            // Twalk
            110 => {
                let (fid, new, count) = (a.u32()?, a.u32()?, a.u16()?);
                let mut path = self.fid(fid)?.path.clone();
                let (count_at, mut found) = (out.len(), 0u16);
                out.extend([0; 2]);
                for _ in 0..count {
                    let mut up = Args(a.0);
                    let step = if up.string()? == b".." {
                        a = up;
                        let end = path.iter().rposition(|&b| b == b'/').unwrap_or(0);
                        Ok(path[..end].to_vec())
                    } else {
                        join(&path, a.name()?)
                    };
                    match step.and_then(|p| Ok((self.stat(&p)?, p))) {
                        Ok((s, p)) => {
                            put_stat_qid(out, &s);
                            path = p;
                            found += 1;
                        }
                        // Linux learns how far it got.
                        Err(_) if found > 0 => break,
                        Err(e) => return Err(e),
                    }
                }
                if found == count {
                    if new == fid {
                        self.fids.remove(&fid);
                    }
                    self.add(new, path)?;
                }
                out[count_at..count_at + 2].copy_from_slice(&found.to_le_bytes());
            }
            // Tclunk
            120 => drop(self.fids.remove(&a.u32()?).ok_or(Errno::BADF)?),
            // Tgetattr
            24 => {
                let f = self.fid(a.u32()?)?;
                let s = match &f.open {
                    Open::File(file, _) => fstat(file)?,
                    _ => self.stat(&f.path)?,
                };
                out.extend(0x7ffu64.to_le_bytes()); // everything up to the blocks
                put_stat_qid(out, &s);
                out.extend((s.st_mode as u32 & 0o170_777).to_le_bytes());
                out.extend([OWNER, OWNER].map(u32::to_le_bytes).concat());
                let times = [
                    (s.st_atime as u64, s.st_atime_nsec as u64),
                    (s.st_mtime as u64, s.st_mtime_nsec as u64),
                    (s.st_ctime as u64, s.st_ctime_nsec as u64),
                ];
                let numbers = [s.st_nlink as u64, 0, s.st_size as u64, s.st_blksize as u64, s.st_blocks as u64];
                let times = times.iter().flat_map(|&(s, ns)| [s, ns]);
                // Then the time of birth, generation and data version: not known.
                for n in numbers.into_iter().chain(times).chain([0; 4]) {
                    out.extend(n.to_le_bytes());
                }
            }
            // Tsetattr
            26 => {
                let (fid, valid, new_mode) = (a.u32()?, a.u32()?, a.u32()?);
                let (uid, gid, size) = (a.u32()?, a.u32()?, a.u64()?);
                let times = [a.u64()?, a.u64()?, a.u64()?, a.u64()?];
                let f = self.fid(fid)?;
                if (valid & 2 != 0 && uid != OWNER) || (valid & 4 != 0 && gid != OWNER) {
                    return Err(Errno::PERM);
                }
                let file = |flags| match &f.open {
                    Open::File(file, _) => file.try_clone().map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO)),
                    _ => self.open_at(&f.path, flags, Mode::empty()),
                };
                if valid & 1 != 0 {
                    let opened = file(OFlags::RDONLY)?;
                    fchmod(&opened, mode(new_mode, kind(&fstat(&opened)?) == FileType::Directory))?;
                }
                if valid & 8 != 0 {
                    self.room().or_else(|e| if size == 0 { Ok(()) } else { Err(e) })?;
                    ftruncate(file(OFlags::WRONLY)?, size)?;
                }
                if valid & 0x30 != 0 {
                    let time = |set: u32, given: u32, at: usize| Timespec {
                        tv_sec: times[at] as _,
                        tv_nsec: match (valid & set != 0, valid & given != 0) {
                            (false, _) => UTIME_OMIT as _,
                            (_, false) => UTIME_NOW as _,
                            _ => (times[at + 1] % 1_000_000_000) as _,
                        },
                    };
                    let (dir, name) = self.parent(&f.path)?;
                    let times =
                        Timestamps { last_access: time(0x10, 0x80, 0), last_modification: time(0x20, 0x100, 2) };
                    utimensat(&dir, name, &times, AtFlags::SYMLINK_NOFOLLOW)?;
                }
            }
            // Tlopen
            12 => {
                let (fid, flags) = (a.u32()?, a.u32()?);
                let path = &self.fid(fid)?.path;
                let s = self.stat(path)?;
                let open = if kind(&s) == FileType::Directory {
                    Open::Dir(self.list(path)?)
                } else {
                    let flags = self.open_flags(flags)? - OFlags::EXCL;
                    Open::File(self.open_at(path, flags, Mode::empty())?, self.open.clone())
                };
                self.fids.get_mut(&fid).ok_or(Errno::BADF)?.open = open;
                put_stat_qid(out, &s);
                out.extend([0; 4]); // any size of reads and writes
            }
            // Tlcreate: the folder's number becomes the new file's
            14 => {
                let (fid, name, flags, new_mode) = (a.u32()?, a.name()?, a.u32()?, a.u32()?);
                self.room()?;
                let path = join(&self.fid(fid)?.path, name)?;
                let file = self.open_at(&path, self.open_flags(flags)? | OFlags::CREATE, mode(new_mode, false))?;
                put_stat_qid(out, &fstat(&file)?);
                out.extend([0; 4]);
                self.fids.insert(fid, Fid { path, open: Open::File(file, self.open.clone()) });
            }
            // Tmkdir
            72 => {
                let (fid, name, new_mode) = (a.u32()?, a.name()?, a.u32()?);
                self.room()?;
                let path = join(&self.fid(fid)?.path, name)?;
                let (dir, name) = self.parent(&path)?;
                mkdirat(&dir, name, mode(new_mode, true))?;
                put_stat_qid(out, &self.stat(&path)?);
            }
            // Treaddir
            40 => {
                let (fid, offset, count) = (a.u32()?, a.u64()? as usize, a.u32()? as usize);
                if offset == 0 {
                    // Read again from the start: what is there now.
                    let entries = self.list(&self.fid(fid)?.path)?;
                    self.fids.get_mut(&fid).ok_or(Errno::BADF)?.open = Open::Dir(entries);
                }
                let Open::Dir(entries) = &self.fid(fid)?.open else { return Err(Errno::NOTDIR) };
                let end = out.len() + 4 + count.min(self.max_message - 11);
                let count_at = out.len();
                out.extend([0; 4]);
                for (i, e) in entries.iter().enumerate().skip(offset) {
                    if out.len() + 24 + e.name.len() > end {
                        break;
                    }
                    put_qid(out, e.kind, e.ino);
                    out.extend((i as u64 + 1).to_le_bytes());
                    out.push(match e.kind {
                        FileType::Directory => 4,
                        FileType::RegularFile => 8,
                        FileType::Symlink => 10,
                        _ => 0,
                    });
                    put_string(out, &e.name);
                }
                let n = (out.len() - count_at - 4) as u32;
                out[count_at..count_at + 4].copy_from_slice(&n.to_le_bytes());
            }
            // Tread
            116 => {
                let (fid, offset, count) = (a.u32()?, a.u64()?, a.u32()? as usize);
                let start = out.len() + 4;
                out.resize(start + count.min(self.max_message - 11), 0);
                let n = self.file(fid)?.read_at(&mut out[start..], offset);
                let n = n.map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
                out.truncate(start + n);
                out[start - 4..start].copy_from_slice(&(n as u32).to_le_bytes());
            }
            // Twrite
            118 => {
                let (fid, offset, count) = (a.u32()?, a.u64()?, a.u32()?);
                let data = a.take(count as usize)?;
                self.room()?;
                let n = self.file(fid)?.write_at(data, offset);
                let n = n.map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
                out.extend((n as u32).to_le_bytes());
            }
            // Tfsync
            50 => {
                if let Open::File(file, _) = &self.fid(a.u32()?)?.open {
                    file.sync_all().map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
                }
            }
            // Trenameat
            74 => {
                let (from, old, to, new) = (a.u32()?, a.name()?, a.u32()?, a.name()?);
                let from = join(&self.fid(from)?.path, old)?;
                let to = join(&self.fid(to)?.path, new)?;
                let ((from_dir, _), (to_dir, _)) = (self.parent(&from)?, self.parent(&to)?);
                renameat(&from_dir, old, &to_dir, new)?;
                // Numbers for what was moved, and for everything in it, move too.
                for f in self.fids.values_mut() {
                    if let Some(rest) = f.path.strip_prefix(&from[..])
                        && (rest.is_empty() || rest[0] == b'/')
                    {
                        f.path = [&to[..], rest].concat();
                    }
                }
            }
            // Tunlinkat
            76 => {
                let (fid, name, flags) = (a.u32()?, a.name()?, a.u32()?);
                let dir = self.dir(&self.fid(fid)?.path)?;
                unlinkat(&dir, name, if flags & 0x200 != 0 { AtFlags::REMOVEDIR } else { AtFlags::empty() })?;
            }
            // Treadlink: Linux follows it itself, among its own files
            22 => {
                let (dir, name) = self.parent(&self.fid(a.u32()?)?.path)?;
                put_string(out, readlinkat(&dir, name, Vec::new())?.to_bytes());
            }
            // Tstatfs
            8 => {
                let s = fstatvfs(&self.root)?;
                let keep = KEEP_FREE / s.f_frsize.max(1);
                out.extend([0x0102_1997, s.f_frsize as u32].map(u32::to_le_bytes).concat());
                let free = [s.f_bfree, s.f_bavail].map(|n| n.saturating_sub(keep));
                for n in [s.f_blocks, free[0], free[1], s.f_files, s.f_ffree, 0] {
                    out.extend(n.to_le_bytes());
                }
                out.extend(255u32.to_le_bytes());
            }
            // Tlock: Linux has taken it among its own programs, the only ones
            52 => out.push(0),
            // Tgetlock: the same, so nobody else has it
            54 => {
                a.take(5)?;
                let (range, pid, id) = (a.take(16)?, a.take(4)?, a.string()?);
                out.push(2);
                out.extend([range, pid].concat());
                put_string(out, id);
            }
            // Links, devices, extended attributes and what Linux has a newer
            // message for.
            _ => return Err(Errno::OPNOTSUPP),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A shared folder with a secret beside it, and number 1 for the folder.
    struct Setup(std::path::PathBuf, Session);

    impl Setup {
        fn new(test: &str) -> Setup {
            let dir = std::env::temp_dir().join(format!("wlx-files-{test}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("shared/sub")).unwrap();
            std::fs::write(dir.join("secret"), "secret").unwrap();
            std::fs::write(dir.join("shared/sub/file"), "inside").unwrap();
            let root = open(&dir.join("shared"), OFlags::PATH | OFlags::DIRECTORY, Mode::empty()).unwrap();
            let mut s = Setup(dir, Session::new(root));
            s.ok(104, &[&1u32.to_le_bytes(), &[0; 12]]);
            s
        }

        /// The answer's type and the rest of it.
        fn ask(&mut self, message: u8, parts: &[&[u8]]) -> (u8, Vec<u8>) {
            let answer = self.1.answer(&[&[message, 9, 9], &parts.concat()[..]].concat());
            assert_eq!(answer.len(), u32::from_le_bytes(answer[..4].try_into().unwrap()) as usize);
            assert_eq!(answer[5..7], [9, 9]);
            (answer[4], answer[7..].to_vec())
        }

        fn ok(&mut self, message: u8, parts: &[&[u8]]) -> Vec<u8> {
            let (kind, rest) = self.ask(message, parts);
            assert_eq!(kind, message + 1, "{rest:?}");
            rest
        }

        fn error(&mut self, message: u8, parts: &[&[u8]]) -> Errno {
            let (kind, rest) = self.ask(message, parts);
            assert_eq!(kind, 7, "{rest:?}");
            Errno::from_raw_os_error(i32::from_le_bytes(rest.try_into().unwrap()))
        }

        /// Walks from number 1 to `new`. How many names were found.
        fn walk(&mut self, new: u32, names: &[&str]) -> u16 {
            let mut m = [1u32.to_le_bytes(), new.to_le_bytes()].concat();
            m.extend((names.len() as u16).to_le_bytes());
            names.iter().for_each(|n| put_string(&mut m, n.as_bytes()));
            match self.ask(110, &[&m]) {
                (111, rest) => u16::from_le_bytes([rest[0], rest[1]]),
                _ => 0,
            }
        }

        fn read(&mut self, fid: u32) -> Vec<u8> {
            self.ok(12, &[&fid.to_le_bytes(), &[0; 4]]);
            self.ok(116, &[&fid.to_le_bytes(), &[0; 8], &100u32.to_le_bytes()])[4..].to_vec()
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn string(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        put_string(&mut out, s.as_bytes());
        out
    }

    #[test]
    fn nothing_outside_the_folder_can_be_reached() {
        let mut s = Setup::new("outside");
        assert_eq!(s.walk(2, &["sub", "file"]), 2);
        assert_eq!(s.read(2), b"inside");

        // ".." stops at the folder, and a name is never a path.
        assert_eq!(s.walk(3, &["..", "..", "secret"]), 2);
        assert_eq!(s.walk(3, &["sub", "..", "..", "secret"]), 3);
        for name in ["../secret", "/etc/passwd", "sub/file", ".", "", "a\0b"] {
            assert_eq!(s.walk(3, &[name]), 0, "{name:?}");
        }
        for message in [14, 72] {
            let e = s.error(message, &[&1u32.to_le_bytes(), &string("../new"), &[0; 12]]);
            assert_eq!(e, Errno::INVAL);
        }
        let one = 1u32.to_le_bytes();
        assert_eq!(s.error(74, &[&one, &string("sub"), &one, &string("../sub")]), Errno::INVAL);
        assert_eq!(s.error(76, &[&one, &string("../secret"), &[0; 4]]), Errno::INVAL);

        // Links are shown but never followed, at the end or on the way.
        symlink("../secret", s.0.join("shared/file-link")).unwrap();
        symlink("..", s.0.join("shared/dir-link")).unwrap();
        assert_eq!(s.walk(4, &["file-link"]), 1);
        assert_eq!(s.error(12, &[&4u32.to_le_bytes(), &[0; 4]]), Errno::LOOP);
        assert_eq!(s.walk(5, &["dir-link", "secret"]), 1);
        assert_eq!(s.walk(5, &["dir-link"]), 1);
        assert_eq!(s.error(14, &[&5u32.to_le_bytes(), &string("new"), &1u32.to_le_bytes(), &[0; 8]]), Errno::NOTDIR);

        // Also when a folder becomes a link after Linux has walked there.
        assert_eq!(s.walk(6, &["sub", "file"]), 2);
        std::fs::rename(s.0.join("shared/sub"), s.0.join("shared/moved")).unwrap();
        symlink("..", s.0.join("shared/sub")).unwrap();
        std::fs::write(s.0.join("file"), "outside").unwrap();
        assert_eq!(s.error(12, &[&6u32.to_le_bytes(), &[0; 4]]), Errno::NOTDIR);

        // None can be made.
        assert_eq!(s.error(16, &[&one, &string("l"), &string("/"), &[0; 4]]), Errno::OPNOTSUPP);
        assert_eq!(s.error(70, &[&one, &one, &string("l")]), Errno::OPNOTSUPP);
        assert_eq!(std::fs::read(s.0.join("secret")).unwrap(), b"secret");
    }

    #[test]
    fn numbers_follow_a_renamed_folder() {
        let mut s = Setup::new("rename");
        std::fs::create_dir(s.0.join("shared/sub2")).unwrap();
        std::fs::write(s.0.join("shared/sub2/file"), "other").unwrap();
        assert_eq!(s.walk(2, &["sub", "file"]), 2);
        assert_eq!(s.walk(3, &["sub2", "file"]), 2);
        let one = 1u32.to_le_bytes();
        s.ok(74, &[&one, &string("sub"), &one, &string("new")]);
        assert_eq!(s.read(2), b"inside");
        assert_eq!(s.read(3), b"other");
    }

    #[test]
    fn the_phone_keeps_its_access() {
        let mut s = Setup::new("mode");
        assert_eq!(s.walk(2, &["sub", "file"]), 2);
        let set = |valid: u32, mode: u32, uid: u32| [[2, valid, mode, uid].map(u32::to_le_bytes).concat(), vec![0; 44]].concat();
        s.ok(26, &[&set(1, 0o4111, 0)]);
        let mode = std::fs::metadata(s.0.join("shared/sub/file")).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o711);
        assert_eq!(s.error(26, &[&set(2, 0, 0)]), Errno::PERM);
        s.ok(26, &[&set(2, 0, OWNER)]);
    }

    #[test]
    fn broken_messages_are_refused() {
        let mut s = Setup::new("broken");
        for message in 0..=255 {
            // Cut short, or with lengths far past the end: an error, no panic.
            for rest in [&[][..], &[1, 0, 0, 0], &[255; 40], &[1, 0, 0, 0, 255, 255, 255, 255, 255, 255]] {
                s.ask(message, &[rest]);
            }
        }
        // An unknown number, and one that is not open.
        assert_eq!(s.error(116, &[&77u32.to_le_bytes(), &[0; 12]]), Errno::BADF);
    }
}
