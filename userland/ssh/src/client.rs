//! One SSH session: the loop between the terminal, the connection and the
//! protocol library (which does no I/O itself).

use crate::known_hosts::{self, Known};
use crate::prompt::{self, Raw};
use crate::{Options, keys, ssh_dir};
use lnx::Errno;
use lnx::net::{self, Conn, PollFd};
use ssh_key::{HashAlg, PublicKey};
use std::collections::VecDeque;
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::Duration;
use sunset::packets::WinChange;
use sunset::{ChanData, ChanHandle, CliEvent, CliSessionExit, Error, Event, Pty, Runner};

/// What ssh exits with when it, not the remote command, failed.
const FAILED: i32 = 255;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a terminal session looks for a new window size.
const RESIZE_CHECK: Duration = Duration::from_millis(500);
const PASSWORD_TRIES: usize = 3;
const CHUNK: usize = 32 * 1024;

pub fn run(o: &Options) -> i32 {
    let conn = match Conn::connect(&o.host, o.port, CONNECT_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            let why = match e {
                Errno::NOENT => "host name not found".to_string(),
                Errno::PERM => "this app has no network permission".to_string(),
                e => e.to_string(),
            };
            eprintln!("ssh: connect to {} port {}: {why}", o.host, o.port);
            return FAILED;
        }
    };
    let mut s = Session {
        o,
        conn,
        runner: Runner::new_client_owned(),
        keys: keys::files(&o.keys).into(),
        password_tries: 0,
        chan: None,
        open: false,
        raw: None,
        size: (0, 0),
        rx: Buffer::default(),
        typed: Buffer::default(),
        stdin_end: StdinEnd::No,
        escape: Escape::LineStart,
        status: None,
        done: false,
    };
    let r = s.run();
    let status = s.status;
    drop(s); // leaves raw mode before anything is printed
    match r {
        Ok(()) => status.unwrap_or(FAILED),
        Err(e) => {
            eprintln!("ssh: {e}");
            FAILED
        }
    }
}

/// Bytes read but not yet passed on.
#[derive(Default)]
struct Buffer {
    data: Vec<u8>,
    pos: usize,
}

impl Buffer {
    fn rest(&self) -> &[u8] {
        &self.data[self.pos..]
    }
    fn is_empty(&self) -> bool {
        self.rest().is_empty()
    }
    fn set(&mut self, data: Vec<u8>) {
        *self = Buffer { data, pos: 0 };
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StdinEnd {
    No,
    /// Seen here, not yet told to the server.
    Seen,
    Sent,
}

/// "~." at the start of a line ends a session that no longer answers.
#[derive(Clone, Copy, PartialEq)]
enum Escape {
    LineStart,
    Tilde,
    InLine,
}

struct Session<'o> {
    o: &'o Options,
    conn: Conn,
    runner: Runner<'static, sunset::Client>,
    /// Not tried yet.
    keys: VecDeque<PathBuf>,
    password_tries: usize,
    chan: Option<ChanHandle>,
    /// The shell or command was requested: stdin belongs to it.
    open: bool,
    raw: Option<Raw>,
    size: (u32, u32),
    /// Received, not yet given to the protocol.
    rx: Buffer,
    /// Typed, not yet sent.
    typed: Buffer,
    stdin_end: StdinEnd,
    escape: Escape,
    status: Option<i32>,
    done: bool,
}

impl Session<'_> {
    fn run(&mut self) -> Result<(), String> {
        loop {
            let mut busy = self.progress()?;
            if self.done {
                return Ok(());
            }
            busy |= self.output()?;
            busy |= self.receive()?;
            busy |= self.input()?;
            busy |= self.flush()?;
            if self.chan.as_ref().is_some_and(|c| self.open && self.runner.is_channel_closed(c)) {
                return Ok(());
            }
            if !busy {
                self.wait()?;
            }
        }
    }

