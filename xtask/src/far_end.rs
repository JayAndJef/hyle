//! The computer at the other end of the network cable, for tests.
//!
//! It is a part of `xtask`, and QEMU hands every packet of the virtual network card to it through
//! a socket on this computer. **So no test ever sends anything to a real network,** and the result
//! never depends on one.
//!
//! It gives Hyle an address with DHCP, knows a few names, answers `ping`, and has a web server that
//! gives good and bad answers. It can also lose packets, and connect to Hyle. TCP comes from
//! `smoltcp`, as in Hyle. DHCP and DNS are written by hand here, so that a mistake in the library
//! does not hide itself.

use std::collections::VecDeque;
use std::fs;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant as Moment;
use smoltcp::wire::{EthernetAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address};

use crate::Result;
use crate::disk::noise;

/// The number of this card.
const OWN_CARD: [u8; 6] = [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02];

/// The own address, which is also that of the router and the name server.
const OWN: [u8; 4] = [10, 0, 2, 2];

/// The address that Hyle gets.
pub const HYLE: [u8; 4] = [10, 0, 2, 15];

/// How long a packet waits for room at QEMU. Hyle takes new ones within some milliseconds.
const ROOM: Option<Duration> = Some(Duration::from_millis(200));

/// The largest packet, with its 14 bytes of Ethernet.
const LARGEST: usize = 1_514;

/// How many connections the web server serves at the same time.
const SERVED: usize = 8;

/// How many bytes `/large` has.
pub const LARGE: usize = 4 << 20;

/// What `/hello` says.
pub const HELLO: &str = "hello from the other end";

/// How long a stranger waits for everything together.
const STRANGER: Duration = Duration::from_secs(20);

/// The computer at the other end. It is gone when this is dropped.
pub struct FarEnd {
    /// What this side and the thread share.
    shared: Arc<Shared>,
    /// Does the work.
    thread: Option<JoinHandle<()>>,
}

/// What the test and the thread share.
#[derive(Default)]
struct Shared {
    /// The thread shall end.
    is_over: AtomicBool,
    /// The rest.
    state: Mutex<State>,
}

/// What the test can change and read.
#[derive(Default)]
struct State {
    /// Of 1,000 packets in each direction, how many get lost.
    lost: u32,
    /// The strangers who want to connect.
    strangers: Vec<Wish>,
    /// Packets to send as they are.
    raw: VecDeque<Vec<u8>>,
    /// How many packets have arrived.
    packets: usize,
    /// How many bytes the web server has received.
    received: usize,
    /// The port of the last one who has sent something to the web server.
    visitor: u16,
    /// How often Hyle has got an address.
    leases: usize,
    /// The names for which it has asked.
    names: Vec<String>,
    /// What Hyle may never send.
    trouble: Vec<String>,
}

/// Somebody who wants to connect to Hyle.
struct Wish {
    /// The port there.
    port: u16,
    /// What to send.
    bytes: Vec<u8>,
    /// Where the answer goes.
    answer: Sender<Result<Vec<u8>>>,
}

