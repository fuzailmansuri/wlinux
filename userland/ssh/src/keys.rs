//! The user's private keys (OpenSSH files, ed25519 only).

use crate::{prompt, resolve, ssh_dir};
use ssh_key::PrivateKey;
use std::path::PathBuf;
use sunset::SignKey;

const PASSPHRASE_TRIES: usize = 3;

/// The key files to offer, in order.
pub fn files(given: &[String]) -> Vec<PathBuf> {
    if given.is_empty() {
        let default = ssh_dir().join("id_ed25519");
        return if default.exists() { vec![default] } else { Vec::new() };
    }
    given.iter().map(|k| resolve(k)).collect()
}

/// Reads a key, asking for its passphrase if it has one. On any problem says
/// why on stderr and returns `None`, so the next key or the password is tried.
pub fn load(path: &PathBuf) -> Option<SignKey> {
    let shown = path.display();
    let key = std::fs::read(path).map(zeroize::Zeroizing::new).map_err(|e| e.to_string()).and_then(|pem| {
        PrivateKey::from_openssh(&*pem).map_err(|_| "not an OpenSSH private key".to_string())
    });
    let mut key = match key {
        Ok(k) => k,
        Err(e) => {
            eprintln!("ssh: {shown}: {e}");
            return None;
        }
    };
    if key.is_encrypted() {
        let mut opened = None;
        for _ in 0..PASSPHRASE_TRIES {
            let pass = prompt::secret(&format!("Enter passphrase for key '{shown}': ")).filter(|p| !p.is_empty())?;
            opened = key.decrypt(pass.as_bytes()).ok();
            if opened.is_some() {
                break;
            }
            eprintln!("Wrong passphrase.");
        }
        key = opened?;
    }
    match SignKey::try_from(key) {
        Ok(k) => Some(k),
        Err(_) => {
            eprintln!("ssh: {shown}: only ed25519 keys are supported (ssh-keygen makes one)");
            None
        }
    }
}
