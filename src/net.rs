// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The network: other programs connect to Glint, or Glint connects to them.
//!
//! One thread does everything, a few dozen times per second and without ever waiting. A program that does not read
//! what it gets is disconnected before it costs memory.

use crate::aircraft::Message;
use crate::dsp::Frame;
use crate::output::{self, heartbeat, BeastReader, Reducer};
use crate::stats::Traffic;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// What is spoken on a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// Glint sends messages in the Beast format.
    BeastOut,
    /// The same, but fewer messages, for servers that collect them from many stations.
    BeastReducedOut,
    /// Glint sends messages as text.
    AvrOut,
    /// Glint sends decoded values as text.
    BaseStationOut,
    /// Another program sends messages or results of multilateration in the Beast format.
    BeastIn,
}

impl Protocol {
    /// The protocols that messages go out in, in the order of [`Network::outgoing`].
    const OUT: [Self; 4] = [Self::BeastOut, Self::BeastReducedOut, Self::AvrOut, Self::BaseStationOut];

    fn heartbeat(self) -> &'static [u8] {
        match self {
            Self::BeastOut | Self::BeastReducedOut => heartbeat::BEAST,
            Self::AvrOut => heartbeat::AVR,
            Self::BaseStationOut => heartbeat::BASE_STATION,
            Self::BeastIn => &[],
        }
    }
}

/// From where programs may connect to a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// From every computer that can reach this one.
    Everywhere,
    /// Only from this computer.
    Here,
    /// Through this address of the computer.
    At(IpAddr),
}

/// A server that Glint connects to by itself, again and again if necessary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Name or address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// What is spoken there.
    pub protocol: Protocol,
    /// Tells the server which station this is.
    pub identity: Option<String>,
}

struct Connector {
    target: Target,
    /// Whether one of the clients belongs to it.
    connected: bool,
    /// The next attempt.
    next: Instant,
    /// The attempt that is being made.
    attempt: Option<Receiver<io::Result<TcpStream>>>,
    /// Problems are only reported once.
    failing: bool,
}

struct Client {
    stream: TcpStream,
    peer: String,
    protocol: Protocol,
    /// What the other side has not taken yet.
    waiting: Vec<u8>,
    reader: BeastReader,
    last_sent: Instant,
    /// When something came from the other side.
    last_heard: Instant,
    /// The connector it belongs to.
    connector: Option<usize>,
}

/// A message that has come in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Incoming {
    bytes: [u8; 14],
    length: usize,
    /// Its strength as a fraction of the power that fills the converter, 0 if it is not known.
    pub signal: f32,
    /// Whether it is a result of multilateration instead of a message.
    pub multilateration: bool,
}