    /// Lets the protocol handle what it has, answering its questions.
    /// Returns whether it did anything.
    fn progress(&mut self) -> Result<bool, String> {
        let mut busy = false;
        loop {
            let event = match self.runner.progress() {
                Ok(Event::None) => return Ok(busy),
                Ok(Event::Progressed) => {
                    busy = true;
                    continue;
                }
                Ok(Event::Cli(e)) => e,
                Ok(Event::Serv(_)) => return Err("unexpected server event".into()),
                Err(e) => return Err(failed(self.o, e)),
            };
            busy = true;
            let mut authenticated = false;
            let r = match event {
                CliEvent::Hostkey(h) => {
                    let key = h.hostkey().and_then(|k| PublicKey::try_from(&k));
                    match key {
                        Ok(k) => {
                            check_host(self.o, &k)?;
                            h.accept()
                        }
                        Err(e) => Err(e),
                    }
                }
                CliEvent::Username(u) => u.username(&self.o.user),
                CliEvent::Pubkey(p) => {
                    let mut key = None;
                    while let (None, Some(path)) = (&key, self.keys.pop_front()) {
                        key = keys::load(&path);
                    }
                    match key {
                        Some(k) => p.pubkey(k),
                        None => p.skip(),
                    }
                }
                CliEvent::Password(_) if self.password_tries == PASSWORD_TRIES => Err(Error::NoAuthMethods),
                CliEvent::Password(p) => {
                    if self.password_tries > 0 {
                        eprintln!("Permission denied, please try again.");
                    }
                    self.password_tries += 1;
                    match prompt::secret(&format!("{}@{}'s password: ", self.o.user, self.o.host)) {
                        Some(pw) => p.password(pw.as_str()),
                        None => Err(Error::NoAuthMethods),
                    }
                }
                CliEvent::AgentSign(s) => s.skip(),
                CliEvent::Authenticated => {
                    authenticated = true;
                    Ok(())
                }
                CliEvent::SessionOpened(mut s) => {
                    let tty = (self.o.command.is_none() || self.o.tty) && std::io::stdin().is_terminal();
                    let mut r = Ok(());
                    if tty {
                        self.size = lnx::tty::size(0).unwrap_or((80, 24));
                        r = pty(self.size).and_then(|p| s.pty(p));
                    }
                    r = r.and_then(|()| match &self.o.command {
                        Some(c) => s.exec(c),
                        None => s.shell(),
                    });
                    self.open = true;
                    self.raw = tty.then(Raw::on);
                    r
                }
                CliEvent::SessionExit(CliSessionExit::Status(n)) => {
                    self.status = Some((n & 0xff) as i32);
                    Ok(())
                }
                CliEvent::SessionExit(CliSessionExit::Signal(s)) => {
                    let name = printable(s.signal);
                    self.raw = None;
                    eprintln!("ssh: the remote program was ended by signal {name}");
                    self.status = Some(FAILED);
                    Ok(())
                }
                CliEvent::Banner(b) => {
                    eprintln!("{}", printable(b.banner().unwrap_or("")).trim_end());
                    Ok(())
                }
                // The server may close without closing the channel first.
                CliEvent::Defunct if self.status.is_some() => {
                    self.done = true;
                    return Ok(true);
                }
                CliEvent::Defunct => return Err(closed(self.o)),
                CliEvent::PollAgain => Ok(()),
            };
            r.map_err(|e| failed(self.o, e))?;
            if authenticated {
                self.chan = Some(self.runner.open_client_session().map_err(|e| failed(self.o, e))?);
            }
        }
    }