impl Shared {
    /// Returns the shared state. A test that has panicked does not matter here.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl FarEnd {
    /// Plugs in the cable. QEMU sends from the socket `hyle` to the socket `own`, and both are
    /// made anew.
    ///
    /// # Errors
    /// Fails if the socket cannot be made.
    pub fn start(own: &Path, hyle: &Path) -> Result<Self> {
        for path in [own, hyle] {
            // QEMU makes its own, and refuses if there is an old one.
            let _ = fs::remove_file(path);
        }
        let failed = |e| format!("cannot open {}: {e}", own.display());
        let socket = UnixDatagram::bind(own).map_err(failed)?;
        let wait = Some(Duration::from_millis(1));
        socket.set_read_timeout(wait).map_err(failed)?;
        socket.set_write_timeout(ROOM).map_err(failed)?;
        let shared = Arc::<Shared>::default();
        let mut computer = Computer::new(socket, hyle.to_owned(), Arc::clone(&shared));
        let thread = thread::spawn(move || {
            while !computer.shared.is_over.load(Ordering::Relaxed) {
                computer.work();
            }
        });
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Of 1,000 packets, so many get lost from now on, in both directions.
    pub fn lose(&self, lost: u32) {
        self.shared.state().lost = lost;
    }

    /// Sends these packets as they are, whatever is in them.
    pub fn send_raw(&self, packets: impl IntoIterator<Item = Vec<u8>>) {
        self.shared.state().raw.extend(packets);
    }

    /// Returns how many packets of [`send_raw`](Self::send_raw) are still waiting.
    pub fn waiting(&self) -> usize {
        self.shared.state().raw.len()
    }

    /// Connects to a port of Hyle, sends the bytes and the end, and returns what comes until the
    /// end. The result arrives as soon as it is there.
    pub fn connect(&self, port: u16, bytes: &[u8]) -> Receiver<Result<Vec<u8>>> {
        let (answer, result) = mpsc::channel();
        self.shared.state().strangers.push(Wish {
            port,
            bytes: bytes.to_vec(),
            answer,
        });
        result
    }

    /// Returns how many packets of Hyle have arrived.
    pub fn packets(&self) -> usize {
        self.shared.state().packets
    }

    /// Returns how many bytes the web server has received.
    pub fn received(&self) -> usize {
        self.shared.state().received
    }

    /// Returns the port in Hyle of the last one who has sent something to the web server.
    pub fn visitor(&self) -> u16 {
        self.shared.state().visitor
    }

    /// Returns how often Hyle has got an address.
    pub fn leases(&self) -> usize {
        self.shared.state().leases
    }

    /// Returns the names for which Hyle has asked, in small letters, and forgets them.
    pub fn take_names(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.state().names)
    }

    /// Checks that Hyle has sent nothing that no computer may send.
    ///
    /// # Errors
    /// Says what it was.
    pub fn check(&self) -> Result {
        let state = self.shared.state();
        match state.trouble.first() {
            None => Ok(()),
            Some(first) => Err(format!(
                "Hyle has sent {} wrong packets, the first one: {first}",
                state.trouble.len()
            )),
        }
    }
}

impl Drop for FarEnd {
    fn drop(&mut self) {
        self.shared.is_over.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // If it has panicked, the test has failed at the missing answers already.
            let _ = thread.join();
        }
    }
}

/// Everything that the thread has.
struct Computer {
    /// What it shares with the test.
    shared: Arc<Shared>,
    /// The way to QEMU.
    card: Card,
    /// TCP/IP.
    interface: Interface,
    /// All connections.
    sockets: SocketSet<'static>,
    /// When it was turned on.
    start: Instant,
    /// Where DHCP arrives.
    dhcp: SocketHandle,
    /// Where questions for names arrive.
    dns: SocketHandle,
    /// The connections of the web server.
    web: Vec<Visitor>,
    /// The strangers who are connected to Hyle.
    strangers: Vec<Stranger>,
    /// What `/large` has.
    large: Arc<[u8]>,
    /// The next port of a stranger.
    port: u16,
}

/// The network card of this side.
struct Card {
    /// The way to QEMU.
    socket: UnixDatagram,
    /// Where QEMU listens.
    hyle: PathBuf,
    /// What has arrived.
    arrived: VecDeque<Vec<u8>>,
    /// Chooses which packets get lost.
    dice: u64,
    /// Of 1,000 packets, how many get lost.
    lost: u32,
}

impl Card {
    /// Says whether the next packet gets lost.
    fn loses(&mut self) -> bool {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        self.dice % 1_000 < u64::from(self.lost)
    }

    /// Sends a packet, and waits for a moment if QEMU has no room. If it is not there or takes nothing
    /// at all, the packet is lost, as with a real cable.
    fn send(&mut self, packet: &[u8]) {
        if !self.loses() {
            let _ = self.socket.set_nonblocking(false);
            let _ = self.socket.send_to(packet, &self.hyle);
        }
    }

    /// Takes what has arrived. If that is nothing, it waits for a moment.
    fn fetch(&mut self) {
        let mut buffer = [0; 2_048];
        while self.arrived.len() < 64 {
            let Ok(size) = self.socket.recv(&mut buffer) else {
                return;
            };
            if !self.loses() {
                self.arrived.push_back(buffer[..size].to_vec());
            }
            if self.arrived.len() == 1 {
                // The next ones are there already, or nothing waits for them.
                let _ = self.socket.set_nonblocking(true);
            }
        }
    }
}

