// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! A backup of Linux and the shared folder in one file: a .tar.gz with the disk
//! (as a sparse file, without its empty parts) and then the folder's files. Other
//! programs can open it too.
//!
//! A backup may come from anyone, so restoring takes only plain files and folders
//! with ordinary names, unpacks everything before it changes anything, and never
//! follows a link. What is on the disk runs in the sandbox, as ever.

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use std::fs::{self, File, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tar::{Archive, Builder, EntryType, Header};

/// The names in the archive.
const DISK: &str = "linux.disk";
const FILES: &str = "Files";

/// Counts the bytes that go through, to show progress.
struct Counted<'a, T>(T, &'a AtomicU64);

impl<T: Write> Write for Counted<'_, T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).inspect(|n| _ = self.1.fetch_add(*n as u64, Relaxed))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<T: Read> Read for Counted<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).inspect(|n| _ = self.1.fetch_add(*n as u64, Relaxed))
    }
}

/// Writes a backup of the disk, which no machine may be using, and the folder.
pub fn save(disk: &mut File, files: &Path, out: impl Write, progress: &AtomicU64) -> io::Result<()> {
    let mut tar = Builder::new(Counted(GzEncoder::new(out, Compression::fast()), progress));
    tar.append_file(DISK, disk)?;
    add_folder(&mut tar, files, Path::new(FILES))?;
    tar.into_inner()?.0.finish()?.flush()
}

/// Adds what is in a folder, except links.
fn add_folder<W: Write>(tar: &mut Builder<W>, folder: &Path, name: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let (path, name, kind) = (entry.path(), name.join(entry.file_name()), entry.file_type()?);
        if kind.is_dir() {
            tar.append_dir(&name, &path)?;
            add_folder(tar, &path, &name)?;
        } else if kind.is_file() {
            let file = File::open(&path)?;
            let metadata = file.metadata()?;
            let mut header = Header::new_gnu();
            header.set_metadata(&metadata);
            // As long as the header says, also if an app changes the file meanwhile.
            let data = file.chain(io::repeat(0)).take(metadata.len());
            tar.append_data(&mut header, &name, data)?;
        }
    }
    Ok(())
}

/// Replaces the disk, which no machine may be using, with the backup's. The
/// backup's files go into the folder, over those with the same names; the others
/// there stay. If the backup is broken, nothing is changed.
pub fn restore(backup: impl Read, disk: &Path, files: &Path, progress: &AtomicU64) -> io::Result<()> {
    let new = unpacked(disk);
    clean(disk);
    fs::create_dir(&new)?;
    fs::create_dir(new.join(FILES))?;
    let done = unpack(backup, &new, progress)
        .and_then(|()| File::open(new.join(DISK))?.sync_all())
        .and_then(|()| merge(&new.join(FILES), files))
        .and_then(|()| fs::rename(new.join(DISK), disk));
    clean(disk);
    done
}

/// Where a backup is unpacked.
fn unpacked(disk: &Path) -> PathBuf {
    disk.with_extension("restore")
}

/// Deletes what a restore has left that was cut off. None may be running.
pub fn clean(disk: &Path) {
    let _ = fs::remove_dir_all(unpacked(disk));
}

/// Unpacks a backup into a new folder.
fn unpack(backup: impl Read, to: &Path, progress: &AtomicU64) -> io::Result<()> {
    let bad = || io::Error::from(ErrorKind::InvalidData);
    let mut tar = Archive::new(Counted(GzDecoder::new(backup), progress));
    let mut has_disk = false;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        if !name.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(bad());
        }
        let is_disk = name == Path::new(DISK);
        // The disk comes first: other archives are not read to their end.
        if is_disk == has_disk || !(is_disk || name.starts_with(FILES)) {
            return Err(bad());
        }
        let target = to.join(&name);
        match entry.header().entry_type() {
            EntryType::Directory if !is_disk => fs::create_dir_all(&target)?,
            EntryType::Regular | EntryType::GNUSparse => {
                fs::create_dir_all(target.parent().ok_or_else(bad)?)?;
                entry.unpack(&target)?;
                // The app must be able to read and write it.
                let mode = entry.header().mode()? & 0o777 | 0o600;
                fs::set_permissions(&target, Permissions::from_mode(mode))?;
            }
            _ => return Err(bad()),
        }
        has_disk = true;
    }
    if !has_disk {
        return Err(bad());
    }
    // To the end, where the checksum is.
    io::copy(&mut tar.into_inner(), &mut io::sink())?;
    Ok(())
}

