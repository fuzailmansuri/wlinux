//! ~/.ssh/known_hosts, in OpenSSH's format: trust on first use, and refuse a
//! host whose key changed.

use ssh_key::PublicKey;
use std::io::Write;
use std::path::Path;

/// How OpenSSH writes a host: the bare name on port 22, else "[name]:port".
pub fn entry_name(host: &str, port: u16) -> String {
    if port == 22 { host.to_string() } else { format!("[{host}]:{port}") }
}

#[derive(Debug, PartialEq)]
pub enum Known {
    Yes,
    /// Not in the file.
    No,
    /// Another key of the same type is on this line.
    Changed(usize),
    /// The key is marked @revoked on this line.
    Revoked(usize),
}

/// Looks `name` up in the text of a known_hosts file. Hashed names and
/// wildcards (which ssh here never writes) do not match, so such a host is
/// asked about again.
pub fn check(text: &str, name: &str, key: &PublicKey) -> Known {
    let mut changed = None;
    let mut found = false;
    for (i, line) in text.lines().enumerate() {
        let mut f = line.split_whitespace();
        let Some(mut hosts) = f.next().filter(|h| !h.starts_with('#')) else { continue };
        let marker = hosts.starts_with('@').then_some(hosts);
        if marker.is_some() {
            hosts = f.next().unwrap_or("");
        }
        let (Some(kind), Some(data)) = (f.next(), f.next()) else { continue };
        let Ok(theirs) = PublicKey::from_openssh(&format!("{kind} {data}")) else { continue };
        let same = theirs.key_data() == key.key_data();
        if marker == Some("@revoked") && same {
            // For any host: a revoked key is never right.
            return Known::Revoked(i + 1);
        }
        if marker.is_some() || !hosts.split(',').any(|h| h.eq_ignore_ascii_case(name)) {
            continue;
        }
        if same {
            found = true;
        } else if theirs.algorithm() == key.algorithm() {
            changed = changed.or(Some(i + 1));
        }
    }
    match changed {
        _ if found => Known::Yes,
        Some(line) => Known::Changed(line),
        None => Known::No,
    }
}

pub fn add(path: &Path, name: &str, key: &PublicKey) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let old = std::fs::read(path).unwrap_or_default();
    // A file edited by hand may lack the last newline.
    let sep = if old.is_empty() || old.ends_with(b"\n") { "" } else { "\n" };
    let key = key.to_openssh().map_err(std::io::Error::other)?;
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
    f.write_all(format!("{sep}{name} {}\n", key.trim()).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> PublicKey {
        ssh_key::private::Ed25519Keypair::from_seed(&[b; 32]).public.into()
    }

    #[test]
    fn lookup() {
        let (a, b) = (key(1), key(2));
        let ka = a.to_openssh().unwrap();
        let file = format!(
            "# comment\n\nother {}\nh.example,10.0.0.1 {ka} note\n[h.example]:2222 {}\n|1|c2FsdA==|aGFzaA== {ka}\nbroken line here\n",
            b.to_openssh().unwrap(),
            b.to_openssh().unwrap()
        );
        assert_eq!(check(&file, "h.example", &a), Known::Yes);
        assert_eq!(check(&file, "10.0.0.1", &a), Known::Yes);
        assert_eq!(check(&file, "h.example", &b), Known::Changed(4));
        assert_eq!(check(&file, "[h.example]:2222", &b), Known::Yes);
        assert_eq!(check(&file, "[h.example]:2222", &a), Known::Changed(5));
        assert_eq!(check(&file, "new.example", &a), Known::No);
        // Either of two listed keys will do; a revoked one never does.
        let two = format!("h {}\nh {ka}\n", b.to_openssh().unwrap());
        assert_eq!(check(&two, "h", &a), Known::Yes);
        assert_eq!(check(&format!("{two}@revoked * {ka}\n"), "h", &a), Known::Revoked(3));
        assert_eq!(check(&format!("@cert-authority h {ka}\n"), "h", &a), Known::No);
    }

    #[test]
    fn names() {
        assert_eq!(entry_name("h", 22), "h");
        assert_eq!(entry_name("::1", 2222), "[::1]:2222");
    }
}