/// A packet that has arrived.
struct Arrived(Vec<u8>);

impl phy::RxToken for Arrived {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, read: F) -> R {
        read(&self.0)
    }
}

/// Room for a packet to send.
struct Room<'a>(&'a mut Card);

impl phy::TxToken for Room<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, size: usize, write: F) -> R {
        let mut packet = vec![0; size];
        let result = write(&mut packet);
        self.0.send(&packet);
        result
    }
}

impl phy::Device for Card {
    type RxToken<'a> = Arrived;
    type TxToken<'a> = Room<'a>;

    fn receive(&mut self, _: Moment) -> Option<(Arrived, Room<'_>)> {
        let packet = self.arrived.pop_front()?;
        Some((Arrived(packet), Room(self)))
    }

    fn transmit(&mut self, _: Moment) -> Option<Room<'_>> {
        Some(Room(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = LARGEST;
        capabilities
    }
}

/// A connection of the web server.
struct Visitor {
    /// The connection.
    socket: SocketHandle,
    /// The request, as far as it has arrived.
    request: Vec<u8>,
    /// The answer, as soon as the request is complete.
    answer: Option<Answer>,
}

/// What the web server answers.
struct Answer {
    /// The status, the headers, and what follows.
    bytes: Vec<u8>,
    /// How many of them were sent.
    sent: usize,
    /// What comes after them.
    end: End,
}

/// How an answer ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// In the proper way.
    Close,
    /// The connection is broken off.
    Break,
    /// Never.
    Never,
}

/// Somebody who is connected to Hyle.
struct Stranger {
    /// The connection.
    socket: SocketHandle,
    /// What is still to be sent.
    bytes: Vec<u8>,
    /// What has arrived.
    got: Vec<u8>,
    /// The connection was open at some time.
    was_open: bool,
    /// Hyle has said that nothing more comes.
    has_end: bool,
    /// When it gives up.
    until: Instant,
    /// Where the answer goes.
    answer: Sender<Result<Vec<u8>>>,
}

/// Returns a new connection that nobody uses.
fn connection() -> tcp::Socket<'static> {
    let buffer = || tcp::SocketBuffer::new(vec![0; 65_535]);
    tcp::Socket::new(buffer(), buffer())
}

/// Returns a socket for packets to this port.
fn packets_to(port: u16) -> udp::Socket<'static> {
    let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0; 16_384]);
    let mut socket = udp::Socket::new(buffer(), buffer());
    let result = socket.bind(port);
    debug_assert!(result.is_ok(), "the port is 0, or the socket is in use");
    socket
}

