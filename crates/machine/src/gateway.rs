// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
//! Linux's way to the internet, and the only one: the far end of its network
//! cable. It makes every connection itself, with this process's own sockets, so
//! Linux uses the phone's connection, and it refuses addresses on the local
//! network. It runs outside the sandbox and treats each frame as hostile.
//!
//!   10.0.2.2   router and DHCP server, the shared folder ([`crate::files`]), and
//!              where Linux takes the app's commands ([`crate::calls`])
//!   10.0.2.3   DNS server: IPv4 addresses only, asked through the system
//!   10.0.2.15  Linux
//!
//! Not offered: IPv6, UDP other than DHCP and DNS, ping beyond the router, and
//! connections from outside to Linux.

use crate::calls::{self, Line};
use crate::files::{self, Folder};
use crate::net::{GUEST_MAC, MAX_FRAME};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, Checksum, Device, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{
    DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, EthernetFrame, EthernetProtocol, IpAddress, IpCidr,
    IpEndpoint, IpListenEndpoint, IpProtocol, Ipv4Packet, TcpPacket,
};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const DNS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
const ROUTER_MAC: [u8; 6] = [2, 0, 0, 0, 2, 2];

const FILES: SocketAddrV4 = SocketAddrV4::new(ROUTER, files::PORT);

const MAX_CONNECTIONS: usize = 128;
const MAX_LOOKUPS: usize = 32;
/// Each way, per connection.
const TCP_BUFFER: usize = 128 << 10;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether an address is on the internet. Everything else is this phone, the
/// network it is in, or no host at all.
fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224 // multicast, reserved, broadcast
        || (a == 100 && (64..128).contains(&b)) // shared by a provider's customers, VPNs
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn allowed(ip: Ipv4Addr, allow_local: bool) -> bool {
    let local = ip.is_private() || matches!(ip.octets(), [100, 64..128, ..]);
    is_public(ip) || (allow_local && local && ip & MASK != ROUTER & MASK)
}

/// The frames on the cable, for smoltcp.
struct Cable {
    socket: UnixDatagram,
    received: Option<Vec<u8>>,
    to_send: VecDeque<Vec<u8>>,
}