impl Incoming {
    /// The 7 or 14 bytes of the frame.
    pub fn frame(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// All connections.
pub struct Network {
    listeners: Vec<(TcpListener, Protocol)>,
    connectors: Vec<Connector>,
    clients: Vec<Client>,
    /// What has to go out next, for each of [`Protocol::OUT`].
    outgoing: [Vec<u8>; 4],
    reducer: Reducer,
    /// When somebody was last told that there is no room.
    refused: Option<Instant>,
    buffer: Box<[u8]>,
    /// Messages that have come in. Whoever deals with them takes them out.
    pub inbox: Vec<Incoming>,
    /// What came in and went out since somebody has replaced this.
    pub traffic: Traffic,
}

impl Default for Network {
    fn default() -> Self {
        Self::new(0.5)
    }
}

impl Network {
    /// So many programs may get messages. Those that send some have places of their own, so that neither kind can keep
    /// the other one out. Servers that Glint connects to by itself always have a place.
    const MOST_READERS: usize = 64;
    /// So many programs may send messages.
    const MOST_SENDERS: usize = 32;
    /// If there is no room, a program that has not sent anything for so long gives its place to a new one. Its computer may
    /// be gone without a word, and nothing else would ever tell. Otherwise silence is fine: at night, MLAT has no results.
    const DORMANT: Duration = Duration::from_secs(600);
    /// The log tells at most this often that there is no room.
    const REMINDER: Duration = Duration::from_secs(60);
    /// At most so much is kept for a client that is slow: some 20 seconds of busy traffic.
    const MOST_WAITING: usize = 256 * 1024;
    /// After so long without a message, a sign of life.
    const SILENCE: Duration = Duration::from_secs(30);
    const RETRY: Duration = Duration::from_secs(30);
    const PATIENCE: Duration = Duration::from_secs(10);

    /// No connections yet. `interval` is the shortest time in seconds between two messages of the same kind from
    /// the same aircraft for [`Protocol::BeastReducedOut`].
    pub fn new(interval: f64) -> Self {
        Self {
            listeners: Vec::new(),
            connectors: Vec::new(),
            clients: Vec::new(),
            outgoing: Default::default(),
            reducer: Reducer::new(interval),
            refused: None,
            buffer: vec![0; 16 * 1024].into_boxed_slice(),
            inbox: Vec::new(),
            traffic: Traffic::default(),
        }
    }

    /// Lets other programs connect to this port. Returns the port, which the system chooses if it is 0.
    pub fn listen(&mut self, access: Access, port: u16, protocol: Protocol) -> io::Result<u16> {
        let listener = match access {
            Access::At(address) => TcpListener::bind((address, port)),
            Access::Here => TcpListener::bind((Ipv4Addr::LOCALHOST, port)),
            // This takes connections of both kinds. Computers without the new kind need the old one.
            Access::Everywhere => TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).or_else(|error| match error.kind() {
                ErrorKind::AddrInUse | ErrorKind::PermissionDenied => Err(error),
                _ => TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)),
            }),
        }?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        self.listeners.push((listener, protocol));
        if access == Access::Here {
            // The same for the new kind of address, which not every computer has.
            match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
                Ok(listener) => {
                    listener.set_nonblocking(true)?;
                    self.listeners.push((listener, protocol));
                }
                Err(error) if error.kind() == ErrorKind::AddrInUse => return Err(error),
                Err(_) => {}
            }
        }
        Ok(port)
    }

    /// Connects to a server, and stays connected to it.
    pub fn connect(&mut self, target: Target) {
        self.connectors.push(Connector { target, connected: false, next: Instant::now(), attempt: None, failing: false });
    }

    /// How many programs are connected.
    pub fn clients(&self) -> usize {
        self.clients.len()
    }

    fn wanted(&self, protocol: Protocol) -> bool {
        self.clients.iter().any(|client| client.protocol == protocol)
    }

    /// Notes down a message for everybody who wants it. It goes out with the next [`Network::serve`]. `received` is
    /// when the frame arrived.
    pub fn send(&mut self, frame: &Frame, message: &Message, received: SystemTime) {
        self.send_bytes(frame.bytes(), frame.timestamp(), frame.signal, message, received);
    }

    /// The same for a message that has not come from the antenna. `timestamp` counts at 12 MHz.
    pub fn send_bytes(&mut self, frame: &[u8], timestamp: u64, signal: f32, message: &Message, received: SystemTime) {
        for (index, protocol) in Protocol::OUT.into_iter().enumerate() {
            if !self.wanted(protocol) {
                continue;
            }
            let out = &mut self.outgoing[index];
            match protocol {
                Protocol::BeastOut => output::beast(out, timestamp, signal, frame),
                Protocol::BeastReducedOut => {
                    if self.reducer.passes(message, frame, timestamp) {
                        output::beast(out, timestamp, signal, frame);
                    }
                }
                Protocol::AvrOut => output::avr(out, frame),
                Protocol::BaseStationOut => output::base_station(out, message, frame, received, SystemTime::now()),
                Protocol::BeastIn => {}
            }
        }
    }

    /// Does everything that can be done right now: takes new connections, reads and writes.
    pub fn serve(&mut self, now: Instant) {
        self.accept(now);
        self.reach_out(now);
        let mut index = 0;
        while index < self.clients.len() {
            let alive = self.read(index, now) && self.write(index, now);
            if alive {
                index += 1;
                continue;
            }
            let client = self.clients.swap_remove(index);
            if let Some(connector) = client.connector.map(|index| &mut self.connectors[index]) {
                eprintln!("lost the connection to {}", client.peer);
                (connector.connected, connector.next) = (false, now + Self::RETRY);
            }
        }
        self.outgoing.iter_mut().for_each(Vec::clear);
    }

    /// Forgets what is not needed any more. `tick` is the current time.
    pub fn tidy(&mut self, tick: u64) {
        self.reducer.tidy(tick);
    }

    fn accept(&mut self, now: Instant) {
        for (listener, protocol) in &self.listeners {
            // Errors of a single connection are none of our business. There is nothing to do or an attempt fails.
            while let Ok((stream, peer)) = listener.accept() {
                let sends = *protocol == Protocol::BeastIn;
                let alike = |client: &Client| client.connector.is_none() && (client.protocol == Protocol::BeastIn) == sends;
                let most = if sends { Self::MOST_SENDERS } else { Self::MOST_READERS };
                if self.clients.iter().filter(|client| alike(client)).count() >= most {
                    let dormant = |client: &Client| sends && alike(client) && now.duration_since(client.last_heard) >= Self::DORMANT;
                    let quietest = self.clients.iter().enumerate().filter(|(_, client)| dormant(client)).min_by_key(|(_, client)| client.last_heard);
                    if let Some(index) = quietest.map(|(index, _)| index) {
                        self.clients.swap_remove(index);
                    } else {
                        if self.refused.is_none_or(|last| now.duration_since(last) >= Self::REMINDER) {
                            let what = if sends { "send" } else { "take" };
                            eprintln!("no room for {peer}: {most} programs {what} messages already");
                            self.refused = Some(now);
                        }
                        continue;
                    }
                }
                if let Ok(client) = Client::new(stream, peer.to_string(), *protocol, now) {
                    self.clients.push(client);
                }
            }
        }
    }

    /// Connects to the servers that are not connected. Finding and reaching them may take long, so that a thread of
    /// its own does it.
    fn reach_out(&mut self, now: Instant) {
        for (index, connector) in self.connectors.iter_mut().enumerate() {
            let result = match &connector.attempt {
                None if connector.connected || now < connector.next => continue,
                None => {
                    let (sender, receiver) = sync_channel(1);
                    let (host, port) = (connector.target.host.clone(), connector.target.port);
                    let attempt = move || {
                        // Nobody waits for the answer if the program ends meanwhile.
                        let _ = sender.send(reach(&host, port));
                    };
                    connector.attempt = thread::Builder::new().stack_size(128 * 1024).spawn(attempt).ok().map(|_| receiver);
                    connector.next = now + Self::RETRY;
                    continue;
                }
                Some(attempt) => match attempt.try_recv() {
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => Err(io::Error::other("the attempt was given up")),
                    Ok(result) => result,
                },
            };
            (connector.attempt, connector.next) = (None, now + Self::RETRY);
            let Target { host, port, protocol, identity } = &connector.target;
            match result.and_then(|stream| Client::new(stream, format!("{host}:{port}"), *protocol, now)) {
                Ok(mut client) => {
                    eprintln!("connected to {host}:{port}");
                    if let Some(identity) = identity {
                        output::beast_identity(&mut client.waiting, identity);
                    }
                    client.connector = Some(index);
                    self.clients.push(client);
                    (connector.connected, connector.failing) = (true, false);
                }
                Err(error) if !connector.failing => {
                    eprintln!("cannot connect to {host}:{port}: {error}. Glint keeps trying");
                    connector.failing = true;
                }
                Err(_) => {}
            }
        }
    }

    /// Reads what a client has sent. Returns whether it is still there.
    fn read(&mut self, index: usize, now: Instant) -> bool {
        let client = &mut self.clients[index];
        // Others must have their turn, too.
        for _ in 0..8 {
            match client.stream.read(&mut self.buffer) {
                Ok(0) => return false,
                Ok(count) if client.protocol == Protocol::BeastIn => {
                    self.traffic.bytes_in += count as u64;
                    client.last_heard = now;
                    let inbox = &mut self.inbox;
                    client.reader.read(&self.buffer[..count], |received| {
                        let mut bytes = [0; 14];
                        bytes[..received.frame.len()].copy_from_slice(received.frame);
                        inbox.push(Incoming { bytes, length: received.frame.len(), signal: received.signal, multilateration: received.source.is_some() });
                    });
                }
                // Some programs send settings for the receiver. There is nothing to set.
                Ok(count) => self.traffic.bytes_in += count as u64,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return true,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }

    /// Writes what is new for a client, and what it has not taken before. Returns whether it is still there.
    fn write(&mut self, index: usize, now: Instant) -> bool {
        let client = &mut self.clients[index];
        let new: &[u8] = Protocol::OUT.iter().position(|protocol| *protocol == client.protocol).map_or(&[], |protocol| &self.outgoing[protocol]);
        let new = if new.is_empty() && client.waiting.is_empty() && now.duration_since(client.last_sent) >= Self::SILENCE { client.protocol.heartbeat() } else { new };
        let mut sent = 0;
        // First what has been waiting, then what is new. In between, the client may be full.
        while !client.waiting.is_empty() || sent < new.len() {
            let old = !client.waiting.is_empty();
            match client.stream.write(if old { &client.waiting } else { &new[sent..] }) {
                Ok(0) => return false,
                Ok(count) => {
                    client.last_sent = now;
                    self.traffic.bytes_out += count as u64;
                    if old {
                        client.waiting.drain(..count);
                    } else {
                        sent += count;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    client.waiting.extend_from_slice(&new[sent..]);
                    if client.waiting.len() > Self::MOST_WAITING {
                        eprintln!("{} does not read what it asked for. Disconnected", client.peer);
                        return false;
                    }
                    return true;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        // Memory that was needed for a short time goes back.
        if client.waiting.capacity() > 4096 {
            client.waiting = Vec::new();
        }
        true
    }
}

impl Client {
    fn new(stream: TcpStream, peer: String, protocol: Protocol, now: Instant) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        // Everything that belongs together is written at once anyway.
        stream.set_nodelay(true)?;
        Ok(Self { stream, peer, protocol, waiting: Vec::new(), reader: BeastReader::default(), last_sent: now, last_heard: now, connector: None })
    }
}

/// Connects to the first address of a host that answers.
fn reach(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last = io::Error::new(ErrorKind::NotFound, "no address found");
    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    for address in addresses {
        match TcpStream::connect_timeout(&address, Network::PATIENCE) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = error,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::Report;
    use crate::synth::frames;

    const LOCAL: Access = Access::At(IpAddr::V4(Ipv4Addr::LOCALHOST));

    fn message(frame: &[u8]) -> Message {
        Message { address: 0x40_621D, icao: true, report: Report::read(frame), place: None }
    }

    /// Serves until this is true, for a few seconds at most.
    fn until(network: &mut Network, mut done: impl FnMut(&mut Network) -> bool) {
        for _ in 0..1000 {
            network.serve(Instant::now());
            if done(network) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("nothing happened");
    }

    fn read(stream: &mut TcpStream, count: usize) -> Vec<u8> {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut data = vec![0; count];
        stream.read_exact(&mut data).unwrap();
        data
    }

    #[test]
    fn everybody_gets_messages_in_his_format() {
        let mut network = Network::default();
        let mut clients: Vec<(TcpStream, Protocol)> = Protocol::OUT
            .into_iter()
            .flat_map(|protocol| {
                let port = network.listen(LOCAL, 0, protocol).unwrap();
                [0, 1].map(|_| (TcpStream::connect(("127.0.0.1", port)).unwrap(), protocol))
            })
            .collect();
        until(&mut network, |network| network.clients() == 8);
        let frame = frames::squitter(17, 5, 0x40_621D, frames::callsign("GLT42"));
        // The second one comes too soon for those who want fewer messages.
        for timestamp in [12_000_000, 12_000_100] {
            network.send_bytes(&frame, timestamp, 0.25, &message(&frame), SystemTime::now());
        }
        network.serve(Instant::now());
        let mut beast = Vec::new();
        output::beast(&mut beast, 12_000_000, 0.25, &frame);
        for (stream, protocol) in &mut clients {
            match protocol {
                Protocol::BeastOut => assert!(read(stream, 2 * beast.len()).starts_with(&beast)),
                Protocol::BeastReducedOut => {
                    assert_eq!(read(stream, beast.len()), beast);
                    stream.set_nonblocking(true).unwrap();
                    assert_eq!(stream.read(&mut [0; 10]).unwrap_err().kind(), ErrorKind::WouldBlock);
                }
                Protocol::AvrOut => {
                    let text = String::from_utf8(read(stream, 62)).unwrap();
                    assert!(text.starts_with("*8D40621D") && text.ends_with(";\n"), "{text}");
                }
                _ => assert!(read(stream, 60).starts_with(b"MSG,1,1,1,40621D,1,")),
            }
        }
        assert!(network.traffic.bytes_out > 0);
        // Who leaves is forgotten.
        clients.clear();
        until(&mut network, |network| network.clients() == 0);
    }

    #[test]
    fn messages_come_in() {
        let mut network = Network::default();
        let port = network.listen(LOCAL, 0, Protocol::BeastIn).unwrap();
        let mut feeder = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut data = Vec::new();
        output::beast(&mut data, 0xFF00_4D4C_4154, 0.0, &frames::squitter(18, 2, 0x40_621D, 0));
        output::beast(&mut data, 5, 0.25, &frames::all_call(0x40_621D));
        feeder.write_all(&data).unwrap();
        until(&mut network, |network| network.inbox.len() == 2);
        let received: Vec<_> = network.inbox.iter().map(|message| (message.frame().len(), message.multilateration)).collect();
        assert_eq!(received, [(14, true), (7, false)]);
        assert_eq!(network.traffic, Traffic { bytes_in: data.len() as u64, ..Traffic::default() });
    }

    #[test]
    fn it_connects_to_servers_and_introduces_itself() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut network = Network::default();
        let target = Target { host: "localhost".to_owned(), port: server.local_addr().unwrap().port(), protocol: Protocol::BeastReducedOut, identity: Some("0000-1111".to_owned()) };
        network.connect(target.clone());
        until(&mut network, |network| network.clients() == 1);
        let (mut stream, _) = server.accept().unwrap();
        network.serve(Instant::now());
        assert_eq!(read(&mut stream, 11), [&[0x1A, 0xE4][..], b"0000-1111"].concat());
        // It comes back after a while.
        drop(stream);
        until(&mut network, |network| network.clients() == 0);
        network.connectors[0].next = Instant::now();
        until(&mut network, |network| network.clients() == 1);
        // A server that does not exist stops nothing.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        network.connect(Target { port: closed, ..target });
        until(&mut network, |network| network.connectors[1].failing);
        assert_eq!(network.clients(), 1);
    }

    #[test]
    fn a_client_that_does_not_read_costs_little() {
        let mut network = Network::default();
        let port = network.listen(LOCAL, 0, Protocol::BeastOut).unwrap();
        let lazy = TcpStream::connect(("127.0.0.1", port)).unwrap();
        until(&mut network, |network| network.clients() == 1);
        let frame = frames::squitter(17, 5, 0x40_621D, 0);
        let mut most = 0;
        // The system itself keeps a few megabytes.
        for _ in 0..4000 {
            for timestamp in 0..200 {
                network.send_bytes(&frame, timestamp, 0.25, &message(&frame), SystemTime::now());
            }
            network.serve(Instant::now());
            let Some(client) = network.clients.first() else { break };
            most = most.max(client.waiting.capacity());
        }
        assert_eq!(network.clients(), 0);
        assert!(most <= 2 * Network::MOST_WAITING, "{most}");
        drop(lazy);
    }

    /// All of 127.0.0.0/8 is this computer. So 127.0.0.2 tells whether a port is open at other addresses, too.
    #[test]
    fn a_port_for_this_computer_only() {
        let mut network = Network::default();
        let here = network.listen(Access::Here, 0, Protocol::BeastIn).unwrap();
        let everywhere = network.listen(Access::Everywhere, 0, Protocol::BeastOut).unwrap();
        let _clients = [TcpStream::connect(("127.0.0.1", here)).unwrap(), TcpStream::connect(("127.0.0.2", everywhere)).unwrap()];
        until(&mut network, |network| network.clients() == 2);
        assert_eq!(TcpStream::connect(("127.0.0.2", here)).unwrap_err().kind(), ErrorKind::ConnectionRefused);
        // Both kinds of address, if the computer has both.
        if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            let _client = TcpStream::connect((Ipv6Addr::LOCALHOST, here)).unwrap();
            until(&mut network, |network| network.clients() == 3);
        }
    }

    #[test]
    fn there_is_room_for_both_kinds() {
        let mut network = Network::default();
        let (out, reduced) = (network.listen(LOCAL, 0, Protocol::BeastOut).unwrap(), network.listen(LOCAL, 0, Protocol::BeastReducedOut).unwrap());
        let input = network.listen(LOCAL, 0, Protocol::BeastIn).unwrap();
        let connect = |port| TcpStream::connect(("127.0.0.1", port)).unwrap();
        // All ports that send share their places.
        let _readers: Vec<_> = (0..Network::MOST_READERS).map(|index| connect(if index % 2 == 0 { out } else { reduced })).collect();
        until(&mut network, |network| network.clients() == Network::MOST_READERS);
        let closed = |stream: &mut TcpStream| {
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            matches!(stream.read(&mut [0; 10]), Ok(0))
        };
        let mut late = connect(out);
        until(&mut network, |network| network.refused.is_some());
        assert!(closed(&mut late));
        // Senders still have theirs, and so have servers that Glint connects to.
        let mut senders: Vec<_> = (0..Network::MOST_SENDERS).map(|_| connect(input)).collect();
        until(&mut network, |network| network.clients() == Network::MOST_READERS + Network::MOST_SENDERS);
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        network.connect(Target { host: "127.0.0.1".to_owned(), port: server.local_addr().unwrap().port(), protocol: Protocol::BeastOut, identity: None });
        until(&mut network, |network| network.clients() == Network::MOST_READERS + Network::MOST_SENDERS + 1);
        // While the others are quiet for a short time only, nobody has to go.
        network.refused = None;
        let mut late = connect(input);
        until(&mut network, |network| network.refused.is_some());
        assert!(closed(&mut late));
        // After a longer time, one of the quiet ones makes room. Never one that sends.
        let soon = Instant::now() + Network::DORMANT;
        let mut message = Vec::new();
        output::beast(&mut message, 5, 0.25, &frames::all_call(0x40_621D));
        senders[0].write_all(&message).unwrap();
        for _ in 0..1000 {
            network.serve(soon);
            if !network.inbox.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let mut new = connect(input);
        new.write_all(&message).unwrap();
        for _ in 0..1000 {
            network.serve(soon);
            if network.inbox.len() == 2 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((network.inbox.len(), network.clients()), (2, Network::MOST_READERS + Network::MOST_SENDERS + 1));
        senders[0].write_all(&message).unwrap();
        until(&mut network, |network| network.inbox.len() == 3);
    }

    #[test]
    fn signs_of_life() {
        let mut network = Network::default();
        let port = network.listen(LOCAL, 0, Protocol::AvrOut).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        until(&mut network, |network| network.clients() == 1);
        network.serve(Instant::now() + Duration::from_secs(29));
        network.serve(Instant::now() + Duration::from_secs(31));
        assert_eq!(read(&mut client, 7), b"*0000;\n");
    }
}