impl Computer {
    /// Turns it on.
    fn new(socket: UnixDatagram, hyle: PathBuf, shared: Arc<Shared>) -> Self {
        let mut card = Card {
            socket,
            hyle,
            arrived: VecDeque::new(),
            dice: 0x9e37_79b9_7f4a_7c15,
            lost: 0,
        };
        let mut config = Config::new(EthernetAddress(OWN_CARD).into());
        config.random_seed = 7;
        let mut interface = Interface::new(config, &mut card, Moment::ZERO);
        interface.update_ip_addrs(|addresses| {
            let own = IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(OWN)), 24);
            // There is room for more than one.
            let _ = addresses.push(own);
        });
        let mut sockets = SocketSet::new(Vec::new());
        Self {
            shared,
            card,
            interface,
            start: Instant::now(),
            dhcp: sockets.add(packets_to(67)),
            dns: sockets.add(packets_to(53)),
            web: Vec::from_iter((0..SERVED).map(|_| Visitor {
                socket: sockets.add(connection()),
                request: Vec::new(),
                answer: None,
            })),
            sockets,
            strangers: Vec::new(),
            large: noise(LARGE).into(),
            port: 50_000,
        }
    }

    /// Does everything that there is to do, and waits for a moment if that is nothing.
    fn work(&mut self) {
        let _ = self.card.socket.set_nonblocking(false);
        self.card.fetch();
        let raw = {
            let mut state = self.shared.state();
            self.card.lost = state.lost;
            state.packets += self.card.arrived.len();
            for packet in &self.card.arrived {
                if let Some(trouble) = trouble_in(packet) {
                    state.trouble.push(trouble);
                }
            }
            let count = state.raw.len().min(32);
            state.raw.drain(..count).collect::<Vec<_>>()
        };
        for packet in raw {
            self.card.send(&packet);
        }
        let passed = self.start.elapsed().as_micros();
        let now = Moment::from_micros(i64::try_from(passed).unwrap_or(i64::MAX));
        self.interface.poll(now, &mut self.card, &mut self.sockets);
        self.give_addresses();
        self.answer_names();
        self.serve_visitors();
        self.serve_strangers();
        self.interface.poll(now, &mut self.card, &mut self.sockets);
    }

    /// Answers DHCP. Everybody gets the same address, because there is only one other computer.
    fn give_addresses(&mut self) {
        let socket = self.sockets.get_mut::<udp::Socket>(self.dhcp);
        while let Ok((question, _)) = socket.recv() {
            let Some((answer, is_final)) = lease(question) else {
                continue;
            };
            let everybody = IpEndpoint::new(Ipv4Address::BROADCAST.into(), 68);
            if socket.send_slice(&answer, everybody).is_ok() && is_final {
                self.shared.state().leases += 1;
            }
        }
    }

    /// Answers questions for names.
    fn answer_names(&mut self) {
        let socket = self.sockets.get_mut::<udp::Socket>(self.dns);
        while let Ok((question, from)) = socket.recv() {
            let Some((name, answer)) = resolve(question) else {
                continue;
            };
            self.shared.state().names.push(name);
            if let Some(answer) = answer {
                // If there is no room, Hyle asks again.
                let _ = socket.send_slice(&answer, from.endpoint);
            }
        }
    }

    /// Goes on with each connection of the web server.
    fn serve_visitors(&mut self) {
        for visitor in &mut self.web {
            let socket = self.sockets.get_mut::<tcp::Socket>(visitor.socket);
            if !socket.is_open() {
                visitor.request.clear();
                visitor.answer = None;
                // The port is not 0, and the connection is closed.
                let _ = socket.listen(80);
                continue;
            }
            if socket.can_recv() {
                let is_asking = visitor.answer.is_none();
                let count = socket.recv(|bytes| {
                    if is_asking {
                        visitor.request.extend_from_slice(bytes);
                    }
                    (bytes.len(), bytes.len())
                });
                let mut state = self.shared.state();
                state.received += count.unwrap_or(0);
                if let Some(end) = socket.remote_endpoint() {
                    state.visitor = end.port;
                }
            }
            let Some(answer) = &mut visitor.answer else {
                if visitor.request.windows(4).any(|four| four == b"\r\n\r\n") {
                    visitor.answer = Some(page(&visitor.request, &self.large));
                } else if !socket.may_recv() && socket.may_send() {
                    // It has gone away without a question.
                    socket.close();
                }
                continue;
            };
            if socket.can_send() {
                let sent = socket.send_slice(&answer.bytes[answer.sent..]);
                answer.sent += sent.unwrap_or(0);
            }
            if answer.sent == answer.bytes.len() {
                match answer.end {
                    End::Close => socket.close(),
                    End::Break if socket.send_queue() == 0 => socket.abort(),
                    End::Break | End::Never => {}
                }
            }
        }
    }

    /// Goes on with each stranger, and lets new ones begin.
    fn serve_strangers(&mut self) {
        let wishes = std::mem::take(&mut self.shared.state().strangers);
        for wish in wishes {
            let mut socket = connection();
            let to = (IpAddress::Ipv4(Ipv4Address::from(HYLE)), wish.port);
            self.port += 1;
            let result = socket.connect(self.interface.context(), to, self.port);
            if let Err(e) = result {
                let _ = wish.answer.send(Err(format!("cannot connect: {e}")));
                continue;
            }
            self.strangers.push(Stranger {
                socket: self.sockets.add(socket),
                bytes: wish.bytes,
                got: Vec::new(),
                was_open: false,
                has_end: false,
                until: Instant::now() + STRANGER,
                answer: wish.answer,
            });
        }
        let sockets = &mut self.sockets;
        self.strangers.retain_mut(|stranger| {
            let socket = sockets.get_mut::<tcp::Socket>(stranger.socket);
            let Some(result) = stranger.go_on(socket) else {
                return true;
            };
            // The test can have given up.
            let _ = stranger.answer.send(result);
            sockets.remove(stranger.socket);
            false
        });
    }
}

