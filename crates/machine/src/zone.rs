// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! The phone's time zone for Linux: without one, its clock shows UTC.

use crate::Bundle;

/// The part of the initramfs that lies over Alpine's own files, and under the
/// user's: who sets another zone in Linux keeps it.
const LAYER: &str = "kw/layer";
const FOLDER: u32 = 0o040755;
const FILE: u32 = 0o100644;
const LINK: u32 = 0o120777;

impl Bundle {
    /// Gives Linux a zone's rules, for example of "Asia/Kolkata", where every
    /// program looks for them. An unknown zone changes nothing.
    pub fn set_time_zone(&mut self, zone: &str) {
        let Some((zone, rules)) = jiff_tzdb::get(zone) else { return };
        let path = format!("/usr/share/zoneinfo/{zone}");
        let mut files = Vec::new();
        for (end, _) in path.match_indices('/').skip(3) {
            files.push((format!("{LAYER}{}", &path[..end]), FOLDER, &[][..]));
        }
        files.push((format!("{LAYER}{path}"), FILE, rules));
        // Some programs take the zone's name from where this link points.
        files.push((format!("{LAYER}/etc/localtime"), LINK, path.as_bytes()));
        files.push(("TRAILER!!!".into(), 0, &[]));
        // Linux unpacks one archive after the other.
        pad(&mut self.initrd);
        for (name, mode, data) in files {
            add(&mut self.initrd, &name, mode, data);
        }
    }
}

/// Adds a file to a cpio archive.
fn add(archive: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
    archive.extend(b"070701");
    for field in [0, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, name.len() as u32 + 1, 0] {
        archive.extend(format!("{field:08x}").bytes());
    }
    archive.extend(name.bytes());
    archive.push(0);
    pad(archive);
    archive.extend(data);
    pad(archive);
}

fn pad(archive: &mut Vec<u8>) {
    archive.resize(archive.len().next_multiple_of(4), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_comes_with_its_folders_and_a_link() {
        let mut bundle = Bundle { initrd: vec![1; 5], cmdline: String::new(), data_disk: Vec::new() };
        bundle.set_time_zone("Nowhere/Nothing");
        assert_eq!(bundle.initrd, [1; 5]);
        bundle.set_time_zone("America/Argentina/Ushuaia");
        assert_eq!(&bundle.initrd[..14], b"\x01\x01\x01\x01\x01\0\0\0070701");
        let text = String::from_utf8_lossy(&bundle.initrd);
        let names: Vec<_> = text.split("070701").skip(1).map(|f| f[104..].split('\0').next().unwrap()).collect();
        assert_eq!(
            names,
            [
                "kw/layer/usr/share/zoneinfo",
                "kw/layer/usr/share/zoneinfo/America",
                "kw/layer/usr/share/zoneinfo/America/Argentina",
                "kw/layer/usr/share/zoneinfo/America/Argentina/Ushuaia",
                "kw/layer/etc/localtime",
                "TRAILER!!!"
            ]
        );
        assert!(text.contains("TZif") && text.contains("\0/usr/share/zoneinfo/America/Argentina/Ushuaia"));
    }
}
