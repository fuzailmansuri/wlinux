//! ssh-keygen: makes an ed25519 key pair.

use crate::{prompt, resolve, ssh_dir};
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const USAGE: &str = "usage: ssh-keygen [-t ed25519] [-f keyfile] [-C comment] [-N passphrase]";

pub fn main(args: &[String]) -> i32 {
    match run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ssh-keygen: {e}");
            1
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let (mut file, mut comment, mut pass) = (None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value\n{USAGE}"));
        match a.as_str() {
            "-t" => {
                let t = value()?;
                if t != "ed25519" {
                    return Err(format!("key type {t:?} is not supported, only ed25519"));
                }
            }
            "-f" => file = Some(value()?),
            "-C" => comment = Some(value()?),
            "-N" => pass = Some(Zeroizing::new(value()?)),
            _ => return Err(format!("unknown option {a}\n{USAGE}")),
        }
    }
    let no_tty = || "stdin is not a terminal: give -f and -N".to_string();
    let default = ssh_dir().join("id_ed25519");
    let path = match file {
        Some(f) => resolve(&f),
        None => match prompt::line(&format!("File for the key ({}): ", default.display())).ok_or_else(no_tty)? {
            f if f.trim().is_empty() => default,
            f => resolve(f.trim()),
        },
    };
    if path.exists() {
        let q = format!("{} already exists. Overwrite it? Servers that know the old key will refuse the new one (y/n): ", path.display());
        let yes = prompt::line(&q).is_some_and(|a| matches!(a.trim(), "y" | "yes"));
        if !yes {
            return Err("the existing key was kept".into());
        }
    }
    let pass = match pass {
        Some(p) => p,
        None => loop {
            let p = prompt::secret("Passphrase (empty for none): ").ok_or_else(no_tty)?;
            if *p == *prompt::secret("Same passphrase again: ").ok_or_else(no_tty)? {
                break p;
            }
            eprintln!("They differ. Try again.");
        },
    };
    let comment = comment.unwrap_or_else(|| "user@wlinux".into());
    let key = write_pair(&path, &comment, &pass)?;
    println!("Private key: {}\nPublic key:  {}.pub", path.display(), path.display());
    println!("{}", key.fingerprint(HashAlg::Sha256));
    println!("To log in with it, add it to a server once, using your password:");
    println!(
        "  ssh USER@HOST \"mkdir -p ~/.ssh && echo '$(cat {}.pub)' >> ~/.ssh/authorized_keys\"",
        path.display()
    );
    Ok(())
}

/// Writes `path` (encrypted unless `pass` is empty) and `path`.pub.
fn write_pair(path: &Path, comment: &str, pass: &str) -> Result<PrivateKey, String> {
    let err = |e: ssh_key::Error| e.to_string();
    let mut rng = rand_core::UnwrapErr(getrandom::SysRng);
    let mut key = PrivateKey::random(&mut rng, Algorithm::Ed25519).map_err(err)?;
    key.set_comment(comment);
    let public = key.public_key().to_openssh().map_err(err)?;
    let stored = if pass.is_empty() { key.clone() } else { key.encrypt(&mut rng, pass).map_err(err)? };
    let pem = stored.to_openssh(LineEnding::LF).map_err(err)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut pub_path = path.as_os_str().to_owned();
    pub_path.push(".pub");
    for (p, data) in [(path.to_path_buf(), pem.as_bytes()), (PathBuf::from(pub_path), format!("{public}\n").as_bytes())] {
        std::fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(key)
}