impl Stranger {
    /// Sends and takes what is possible. Returns the result when there is one.
    fn go_on(&mut self, socket: &mut tcp::Socket) -> Option<Result<Vec<u8>>> {
        if Instant::now() > self.until {
            return Some(Err(format!(
                "no end of the connection, after {} bytes",
                self.got.len()
            )));
        }
        // Once is not enough where the buffer begins again at its start.
        while socket.can_recv() {
            let _ = socket.recv(|bytes| {
                self.got.extend_from_slice(bytes);
                (bytes.len(), ())
            });
        }
        match socket.state() {
            tcp::State::SynSent | tcp::State::SynReceived => return None,
            // After the proper end, this side waits for late packets.
            tcp::State::TimeWait => return Some(Ok(std::mem::take(&mut self.got))),
            tcp::State::Closed if self.has_end => return Some(Ok(std::mem::take(&mut self.got))),
            tcp::State::Closed if !self.was_open => return Some(Err("refused".to_owned())),
            tcp::State::Closed => return Some(Err("broken off".to_owned())),
            tcp::State::CloseWait | tcp::State::Closing | tcp::State::LastAck => {
                self.was_open = true;
                self.has_end = true;
            }
            _ => self.was_open = true,
        }
        if socket.can_send() && !self.bytes.is_empty() {
            let sent = socket.send_slice(&self.bytes).unwrap_or(0);
            self.bytes.drain(..sent);
        }
        if self.bytes.is_empty() {
            socket.close();
        }
        None
    }
}

/// Returns the answer to a request, which ends with an empty line.
fn page(request: &[u8], large: &[u8]) -> Answer {
    let text = String::from_utf8_lossy(request);
    let mut words = text.split(' ');
    let (method, path) = (words.next(), words.next().unwrap_or_default());
    let hello = format!("{HELLO}\n");
    let whole = |status: &str, more: &str, body: &[u8]| {
        let size = body.len();
        let mut bytes =
            format!("HTTP/1.1 {status}\r\nContent-Length: {size}\r\n{more}\r\n").into_bytes();
        bytes.extend_from_slice(body);
        bytes
    };
    let mut end = End::Close;
    let bytes = match path {
        _ if method != Some("GET") => whole("405 Method Not Allowed", "", b""),
        "/hello" => whole("200 OK", "", hello.as_bytes()),
        "/large" => whole("200 OK", "", large),
        "/pieces" => {
            let mut bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            for piece in hello.as_bytes().chunks(7) {
                bytes.extend(format!("{:x}\r\n", piece.len()).into_bytes());
                bytes.extend_from_slice(piece);
                bytes.extend_from_slice(b"\r\n");
            }
            bytes.extend_from_slice(b"0\r\n\r\n");
            bytes
        }
        "/open" => format!("HTTP/1.1 200 OK\r\n\r\n{hello}").into_bytes(),
        "/moved" => whole("302 Found", "Location: /hello\r\n", b"moved\n"),
        "/round" => whole("302 Found", "Location: /round\r\n", b""),
        "/secret" => whole("301 Moved", "Location: https://hyle.test/\r\n", b""),
        "/short" => b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nonly this".to_vec(),
        "/broken" => {
            end = End::Break;
            let mut bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n".to_vec();
            bytes.extend(noise(5_000));
            bytes
        }
        "/silent" => {
            end = End::Never;
            Vec::new()
        }
        _ => whole("404 Not Found", "", b"nothing here\n"),
    };
    Answer {
        bytes,
        sent: 0,
        end,
    }
}

