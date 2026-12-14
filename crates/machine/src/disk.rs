// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// Copyright (c) 2026 Pooya Parsa <pooya@pi0.io>
//! Block devices (the kernel's kwblk driver) backed by files. Requests are
//! served before the call returns.

use crate::{ENODEV, Host, bytes, parts};
use flate2::read::GzDecoder;
use rustix::fs::{FallocateFlags, fallocate};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;
use wasmtime::{Caller, Linker, Result};

const OP_READ: u32 = 0;
const OP_WRITE: u32 = 1;
const OP_FLUSH: u32 = 2;
const OP_DISCARD: u32 = 3;
const F_RO: u32 = 1;
const F_FLUSH: u32 = 2;
const F_DISCARD: u32 = 4;
const EIO: i32 = 5;
const EROFS: i32 = 30;
const EOPNOTSUPP: i32 = 95;

pub struct Disk {
    file: File,
    /// Where the disk begins in the file.
    start: u64,
    size: u64,
    read_only: bool,
}

impl Disk {
    pub fn new(file: File, read_only: bool) -> io::Result<Disk> {
        let size = file.metadata()?.len() / 512 * 512;
        Ok(Disk { file, start: 0, size, read_only })
    }

    /// A read-only disk that is a part of a file: an uncompressed asset of an APK.
    pub fn part(file: File, start: u64, len: u64) -> Disk {
        Disk { file, start, size: len / 512 * 512, read_only: true }
    }

    /// Creates the data disk at `path` (which must not exist) from the kernel's
    /// template, a gzipped "kwsparse" image: "KWSPARS1", size u64, block size
    /// u32, count u32, that many block numbers (u64), then those blocks. The
    /// file is sparse: it takes only the space the guest has written.
    pub fn create(template: &[u8], path: &Path) -> io::Result<()> {
        let mut image = Vec::new();
        GzDecoder::new(template).read_to_end(&mut image)?;
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad data disk template");
        let u64_at = |at: usize| -> io::Result<u64> {
            Ok(u64::from_le_bytes(image.get(at..at + 8).ok_or_else(bad)?.try_into().unwrap()))
        };
        let size = u64_at(8)?;
        let (block, count) = (u64_at(16)? as u32 as usize, (u64_at(16)? >> 32) as usize);
        if !image.starts_with(b"KWSPARS1") || block == 0 {
            return Err(bad());
        }
        // Written aside and renamed, so that a cut-off start leaves no half disk.
        let part = path.with_extension("part");
        let file = File::create(&part)?;
        file.set_len(size)?;
        let blocks = image.get(24 + 8 * count..).ok_or_else(bad)?;
        for i in 0..count {
            let data = blocks.get(i * block..(i + 1) * block).ok_or_else(bad)?;
            file.write_all_at(data, u64_at(24 + 8 * i)? * block as u64)?;
        }
        file.sync_all()?;
        std::fs::rename(&part, path) // Android allows no hard links
    }

    /// Linux has deleted what was there: the phone gets the space back.
    fn discard(&self, sector: u64, len: u64) -> i32 {
        let at = sector.saturating_mul(512);
        if at.checked_add(len).is_none_or(|end| end > self.size) {
            return -EIO;
        }
        match fallocate(&self.file, FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE, self.start + at, len) {
            Ok(()) => 0,
            Err(Errno::OPNOTSUPP) => -EOPNOTSUPP, // Linux does not ask again
            Err(_) => -EIO,
        }
    }
}

pub(crate) fn link(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap(
        "unkernel",
        "wasm_driver_block_info",
        |mut caller: Caller<'_, Host>, dev: i32, info: i64| -> Result<i32> {
            let (mem, host) = parts(&mut caller)?;
            let Some(d) = host.disks.get(dev as u32 as usize) else { return Ok(-ENODEV) };
            let out = bytes(mem, info as u64, 16)?;
            out[..8].copy_from_slice(&d.size.to_le_bytes());
            out[8..12].copy_from_slice(&(if d.read_only { F_RO } else { F_FLUSH | F_DISCARD }).to_le_bytes());
            out[12..].copy_from_slice(&512u32.to_le_bytes());
            Ok(0)
        },
    )?;
    linker.func_wrap("unkernel", "wasm_driver_block_submit", |mut caller: Caller<'_, Host>, req: i64| {
        let (mem, host) = parts(&mut caller)?;
        submit(mem, host, req as u64)
    })?;
    // Nothing completes later.
    linker.func_wrap("unkernel", "wasm_driver_block_reap", || -> i64 { 0 })?;
    Ok(())
}