impl Cable {
    fn flush(&mut self) -> io::Result<()> {
        while let Some(frame) = self.to_send.front() {
            match self.socket.send(frame) {
                Ok(_) => drop(self.to_send.pop_front()),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

struct Received(Vec<u8>);
struct Transmit<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Transmit<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let r = f(&mut frame);
        self.0.push_back(frame);
        r
    }
}

impl Device for Cable {
    type RxToken<'a> = Received;
    type TxToken<'a> = Transmit<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Transmit<'_>)> {
        Some((Received(self.received.take()?), Transmit(&mut self.to_send)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Transmit<'_>> {
        // Connections wait while the cable is full.
        (self.to_send.len() < 64).then_some(Transmit(&mut self.to_send))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MAX_FRAME;
        // Linux leaves checksums to the network card, and this cable breaks nothing.
        caps.checksum.tcp = Checksum::Tx;
        caps.checksum.udp = Checksum::Tx;
        caps
    }
}

/// One TCP connection: Linux's side ends in `socket`, ours is `stream`.
struct Connection {
    id: u64,
    socket: SocketHandle,
    guest_port: u16,
    to: SocketAddrV4,
    /// None while connecting, and once it has failed.
    stream: Option<TcpStream>,
    /// The server sends no more.
    server_done: bool,
    /// Linux sends no more, and the server has been told.
    guest_done: bool,
}

/// What a helper thread, which may block, has found out.
enum Event {
    /// A connection's id, as Linux may have given it up in the meantime.
    Connected(u64, io::Result<TcpStream>),
    Resolved(IpEndpoint, Vec<u8>),
}

struct Gateway<'a> {
    cable: Cable,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    connections: Vec<Connection>,
    next_id: u64,
    lookups: usize,
    events: (Sender<Event>, Receiver<Event>),
    /// Helpers write a byte to the second when they have sent an event.
    wake: (UnixDatagram, Arc<UnixDatagram>),
    allow_local: &'a AtomicBool,
    folder: Option<Folder>,
    lines: &'a [Line],
    start: std::time::Instant,
}

/// Serves the machine at the other end of `cable` until that end closes.
/// `allow_local` opens the local network to new connections, and `folder` is
/// shared with Linux, to read and write. `lines` get its calls.
pub fn run(
    cable: UnixDatagram,
    allow_local: &AtomicBool,
    folder: Option<&Path>,
    lines: &[Line],
) -> io::Result<()> {
    Gateway::new(cable, allow_local, folder.map(Folder::new), lines)?.serve()
}

impl<'a> Gateway<'a> {
    fn new(
        socket: UnixDatagram,
        allow_local: &'a AtomicBool,
        folder: Option<Folder>,
        lines: &'a [Line],
    ) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let mut cable = Cable { socket, received: None, to_send: VecDeque::new() };
        let mut config = Config::new(EthernetAddress(ROUTER_MAC).into());
        let mut seed = [0; 8];
        getrandom::fill(&mut seed).map_err(io::Error::other)?;
        config.random_seed = u64::from_ne_bytes(seed);
        let mut iface = Interface::new(config, &mut cable, Instant::ZERO);
        iface.update_ip_addrs(|ips| {
            for ip in [ROUTER, DNS] {
                ips.push(IpCidr::new(ip.into(), 24)).expect("room for two addresses");
            }
        });
        // Answer for every address, as a router that keeps the connections.
        iface.set_any_ip(true);
        iface.routes_mut().add_default_ipv4_route(ROUTER).expect("room for a route");

        let udp_socket = |at: IpListenEndpoint| {
            let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 32], vec![0; 32 << 10]);
            let mut s = udp::Socket::new(buffer(), buffer());
            s.bind(at).expect("a fresh socket and a port");
            s
        };
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(udp_socket(67.into()));
        let dns = sockets.add(udp_socket((DNS, 53).into()));
        let wake = UnixDatagram::pair()?;
        wake.0.set_nonblocking(true)?;
        Ok(Gateway {
            cable,
            iface,
            sockets,
            dhcp,
            dns,
            connections: Vec::new(),
            next_id: 0,
            lookups: 0,
            events: channel(),
            wake: (wake.0, Arc::new(wake.1)),
            allow_local,
            folder,
            lines,
            start: std::time::Instant::now(),
        })
    }

    fn serve(mut self) -> io::Result<()> {
        let mut buf = [0; MAX_FRAME];
        loop {
            // A bounded number, so that a flood cannot starve the connections.
            for _ in 0..256 {
                match self.cable.socket.recv(&mut buf) {
                    Ok(0) => return Ok(()),
                    Ok(n) => self.frame(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            while self.wake.0.recv(&mut buf).is_ok() {}
            while let Ok(event) = self.events.1.try_recv() {
                self.event(event);
            }
            self.serve_dhcp();
            self.serve_dns();
            for c in &mut self.connections {
                c.pump(self.sockets.get_mut(c.socket));
            }
            self.poll_iface();
            self.connections.retain(|c| {
                let socket = self.sockets.get::<tcp::Socket>(c.socket);
                // A closed one may still hold data that a slow server has not taken.
                let open = socket.is_open() || (c.stream.is_some() && socket.can_recv());
                if !open {
                    self.sockets.remove(c.socket);
                }
                open
            });
            self.cable.flush()?;
            self.wait()?;
        }
    }

    fn now(&self) -> Instant {
        Instant::from_micros(self.start.elapsed().as_micros() as i64)
    }

    fn poll_iface(&mut self) {
        let now = self.now();
        self.iface.poll(now, &mut self.cable, &mut self.sockets);
    }

    /// Sleeps until there is something to do.
    fn wait(&mut self) -> io::Result<()> {
        let now = self.now();
        let timeout = self.iface.poll_delay(now, &self.sockets).map(|d| Timespec {
            tv_sec: (d.total_micros() / 1_000_000) as i64,
            tv_nsec: (d.total_micros() % 1_000_000 * 1000) as i64,
        });
        let cable = if self.cable.to_send.is_empty() { PollFlags::IN } else { PollFlags::IN | PollFlags::OUT };
        let mut fds = vec![PollFd::new(&self.cable.socket, cable), PollFd::new(&self.wake.0, PollFlags::IN)];
        for c in &self.connections {
            let socket = self.sockets.get::<tcp::Socket>(c.socket);
            let mut want = PollFlags::empty();
            want.set(PollFlags::IN, !c.server_done && socket.can_send());
            want.set(PollFlags::OUT, socket.can_recv());
            if let (Some(stream), false) = (&c.stream, want.is_empty()) {
                fds.push(PollFd::new(stream, want));
            }
        }
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Takes one frame from Linux.
    fn frame(&mut self, frame: &[u8]) {
        let Some(packet) = EthernetFrame::new_checked(frame).ok() else { return };
        let mut listening = None;
        if packet.ethertype() == EthernetProtocol::Ipv4 {
            let Ok(ip) = Ipv4Packet::new_checked(packet.payload()) else { return };
            let to = ip.dst_addr();
            match ip.next_header() {
                // smoltcp would answer pings for the whole internet.
                IpProtocol::Icmp if to != ROUTER && to != DNS => return,
                IpProtocol::Tcp => {
                    let Ok(tcp) = TcpPacket::new_checked(ip.payload()) else { return };
                    if tcp.syn() && !tcp.ack() {
                        let to = SocketAddrV4::new(to, tcp.dst_port());
                        match self.open(tcp.src_port(), to) {
                            Ok(socket) => listening = socket,
                            Err(Full) => return, // Linux asks again
                        }
                    }
                }
                _ => {}
            }
        }
        self.cable.received = Some(frame.to_vec());
        self.poll_iface();
        // Only this frame can have used the socket made for it.
        if let Some(socket) = listening {
            if self.sockets.get::<tcp::Socket>(socket).is_listening() {
                self.sockets.remove(socket);
                self.connections.pop();
            } else if let Some(c) = self.connections.last()
                && !self.connect(c.id, c.to)
            {
                self.sockets.get_mut::<tcp::Socket>(socket).abort();
            }
        }
    }

    /// Makes the socket for a new connection. None: there is one already, or
    /// the address is refused, which smoltcp does when no socket listens.
    fn open(&mut self, guest_port: u16, to: SocketAddrV4) -> Result<Option<SocketHandle>, Full> {
        let known = self.connections.iter().any(|c| c.guest_port == guest_port && c.to == to);
        let ours = (self.folder.is_some() && to == FILES) || self.line(to).is_some();
        if known || !(ours || allowed(*to.ip(), self.allow_local.load(Relaxed))) || to.port() == 0 {
            return Ok(None);
        }
        if self.connections.len() >= MAX_CONNECTIONS {
            return Err(Full);
        }
        let buffer = || tcp::SocketBuffer::new(vec![0; TCP_BUFFER]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        socket.set_nagle_enabled(false);
        // Linux hears nothing until the real connection stands.
        socket.pause_synack(true);
        socket.listen((IpAddress::from(*to.ip()), to.port())).expect("a fresh socket and a port");
        let socket = self.sockets.add(socket);
        self.next_id += 1;
        self.connections.push(Connection {
            id: self.next_id,
            socket,
            guest_port,
            to,
            stream: None,
            server_done: false,
            guest_done: false,
        });
        Ok(Some(socket))
    }

    fn line(&self, to: SocketAddrV4) -> Option<&'a Line> {
        let number = to.port().checked_sub(calls::PORT).filter(|_| *to.ip() == ROUTER)?;
        self.lines.get(usize::from(number))
    }

    fn connect(&self, id: u64, to: SocketAddrV4) -> bool {
        if let (Some(folder), FILES) = (self.folder.clone(), to) {
            return self.helper(move || {
                Event::Connected(id, folder.connect().and_then(|s| s.set_nonblocking(true).map(|()| s)))
            });
        }
        if let Some(line) = self.line(to) {
            return self.events.0.send(Event::Connected(id, line.connect())).is_ok();
        }
        let allow_local = self.allow_local.load(Relaxed);
        self.helper(move || {
            let stream = TcpStream::connect_timeout(&SocketAddr::V4(to), CONNECT_TIMEOUT).and_then(|s| {
                // The phone's own public address is still the phone.
                if !allow_local && s.local_addr()?.ip() == s.peer_addr()?.ip() {
                    return Err(ErrorKind::ConnectionRefused.into());
                }
                s.set_nonblocking(true)?;
                s.set_nodelay(true)?;
                Ok(s)
            });
            Event::Connected(id, stream)
        })
    }

    /// Runs something that may block, on a thread of its own. False: no thread.
    fn helper(&self, f: impl FnOnce() -> Event + Send + 'static) -> bool {
        let (events, wake) = (self.events.0.clone(), self.wake.1.clone());
        let thread = std::thread::Builder::new().name("linux-net-wait".into()).stack_size(256 << 10);
        let spawned = thread.spawn(move || {
            let _ = events.send(f());
            let _ = wake.send(&[0]);
        });
        spawned.is_ok()
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Connected(id, stream) => {
                let Some(c) = self.connections.iter_mut().find(|c| c.id == id) else { return };
                let tcp = self.sockets.get_mut::<tcp::Socket>(c.socket);
                match stream {
                    Ok(stream) => {
                        c.stream = Some(stream);
                        tcp.pause_synack(false);
                    }
                    Err(_) => tcp.abort(),
                }
            }
            Event::Resolved(to, answer) => {
                self.lookups -= 1;
                let _ = self.sockets.get_mut::<udp::Socket>(self.dns).send_slice(&answer, to);
            }
        }
    }

    fn serve_dhcp(&mut self) {
        let socket = self.sockets.get_mut::<udp::Socket>(self.dhcp);
        let mut buf = [0; MAX_FRAME];
        while let Ok((n, _)) = socket.recv_slice(&mut buf) {
            if let Some(reply) = dhcp_reply(&buf[..n]) {
                let _ = socket.send_slice(&reply, (Ipv4Addr::BROADCAST, 68));
            }
        }
    }

    fn serve_dns(&mut self) {
        let mut buf = [0; MAX_FRAME];
        while let Ok((n, from)) = self.sockets.get_mut::<udp::Socket>(self.dns).recv_slice(&mut buf) {
            let query = buf[..n].to_vec();
            let Some(question) = Question::parse(&query) else { continue };
            if self.lookups >= MAX_LOOKUPS {
                continue; // Linux asks again
            }
            let allow_local = self.allow_local.load(Relaxed);
            if self.helper(move || Event::Resolved(from.endpoint, question.reply(&query, question.look_up(allow_local)))) {
                self.lookups += 1;
            }
        }
    }
}

struct Full;

impl Connection {
    /// Moves what can be moved, both ways.
    fn pump(&mut self, socket: &mut tcp::Socket) {
        let Some(stream) = &mut self.stream else { return };
        let mut step = || -> io::Result<()> {
            while !self.server_done && socket.can_send() {
                let n = socket.send(|b| match stream.read(b) {
                    Ok(n) => (n, Ok(n)),
                    Err(e) => (0, Err(e)),
                });
                if n.map_err(io::Error::other)?? == 0 {
                    self.server_done = true;
                    socket.close();
                }
            }
            Ok(())
        };
        let down = step();
        let mut step = || -> io::Result<()> {
            while socket.can_recv() {
                let n = socket.recv(|b| match stream.write(b) {
                    Ok(n) => (n, Ok(n)),
                    Err(e) => (0, Err(e)),
                });
                n.map_err(io::Error::other)??;
            }
            let state = socket.state();
            let finished = matches!(state, tcp::State::CloseWait | tcp::State::LastAck | tcp::State::Closing);
            if finished && !self.guest_done {
                self.guest_done = true;
                stream.shutdown(Shutdown::Write)?;
            }
            Ok(())
        };
        let up = step();
        let broken = |r: io::Result<()>| {
            r.is_err_and(|e| !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted))
        };
        if broken(down) || broken(up) {
            socket.abort();
            self.stream = None;
        }
    }
}

/// There is one lease, and every client gets it.
fn dhcp_reply(request: &[u8]) -> Option<Vec<u8>> {
    let request = DhcpPacket::new_checked(request).ok()?;
    let request = DhcpRepr::parse(&request).ok()?;
    let reply = DhcpRepr {
        message_type: match request.message_type {
            DhcpMessageType::Discover => DhcpMessageType::Offer,
            DhcpMessageType::Request => DhcpMessageType::Ack,
            _ => return None,
        },
        transaction_id: request.transaction_id,
        secs: 0,
        client_hardware_address: EthernetAddress(GUEST_MAC),
        client_ip: Ipv4Addr::UNSPECIFIED,
        your_ip: GUEST,
        server_ip: ROUTER,
        router: Some(ROUTER),
        subnet_mask: Some(MASK),
        relay_agent_ip: Ipv4Addr::UNSPECIFIED,
        broadcast: true,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(ROUTER),
        parameter_request_list: None,
        dns_servers: Some([DNS].into_iter().collect()),
        max_size: None,
        lease_duration: Some(u32::MAX), // for ever
        renew_duration: None,
        rebind_duration: None,
        additional_options: &[],
    };
    let mut bytes = vec![0; reply.buffer_len()];
    reply.emit(&mut DhcpPacket::new_unchecked(&mut bytes)).ok()?;
    Some(bytes)
}

/// The question of a DNS query.
struct Question {
    name: String,
    /// It asks for an IPv4 address.
    ipv4: bool,
    /// Where it ends in the query.
    end: usize,
}

impl Question {
    fn parse(query: &[u8]) -> Option<Question> {
        // A standard query (the top bit and the opcode are 0) with one question.
        if query.len() < 12 || query[2] & 0xf8 != 0 || query[4..6] != [0, 1] {
            return None;
        }
        let (mut name, mut at) = (String::new(), 12);
        loop {
            let len = *query.get(at)? as usize;
            at += 1;
            if len == 0 {
                break;
            }
            if name.len() + len > 253 {
                return None; // longer than names can be
            }
            let label = query.get(at..at + len).filter(|_| len < 64)?;
            if !label.iter().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(c)) {
                return None;
            }
            // The dot at the end keeps the phone's search domains out.
            name.extend(label.iter().map(|&c| c as char));
            name.push('.');
            at += len;
        }
        let kind = query.get(at..at + 4)?;
        Some(Question { name, ipv4: kind == [0, 1, 0, 1], end: at + 4 })
    }

    /// Looks the name up, which may block. None: there is no such name.
    fn look_up(&self, allow_local: bool) -> Option<Vec<Ipv4Addr>> {
        let found = (self.name.as_str(), 0).to_socket_addrs().ok()?;
        let mut ips = Vec::new();
        for a in found.filter(|_| self.ipv4) {
            if let SocketAddr::V4(a) = a && allowed(*a.ip(), allow_local) && !ips.contains(a.ip()) {
                ips.push(*a.ip());
            }
        }
        Some(ips)
    }

    fn reply(&self, query: &[u8], found: Option<Vec<Ipv4Addr>>) -> Vec<u8> {
        let mut reply = query[..self.end].to_vec();
        reply[2] = 0x80 | query[2] & 1; // a reply; "recursion desired" as asked
        reply[3] = if found.is_some() { 0x80 } else { 0x83 }; // "recursion available"; 3: no such name
        let ips = found.unwrap_or_default();
        let ips = &ips[..ips.len().min(15)]; // what fits in 512 bytes, the limit without EDNS
        reply[6..12].copy_from_slice(&[0, ips.len() as u8, 0, 0, 0, 0]);
        for ip in ips {
            // The question's name, type A, class IN, for 60 seconds, 4 bytes.
            reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            reply.extend(ip.octets());
        }
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowing_the_local_network_opens_no_more_than_that() {
        for ip in ["192.168.1.1", "10.1.2.3", "172.16.0.1", "100.100.1.1", "1.1.1.1"] {
            assert!(allowed(ip.parse().unwrap(), true), "{ip}");
        }
        for ip in ["127.0.0.1", "10.0.2.2", "169.254.169.254", "0.0.0.0", "224.0.0.251", "255.255.255.255"] {
            assert!(!allowed(ip.parse().unwrap(), true), "{ip}");
        }
    }

    #[test]
    fn only_internet_addresses_are_public() {
        for ip in ["1.1.1.1", "8.8.8.8", "100.63.0.1", "100.128.0.1", "172.32.0.1", "192.0.1.1", "223.255.255.1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0", "10.0.2.2", "10.255.0.1", "100.64.0.1", "127.0.0.1", "127.9.9.9", "169.254.169.254",
            "172.16.0.1", "172.31.255.255", "192.0.0.1", "192.0.2.1", "192.168.1.1", "198.18.0.1", "224.0.0.251",
            "240.0.0.1", "255.255.255.255",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    fn query(name: &[u8], kind: u8) -> Vec<u8> {
        [&[7, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0], name, &[0, kind, 0, 1]].concat()
    }

    #[test]
    fn dns_replies() {
        let q = query(b"\x03foo\x03bar\0", 1);
        let question = Question::parse(&q).unwrap();
        assert_eq!((question.name.as_str(), question.ipv4), ("foo.bar.", true));
        let reply = question.reply(&q, Some(vec![[1, 2, 3, 4].into(), [5, 6, 7, 8].into()]));
        assert_eq!(reply[..12], [7, 7, 0x81, 0x80, 0, 1, 0, 2, 0, 0, 0, 0]);
        assert_eq!(reply[12..q.len()], q[12..]);
        let record = [0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4];
        assert_eq!(reply[q.len()..], [&record[..], &[1, 2, 3, 4], &record, &[5, 6, 7, 8]].concat());
        assert_eq!(question.reply(&q, None)[..8], [7, 7, 0x81, 0x83, 0, 1, 0, 0]);
        // The longest name and too many addresses still fit.
        let label = |n: u8| [&[n][..], &vec![b'a'; n.into()]].concat();
        let name = |last| [label(63), label(63), label(63), label(last), vec![0]].concat();
        assert!(Question::parse(&query(&name(62), 1)).is_none());
        let q = query(&name(61), 1);
        assert!(Question::parse(&q).unwrap().reply(&q, Some(vec![GUEST; 99])).len() <= 512);
    }

    #[test]
    fn dns_hides_local_addresses() {
        let q = query(b"\x09localhost\0", 1);
        assert_eq!(Question::parse(&q).unwrap().look_up(true), Some(vec![]));
        let v6 = query(b"\x09localhost\0", 28);
        assert_eq!(Question::parse(&v6).unwrap().look_up(true), Some(vec![]));
    }

    #[test]
    fn bad_dns_queries_are_ignored() {
        let good = query(b"\x03foo\x03bar\0", 1);
        assert!(Question::parse(&good).is_some());
        for end in 0..good.len() {
            assert!(Question::parse(&good[..end]).is_none(), "{end}");
        }
        assert!(Question::parse(&query(b"\xc0\x0c", 1)).is_none()); // a pointer
        assert!(Question::parse(&query(b"\x03a.b\0", 1)).is_none());
        let mut reply = good;
        reply[2] |= 0x80;
        assert!(Question::parse(&reply).is_none());
    }
}