    /// What the remote program wrote → stdout and stderr.
    fn output(&mut self) -> Result<bool, String> {
        let mut busy = false;
        let Some(chan) = &self.chan else { return Ok(false) };
        let mut buf = vec![0; CHUNK];
        while let Some((_, dt, _)) = self.runner.read_channel_ready() {
            let n = self.runner.read_channel(chan, dt, &mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let r = match dt {
                ChanData::Normal => {
                    let mut o = std::io::stdout().lock();
                    o.write_all(&buf[..n]).and_then(|()| o.flush())
                }
                ChanData::Stderr => std::io::stderr().write_all(&buf[..n]),
            };
            r.map_err(|e| format!("writing the output: {e}"))?;
            busy = true;
        }
        Ok(busy)
    }

    /// Received bytes → the protocol, at most one packet at a time.
    fn receive(&mut self) -> Result<bool, String> {
        if self.rx.is_empty() || !self.runner.is_input_ready() {
            return Ok(false);
        }
        let n = self.runner.input(self.rx.rest()).map_err(|e| failed(self.o, e))?;
        self.rx.pos += n;
        Ok(n > 0)
    }

    /// Typed bytes → the remote program.
    fn input(&mut self) -> Result<bool, String> {
        let Some(chan) = &self.chan else { return Ok(false) };
        if !self.typed.is_empty() {
            // After the remote side closed, what is left has nowhere to go.
            let n = match self.runner.write_channel(chan, ChanData::Normal, self.typed.rest()) {
                Ok(n) => n,
                Err(Error::ChannelEOF) => self.typed.rest().len(),
                Err(e) => return Err(failed(self.o, e)),
            };
            self.typed.pos += n;
            return Ok(n > 0);
        }
        if self.stdin_end == StdinEnd::Seen && self.runner.send_channel_eof(chan).map_err(|e| e.to_string())? {
            self.stdin_end = StdinEnd::Sent;
            return Ok(true);
        }
        Ok(false)
    }

    /// The protocol's output → the connection.
    fn flush(&mut self) -> Result<bool, String> {
        let mut busy = false;
        while self.runner.is_output_pending() {
            match self.conn.send(self.runner.output_buf()) {
                Ok(n) => {
                    self.runner.consume_output(n);
                    busy = true;
                }
                Err(Errno::AGAIN) => break,
                // What the server said before closing may still be unread.
                Err(Errno::PIPE) if self.rx.is_empty() && self.status.is_some() => {
                    self.runner.close_output();
                    return Ok(true);
                }
                Err(e) => return Err(format!("{}: {e}", self.o.host)),
            }
        }
        Ok(busy)
    }

    /// Waits for the keyboard or the connection, and reads what is there.
    fn wait(&mut self) -> Result<(), String> {
        let want = |yes: bool, events: u32| if yes { events } else { 0 };
        let tty = self.raw.is_some();
        let mut p = [
            PollFd::conn(
                &self.conn,
                want(self.rx.is_empty(), net::IN) | want(self.runner.is_output_pending(), net::OUT),
            ),
            PollFd::stdio(
                0,
                want(self.open && self.typed.is_empty() && self.stdin_end == StdinEnd::No, net::IN),
            ),
        ];
        net::poll(&mut p, tty.then_some(RESIZE_CHECK)).map_err(|e| format!("poll: {e}"))?;
        let mut buf = vec![0; CHUNK];
        if p[0].ready(net::IN) {
            match self.conn.recv(&mut buf) {
                Ok(0) => self.runner.close_input(),
                Ok(n) => self.rx.set(buf[..n].to_vec()),
                Err(Errno::AGAIN) => {}
                Err(e) => return Err(format!("{}: {e}", self.o.host)),
            }
        }
        if p[1].ready(net::IN) {
            match prompt::stdin().read(&mut buf) {
                Ok(0) | Err(_) => self.stdin_end = StdinEnd::Seen,
                Ok(n) if tty => {
                    let Some(typed) = self.escapes(&buf[..n]) else {
                        self.raw = None;
                        return Err(format!("connection to {} ended with ~.", self.o.host));
                    };
                    self.typed.set(typed);
                }
                Ok(n) => self.typed.set(buf[..n].to_vec()),
            }
        }
        if tty && let Some(chan) = &self.chan {
            let size = lnx::tty::size(0).unwrap_or(self.size);
            let change = WinChange { cols: size.0, rows: size.1, width: 0, height: 0 };
            // Output may be busy: then the next round tries again.
            if size != self.size && self.runner.term_window_change(chan, &change).is_ok() {
                self.size = size;
            }
        }
        Ok(())
    }

    /// Typed bytes with the escapes handled; `None` for "~.".
    fn escapes(&mut self, typed: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(typed.len() + 1);
        for &b in typed {
            match (self.escape, b) {
                (Escape::LineStart, b'~') => {
                    self.escape = Escape::Tilde;
                    continue;
                }
                (Escape::Tilde, b'.') => return None,
                // "~~" sends one.
                (Escape::Tilde, b'~') => {}
                (Escape::Tilde, _) => out.push(b'~'),
                _ => {}
            }
            out.push(b);
            self.escape = if matches!(b, b'\r' | b'\n') { Escape::LineStart } else { Escape::InLine };
        }
        Some(out)
    }
}

fn failed(o: &Options, e: Error) -> String {
    match e {
        Error::NoAuthMethods => format!("{}@{}: permission denied", o.user, o.host),
        Error::SessionEOF | Error::ChannelEOF => closed(o),
        Error::AlgoNoMatch { algo } => {
            format!("{} offers no {algo} algorithm this ssh supports (it needs an ed25519 host key)", o.host)
        }
        e => format!("{}: {e}", o.host),
    }
}

fn closed(o: &Options) -> String {
    format!("connection to {} closed by the server", o.host)
}

fn pty((cols, rows): (u32, u32)) -> sunset::Result<Pty> {
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());
    let term = term.as_str().try_into().map_err(|_| Error::msg("TERM is too long"))?;
    Ok(Pty { term, cols, rows, width: 0, height: 0, modes: Default::default() })
}