/// struct kwblk_req: dev u32 @0, op u32 @4, sector u64 @8, bytes u64 @16,
/// nr_segs u32 @24, status s32 @28, segs[] { addr u64, len u64 } @32.
fn submit(mem: &mut [u8], host: &mut Host, req: u64) -> Result<i32> {
    let head: [u8; 32] = bytes(mem, req, 32)?.try_into()?;
    let u32_at = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(head[at..at + 8].try_into().unwrap());
    let Some(d) = host.disks.get(u32_at(0) as usize) else { return Ok(-ENODEV) };
    let op = u32_at(4);
    match op {
        OP_FLUSH => return Ok(if d.file.sync_data().is_ok() { 0 } else { -EIO }),
        OP_READ => {}
        OP_WRITE | OP_DISCARD if d.read_only => return Ok(-EROFS),
        OP_WRITE => {}
        OP_DISCARD => return Ok(d.discard(u64_at(8), u64_at(16))),
        _ => return Ok(-EOPNOTSUPP),
    }
    let Some(mut at) = u64_at(8).checked_mul(512) else { return Ok(-EIO) };
    for i in 0..u64::from(u32_at(24)) {
        let seg: [u8; 16] = bytes(mem, req.saturating_add(32 + 16 * i), 16)?.try_into()?;
        let addr = u64::from_le_bytes(seg[..8].try_into().unwrap());
        let len = u64::from_le_bytes(seg[8..].try_into().unwrap());
        let data = bytes(mem, addr, len)?;
        // The disk's size is fixed: never read or write past it.
        match at.checked_add(len) {
            Some(end) if end <= d.size => {}
            _ => return Ok(-EIO),
        }
        let at_file = d.start + at;
        let done =
            if op == OP_READ { d.file.read_exact_at(data, at_file) } else { d.file.write_all_at(data, at_file) };
        if done.is_err() {
            return Ok(-EIO);
        }
        at += len;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_host;
    use std::io::Write;

    const DISK: &[u8; 1024] = &[7; 1024];

    /// A 1024-byte disk of sevens.
    fn disk(name: &str, read_only: bool) -> Disk {
        let path = std::env::temp_dir().join(format!("wlx-machine-{name}-{}", std::process::id()));
        let mut file = File::options().read(true).write(true).create_new(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(DISK).unwrap();
        Disk::new(file, read_only).unwrap()
    }

    /// Submits a one-segment request placed at address 0 of `mem`.
    fn request(mem: &mut [u8], host: &mut Host, op: u32, sector: u64, addr: u64, len: u64) -> Result<i32> {
        mem[..4].fill(0);
        mem[4..8].copy_from_slice(&op.to_le_bytes());
        mem[8..16].copy_from_slice(&sector.to_le_bytes());
        mem[24..28].copy_from_slice(&1u32.to_le_bytes());
        mem[32..40].copy_from_slice(&addr.to_le_bytes());
        mem[40..48].copy_from_slice(&len.to_le_bytes());
        submit(mem, host, 0)
    }

    #[test]
    fn reads_and_writes_inside_the_disk() {
        let (mut mem, mut host) = (vec![0; 4096], test_host(vec![disk("rw", false)]));
        assert_eq!(request(&mut mem, &mut host, OP_READ, 1, 1024, 512).unwrap(), 0);
        assert_eq!(mem[1024..1536], DISK[..512]);
        mem[2048..2560].fill(9);
        assert_eq!(request(&mut mem, &mut host, OP_WRITE, 0, 2048, 512).unwrap(), 0);
        assert_eq!(request(&mut mem, &mut host, OP_READ, 0, 1024, 1024).unwrap(), 0);
        assert!(mem[1024..1536].iter().all(|&b| b == 9) && mem[1536..2048].iter().all(|&b| b == 7));
    }

    #[test]
    fn never_past_the_disk_or_the_memory() {
        let (mut mem, mut host) = (vec![0; 4096], test_host(vec![disk("bounds", false)]));
        for op in [OP_READ, OP_WRITE] {
            for (sector, len) in [(2, 512), (1, 1024), (u64::MAX / 512, 512), (u64::MAX, 512)] {
                assert_eq!(request(&mut mem, &mut host, op, sector, 1024, len).unwrap(), -EIO);
            }
            for (addr, len) in [(4000, 512), (u64::MAX, 512), (1 << 40, 512), (0, u64::MAX)] {
                assert!(request(&mut mem, &mut host, op, 0, addr, len).is_err());
            }
        }
        assert_eq!(host.disks[0].file.metadata().unwrap().len(), 1024);
        assert!(submit(&mut mem, &mut host, 4090).is_err());
        assert!(submit(&mut mem, &mut host, u64::MAX).is_err());
    }

    #[test]
    fn a_read_only_disk_stays_unchanged() {
        let (mut mem, mut host) = (vec![0; 4096], test_host(vec![disk("ro", true)]));
        assert_eq!(request(&mut mem, &mut host, OP_WRITE, 0, 1024, 512).unwrap(), -EROFS);
        assert_eq!(request(&mut mem, &mut host, OP_READ, 0, 1024, 512).unwrap(), 0);
        assert_eq!(mem[1024..1536], DISK[..512]);
    }

    #[test]
    fn unknown_disks_and_operations_are_refused() {
        let (mut mem, mut host) = (vec![0; 4096], test_host(vec![]));
        assert_eq!(request(&mut mem, &mut host, OP_READ, 0, 1024, 512).unwrap(), -ENODEV);
        host.disks.push(disk("ops", false));
        assert_eq!(request(&mut mem, &mut host, 99, 0, 1024, 512).unwrap(), -EOPNOTSUPP);
    }

    #[test]
    fn deleted_blocks_are_given_back() {
        let (mut mem, mut host) = (vec![0; 4096], test_host(vec![disk("rw", false), disk("ro", true)]));
        let mut discard = |dev: u32, sector: u64, len: u64| {
            mem[..4].copy_from_slice(&dev.to_le_bytes());
            mem[4..8].copy_from_slice(&OP_DISCARD.to_le_bytes());
            mem[8..16].copy_from_slice(&sector.to_le_bytes());
            mem[16..24].copy_from_slice(&len.to_le_bytes());
            submit(&mut mem, &mut host, 0).unwrap()
        };
        for (sector, len) in [(2, 512), (1, 1024), (u64::MAX / 512, 512), (u64::MAX, 512), (0, u64::MAX)] {
            assert_eq!(discard(0, sector, len), -EIO);
        }
        assert_eq!(discard(1, 0, 512), -EROFS);
        assert_eq!(discard(0, 1, 512), 0);
        let mut data = [1; 1024];
        host.disks[0].file.read_exact_at(&mut data, 0).unwrap();
        assert!(data[..512] == DISK[..512] && data[512..] == [0; 512]);
        host.disks[1].file.read_exact_at(&mut data, 0).unwrap();
        assert_eq!(data, *DISK);
    }
}