/// Returns the answer to a DHCP packet, and whether Hyle has the address after it. The format is in
/// RFC 2131, section 2, and RFC 2132.
fn lease(question: &[u8]) -> Option<(Vec<u8>, bool)> {
    const MAGIC: [u8; 4] = [99, 130, 83, 99];
    let is_question = question.first() == Some(&1) && question.get(236..240) == Some(&MAGIC);
    if !is_question {
        return None;
    }
    let mut options = &question[240..];
    let mut kind = None;
    while let [code, rest @ ..] = options {
        match (code, rest) {
            (0, _) => options = rest,
            (255, _) => break,
            (_, [size, rest @ ..]) => {
                let value = rest.get(..usize::from(*size))?;
                if *code == 53 {
                    kind = value.first().copied();
                }
                options = &rest[value.len()..];
            }
            _ => return None,
        }
    }
    // An offer for "discover", and a yes for "request".
    let answer = match kind? {
        1 => 2,
        3 => 5,
        _ => return None,
    };
    let mut packet = vec![0; 240];
    packet[..4].copy_from_slice(&[2, 1, 6, 0]);
    packet[4..8].copy_from_slice(&question[4..8]);
    packet[10..12].copy_from_slice(&question[10..12]);
    packet[16..20].copy_from_slice(&HYLE);
    packet[20..24].copy_from_slice(&OWN);
    packet[28..44].copy_from_slice(&question[28..44]);
    packet[236..].copy_from_slice(&MAGIC);
    let options: [(u8, &[u8]); 6] = [
        (53, &[answer]),
        (54, &OWN),
        // One day.
        (51, &86_400_u32.to_be_bytes()),
        (1, &[255, 255, 255, 0]),
        (3, &OWN),
        (6, &OWN),
    ];
    for (code, value) in options {
        packet.extend([code, value.len() as u8]);
        packet.extend_from_slice(value);
    }
    packet.push(255);
    Some((packet, answer == 5))
}

/// Returns the name for which somebody asks, in small letters, and the answer if there is one. The
/// format is in RFC 1035, section 4.
fn resolve(question: &[u8]) -> Option<(String, Option<Vec<u8>>)> {
    // One question, and no answer.
    if question.len() < 12 || question[2] & 0x80 != 0 || question[4..6] != [0, 1] {
        return None;
    }
    let mut parts = Vec::new();
    let mut place = 12;
    loop {
        let size = usize::from(*question.get(place)?);
        place += 1;
        if size == 0 {
            break;
        }
        let part = question.get(place..place + size)?;
        parts.push(String::from_utf8_lossy(part).to_lowercase());
        place += size;
    }
    let is_address = question.get(place..place + 4)? == [0, 1, 0, 1];
    let name = parts.join(".");
    let hosts: &[u8] = match name.as_str() {
        "hyle.test" | "alias.test" => &[2],
        "many.test" => &[2, 3, 4, 5, 6],
        _ => &[],
    };
    let code = match name.as_str() {
        "silent.test" => return Some((name, None)),
        "failing.test" => 2,
        _ if hosts.is_empty() => 3,
        _ => 0,
    };
    let hosts = if is_address { hosts } else { &[] };
    let is_alias = name == "alias.test" && is_address;
    let mut answer = question[..place + 4].to_vec();
    // An answer, to a question that wanted all steps done, by somebody who can do them.
    answer[2] = 0x80 | (question[2] & 1);
    answer[3] = 0x80 | code;
    answer[6..12].fill(0);
    answer[7] = hosts.len() as u8 + u8::from(is_alias);
    // The name is at the byte 12. For an alias, the real one comes in the first record.
    let mut pointer = [0xc0, 12];
    if is_alias {
        answer.extend(pointer);
        answer.extend([0, 5, 0, 1, 0, 0, 0, 60, 0, 11]);
        pointer[1] = answer.len() as u8;
        answer.extend(b"\x04hyle\x04test\0");
    }
    for host in hosts {
        answer.extend(pointer);
        answer.extend([0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 2, *host]);
    }
    Some((name, Some(answer)))
}

