//! ssh.wasm: `ssh` and `ssh-keygen`, chosen by the basename of argv[0]
//! (/bin/<command> is a symlink to ssh.wasm). The protocol is the sunset
//! library; this crate is the terminal, the network loop, keys and known_hosts.

mod client;
mod keygen;
mod keys;
mod known_hosts;
mod prompt;

const USAGE: &str = "usage: ssh [-t] [-i keyfile] [-l user] [-p port] [user@]host [command ...]";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name = args.first().map_or("", |a| a.rsplit('/').next().unwrap_or(a));
    let args = args.get(1..).unwrap_or(&[]);
    let code = if name == "ssh-keygen" {
        keygen::main(args)
    } else {
        match parse(args) {
            Ok(o) => client::run(&o),
            Err(e) => {
                eprintln!("ssh: {e}\n{USAGE}");
                255
            }
        }
    };
    std::process::exit(code);
}

/// Keys and known_hosts live here.
fn ssh_dir() -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("HOME").unwrap_or_else(|_| "/home/user".into())).join(".ssh")
}

/// `path` as typed: wasi-libc starts every program at "/", and PWD names the
/// directory the user is in.
fn resolve(path: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("PWD").unwrap_or_else(|_| "/".into())).join(path)
}

#[derive(Debug, PartialEq)]
pub struct Options {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// -i files; the default key if empty.
    pub keys: Vec<String>,
    pub command: Option<String>,
    /// -t: a terminal even for a command.
    pub tty: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let (mut user, mut port, mut keys, mut tty) = (None, 22, Vec::new(), false);
    let mut dest = None;
    let mut command = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let Some(flags) = a.strip_prefix('-') else {
            // Options may also follow the host; the command starts after them.
            if dest.is_none() {
                dest = Some(a);
                continue;
            }
            command.push(a.as_str());
            command.extend(it.by_ref().map(String::as_str));
            break;
        };
        let (flag, joined) = flags.split_at(flags.chars().next().map_or(0, char::len_utf8));
        if flag == "t" && joined.is_empty() {
            tty = true;
            continue;
        }
        if !matches!(flag, "i" | "l" | "p") {
            return Err(format!("unknown option -{flags}"));
        }
        // "-p 22" or "-p22"
        let value = if joined.is_empty() { it.next().cloned() } else { Some(joined.to_string()) };
        let value = value.ok_or_else(|| format!("-{flag} needs a value"))?;
        match flag {
            "i" => keys.push(value),
            "l" => user = Some(value),
            _ => port = value.parse().ok().filter(|&p| p != 0).ok_or_else(|| format!("bad port {value:?}"))?,
        }
    }
    let dest = dest.ok_or("no host given")?;
    // The last "@": user names may contain one, host names never do.
    let host = match dest.rsplit_once('@') {
        Some((u, h)) => {
            user = user.or(Some(u.to_string()));
            h
        }
        None => dest.as_str(),
    };
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    let user = user.or_else(|| std::env::var("USER").ok()).unwrap_or_else(|| "user".into());
    // Both end up in prompts, and the host in known_hosts.
    let bad = |s: &str| s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control());
    if bad(host) || host.contains([',', '*', '?', '!', '|']) || host.starts_with(['#', '@']) {
        return Err(format!("bad host name {host:?}"));
    }
    if bad(&user) {
        return Err(format!("bad user name {user:?}"));
    }
    Ok(Options {
        user,
        host: host.to_lowercase(),
        port,
        keys,
        command: (!command.is_empty()).then(|| command.join(" ")),
        tty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Result<Options, String> {
        parse(&line.split(' ').map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn arguments() {
        let o = p("-p2222 -i k -l root example.ORG ls -l").unwrap();
        assert_eq!((o.user.as_str(), o.host.as_str(), o.port, o.keys.len()), ("root", "example.org", 2222, 1));
        // After the first word of the command, options belong to it.
        assert_eq!(o.command.as_deref(), Some("ls -l"));
        assert_eq!(p("h -p 5 top -t").unwrap().command.as_deref(), Some("top -t"));
        assert_eq!(p("h -p 5 top -t").unwrap().port, 5);
        let o = p("-t me@corp@[::1]").unwrap();
        assert_eq!((o.user.as_str(), o.host.as_str(), o.port, o.tty), ("me@corp", "::1", 22, true));
        assert_eq!(o.command, None);
        for bad in ["-p 0 h", "-p x h", "-p", "-z h", "-", "a,b", "u@", "@h", "|1|x", "*"] {
            assert!(p(bad).is_err(), "accepted {bad:?}");
        }
    }
}