/// Moves what is in one folder into another.
fn merge(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let is_folder = entry.file_type()?.is_dir();
        let target = to.join(entry.file_name());
        // Not through a link, which an app may have made.
        match fs::symlink_metadata(&target) {
            Ok(there) if is_folder && there.is_dir() => {
                merge(&entry.path(), &target)?;
                continue;
            }
            // A folder where the backup has a file, or the other way round.
            Ok(there) if is_folder || there.is_dir() => {
                let mut aside = target.clone().into_os_string();
                aside.push(".old");
                fs::rename(&target, aside)?;
            }
            _ => {}
        }
        fs::rename(entry.path(), &target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{FileExt, MetadataExt, symlink};

    /// An app's folder, with a disk and files.
    struct App(PathBuf);

    impl App {
        fn new(test: &str) -> App {
            let dir = std::env::temp_dir().join(format!("wlx-backup-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("home")).unwrap();
            App(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
        fn write(&self, name: &str, text: &str) {
            fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
            fs::write(self.path(name), text).unwrap();
        }
        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.path(name)).unwrap_or_else(|e| format!("{e}"))
        }
        fn save(&self) -> Vec<u8> {
            let mut out = Vec::new();
            let mut disk = File::open(self.path("linux.disk")).unwrap();
            save(&mut disk, &self.path("home"), &mut out, &AtomicU64::new(0)).unwrap();
            out
        }
        fn restore(&self, backup: &[u8]) -> io::Result<()> {
            let done = restore(backup, &self.path("linux.disk"), &self.path("home"), &AtomicU64::new(0));
            assert!(!self.path("linux.restore").exists());
            done
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn everything_comes_back() {
        let old = App::new("old");
        let disk = File::create(old.path("linux.disk")).unwrap();
        disk.set_len(4 << 30).unwrap();
        for i in 0..100 {
            disk.write_all_at(format!("block {i}").as_bytes(), i * (40 << 20)).unwrap();
        }
        let long = format!("home/{}/{}", "folder ".repeat(20), "ä".repeat(100));
        old.write(&long, "deep");
        old.write("home/run.sh", "#!/bin/sh");
        fs::set_permissions(old.path("home/run.sh"), Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(old.path("home/empty")).unwrap();
        symlink("/etc/passwd", old.path("home/link")).unwrap();
        let backup = old.save();
        assert!(backup.len() < 1 << 20, "{} bytes for empty parts", backup.len());

        // On a new phone.
        let new = App::new("new");
        new.restore(&backup).unwrap();
        let disk = File::open(new.path("linux.disk")).unwrap();
        let size = disk.metadata().unwrap();
        assert_eq!(size.len(), 4 << 30);
        assert!(size.blocks() * 512 < 8 << 20, "the empty parts take space");
        for i in 0..100 {
            let mut text = [0; 10];
            disk.read_exact_at(&mut text, i * (40 << 20)).unwrap();
            assert!(text.starts_with(format!("block {i}").as_bytes()), "{i}");
        }
        assert_eq!(new.read(&long), "deep");
        assert_eq!(fs::metadata(new.path("home/run.sh")).unwrap().mode() & 0o777, 0o755);
        assert!(new.path("home/empty").is_dir());
        assert!(fs::symlink_metadata(new.path("home/link")).is_err());
    }

    #[test]
    fn other_files_stay_and_links_are_not_followed() {
        let old = App::new("merge-old");
        old.write("linux.disk", "old disk");
        for name in ["home/a/same", "home/b/new", "home/folder/x", "home/file"] {
            old.write(name, "from the backup");
        }
        let backup = old.save();

        let app = App::new("merge-new");
        app.write("linux.disk", "new disk");
        app.write("home/a/same", "changed");
        app.write("home/a/other", "stays");
        app.write("home/folder", "a file here");
        app.write("home/file/inside", "a folder here");
        app.write("private/b", "the app's own");
        symlink("../private", app.path("home/b")).unwrap();
        app.restore(&backup).unwrap();
        assert_eq!(app.read("linux.disk"), "old disk");
        assert_eq!(app.read("home/a/same"), "from the backup");
        assert_eq!(app.read("home/a/other"), "stays");
        assert_eq!(app.read("home/folder/x"), "from the backup");
        assert_eq!(app.read("home/folder.old"), "a file here");
        assert_eq!(app.read("home/file"), "from the backup");
        assert_eq!(app.read("home/file.old/inside"), "a folder here");
        assert_eq!(app.read("home/b/new"), "from the backup");
        assert!(!app.path("private/new").exists());
    }

    #[test]
    fn broken_and_hostile_backups_change_nothing() {
        let app = App::new("hostile");
        app.write("linux.disk", "disk");
        app.write("home/file", "file");
        let good = app.save();
        app.write("linux.disk", "newer disk");
        app.write("home/file", "newer file");

        let archive = |entries: &[(&str, EntryType)]| {
            let mut tar = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            for (name, kind) in entries {
                let mut header = Header::new_gnu();
                // Past the library's own checks.
                header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
                header.set_entry_type(*kind);
                header.set_size(if *kind == EntryType::Regular { 4 } else { 0 });
                header.set_mode(0o644);
                header.as_gnu_mut().unwrap().linkname[..4].copy_from_slice(b"/etc");
                header.set_cksum();
                tar.append(&header, &b"evil"[..header.size().unwrap() as usize]).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap()
        };
        let (file, disk) = (EntryType::Regular, ("linux.disk", EntryType::Regular));
        let mut flipped = good.clone();
        let end = flipped.len() - 6; // in the checksum
        flipped[end] ^= 1;
        let mut bad = vec![
            b"a picture".to_vec(),
            Vec::new(),
            flipped,
            archive(&[]),
            archive(&[("Files/no disk", file)]),
            archive(&[disk, disk]),
            archive(&[disk, ("../home/file", file)]),
            archive(&[disk, ("Files/../../home/file", file)]),
            archive(&[disk, ("/tmp/wlx-evil", file)]),
            archive(&[disk, ("other", file)]),
            archive(&[disk, ("Files/link", EntryType::Symlink)]),
            archive(&[disk, ("Files/link", EntryType::Link)]),
            archive(&[disk, ("Files/fifo", EntryType::Fifo)]),
            archive(&[("linux.disk", EntryType::Symlink)]),
            archive(&[("linux.disk", EntryType::Directory)]),
        ];
        bad.extend((0..good.len()).step_by(7).map(|end| good[..end].to_vec()));
        for (i, backup) in bad.iter().enumerate() {
            assert!(app.restore(backup).is_err(), "{i}");
            assert_eq!((app.read("linux.disk"), app.read("home/file")), ("newer disk".into(), "newer file".into()), "{i}");
            assert_eq!(fs::read_dir(app.path("home")).unwrap().count(), 1, "{i}");
        }
        app.restore(&good).unwrap();
        assert_eq!((app.read("linux.disk"), app.read("home/file")), ("disk".into(), "file".into()));
    }
}