/// Returns what is wrong with a packet from Hyle, whatever is in it.
fn trouble_in(packet: &[u8]) -> Option<String> {
    let start = || format!("{:02x?}", &packet[..packet.len().min(60)]);
    if packet.len() < 14 || packet.len() > LARGEST {
        return Some(format!("{} bytes: {}", packet.len(), start()));
    }
    if packet[6..12] == OWN_CARD || packet[6] & 1 != 0 {
        return Some(format!("from a card that is not its own: {}", start()));
    }
    match packet[12..14] {
        [8, 6] => None,
        [8, 0] => {
            let ip = &packet[14..];
            if ip.len() < 20 {
                return Some(format!("a packet that is cut off: {}", start()));
            }
            let is_dhcp = ip[9] == 17 && ip.get(20..24) == Some(&[0, 68, 0, 67]);
            let is_own = ip[12..16] == HYLE || (ip[12..16] == [0; 4] && is_dhcp);
            (!is_own).then(|| format!("from an address that is not its own: {}", start()))
        }
        _ => Some(format!("a protocol that Hyle does not speak: {}", start())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a DHCP packet of this kind.
    fn dhcp(kind: u8) -> Vec<u8> {
        let mut packet = vec![0; 240];
        packet[..4].copy_from_slice(&[1, 1, 6, 0]);
        packet[4..8].copy_from_slice(&[1, 2, 3, 4]);
        packet[28..34].copy_from_slice(&[0x52, 0x54, 0, 0x12, 0x34, 0x56]);
        packet[236..].copy_from_slice(&[99, 130, 83, 99]);
        packet.extend([0, 53, 1, kind, 255]);
        packet
    }

    #[test]
    fn an_address_is_offered_and_given() {
        let (offer, is_final) = lease(&dhcp(1)).unwrap();
        assert!(!is_final);
        assert_eq!(offer[4..8], [1, 2, 3, 4]);
        assert_eq!(offer[16..20], HYLE);
        assert_eq!(offer[240..243], [53, 1, 2]);
        let (answer, is_final) = lease(&dhcp(3)).unwrap();
        assert!(is_final);
        assert_eq!(answer[240..243], [53, 1, 5]);
        // "Release" needs no answer, and neither does nonsense.
        assert_eq!(lease(&dhcp(7)), None);
        assert_eq!(lease(&[1; 300]), None);
        assert_eq!(lease(&[]), None);
    }

    /// Returns a question for the address of a name.
    fn dns(name: &str) -> Vec<u8> {
        let mut packet = vec![7, 8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for part in name.split('.') {
            packet.push(part.len() as u8);
            packet.extend_from_slice(part.as_bytes());
        }
        packet.extend([0, 0, 1, 0, 1]);
        packet
    }

    #[test]
    fn names() {
        let ask = |name| resolve(&dns(name)).unwrap();
        let (name, answer) = ask("Hyle.TEST");
        assert_eq!(name, "hyle.test");
        let answer = answer.unwrap();
        assert_eq!(answer[..8], [7, 8, 0x81, 0x80, 0, 1, 0, 1]);
        assert!(answer.ends_with(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 2, 2]));
        assert_eq!(ask("many.test").1.unwrap()[7], 5);
        assert_eq!(ask("nobody.test").1.unwrap()[3], 0x83);
        assert_eq!(ask("failing.test").1.unwrap()[3], 0x82);
        assert_eq!(ask("silent.test").1, None);
        // The second record belongs to the name in the first one.
        let alias = ask("alias.test").1.unwrap();
        assert_eq!(alias[7], 2);
        let place = usize::from(alias[alias.len() - 15]);
        assert!(alias[place..].starts_with(b"\x04hyle\x04test\0"));
        assert_eq!(resolve(&[0; 11]), None);
        assert_eq!(resolve(&dns("a")[..14]), None);
    }

    #[test]
    fn packets_that_no_computer_may_send() {
        let mut packet = vec![0xff; 6];
        packet.extend([0x52, 0x54, 0, 0x12, 0x34, 0x56, 8, 0]);
        packet.extend([0; 20]);
        assert!(trouble_in(&packet).unwrap().contains("address"));
        packet[26..30].copy_from_slice(&HYLE);
        assert_eq!(trouble_in(&packet), None);
        packet[6..12].copy_from_slice(&OWN_CARD);
        assert!(trouble_in(&packet).unwrap().contains("card"));
        assert!(trouble_in(&[0; 1_515]).unwrap().contains("1515"));
    }
}