/// Text from a server that has not proved who it is: no escape sequences.
fn printable(s: &str) -> String {
    s.chars().map(|c| if c.is_control() && c != '\n' && c != '\t' { '?' } else { c }).collect()
}

/// Trust on first use. An error ends the connection before anything secret is sent.
fn check_host(o: &Options, key: &PublicKey) -> Result<(), String> {
    let path = ssh_dir().join("known_hosts");
    let name = known_hosts::entry_name(&o.host, o.port);
    let text = match std::fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Not "no known hosts": that would hide a changed key.
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let print = key.fingerprint(HashAlg::Sha256);
    match known_hosts::check(&text, &name, key) {
        Known::Yes => Ok(()),
        Known::Revoked(line) => Err(format!("the key of {name} is marked as revoked ({}:{line})", path.display())),
        Known::Changed(line) => Err(format!(
            "THE HOST KEY OF {name} HAS CHANGED.\n\
             Someone may be intercepting the connection, or the server was reinstalled.\n\
             The key it sent now is {print}.\n\
             If you are sure it is right, delete line {line} of {} and connect again.",
            path.display()
        )),
        Known::No => {
            let question = format!(
                "The authenticity of host '{name}' can't be established.\n\
                 ED25519 key fingerprint is {print}.\n\
                 Are you sure you want to continue connecting (yes/no)? "
            );
            let mut answer = prompt::line(&question);
            while answer.as_deref().is_some_and(|a| !matches!(a.trim().to_lowercase().as_str(), "yes" | "no" | "y" | "n")) {
                answer = prompt::line("Please type 'yes' or 'no': ");
            }
            match answer.map(|a| a.trim().to_lowercase()) {
                Some(a) if a.starts_with('y') => {}
                Some(_) => return Err("host key not accepted".into()),
                None => {
                    return Err(format!(
                        "{name} is not a known host, and stdin is not a terminal to ask on: \
                         connect once from a terminal first"
                    ));
                }
            }
            match known_hosts::add(&path, &name, key) {
                Ok(()) => eprintln!("Added '{name}' to the known hosts."),
                Err(e) => eprintln!("ssh: {}: {e}", path.display()),
            }
            Ok(())
        }
    }
}
