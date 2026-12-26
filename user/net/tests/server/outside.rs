//! The other computers on paper. Each one is a second copy of the library for TCP/IP. DHCP and
//! names are done by hand, so that these servers can lie.

use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{ChecksumCapabilities, Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{
    DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr, IpAddress, IpCidr, IpEndpoint, IpProtocol, Ipv4Packet, Ipv4Repr, UdpPacket,
    UdpRepr,
};

/// The number of the card of `net`.
pub const CARD: u64 = 0x5254_0012_3456;
pub const CARD_BYTES: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// The own address, as DHCP gives it at first.
pub const OWN: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
/// The router, which is also the DHCP server.
pub const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// The name servers.
pub const NAMES: [Ipv4Addr; 3] = [
    Ipv4Addr::new(10, 0, 2, 3),
    Ipv4Addr::new(10, 0, 2, 4),
    Ipv4Addr::new(10, 0, 2, 5),
];

pub type Packet = Vec<u8>;

/// Returns the number of the card of a computer on paper.
pub fn card_of(address: Ipv4Addr) -> [u8; 6] {
    let [a, b, c, d] = address.octets();
    [0x02, 0x55, a, b, c, d]
}

/// Puts the headers of Ethernet and IPv4 before some bytes.
pub fn ip_packet(
    (from_card, to_card): ([u8; 6], [u8; 6]),
    (from, to): (Ipv4Addr, Ipv4Addr),
    protocol: IpProtocol,
    text: &[u8],
) -> Packet {
    let ethernet = EthernetRepr {
        src_addr: EthernetAddress(from_card),
        dst_addr: EthernetAddress(to_card),
        ethertype: EthernetProtocol::Ipv4,
    };
    let ip = Ipv4Repr {
        src_addr: from,
        dst_addr: to,
        next_header: protocol,
        payload_len: text.len(),
        hop_limit: 64,
    };
    let start = ethernet.buffer_len() + ip.buffer_len();
    let mut packet = vec![0; start + text.len()];
    let mut frame = EthernetFrame::new_unchecked(&mut packet);
    ethernet.emit(&mut frame);
    let mut inner = Ipv4Packet::new_unchecked(frame.payload_mut());
    ip.emit(&mut inner, &ChecksumCapabilities::default());
    packet[start..].copy_from_slice(text);
    packet
}

/// Makes a packet of UDP.
pub fn udp_packet(
    cards: ([u8; 6], [u8; 6]),
    (from, from_port): (Ipv4Addr, u16),
    (to, to_port): (Ipv4Addr, u16),
    text: &[u8],
) -> Packet {
    let udp = UdpRepr {
        src_port: from_port,
        dst_port: to_port,
    };
    let mut bytes = vec![0; udp.header_len() + text.len()];
    udp.emit(
        &mut UdpPacket::new_unchecked(&mut bytes),
        &from.into(),
        &to.into(),
        text.len(),
        |place| place.copy_from_slice(text),
        &ChecksumCapabilities::default(),
    );
    ip_packet(cards, (from, to), IpProtocol::Udp, &bytes)
}

/// What a packet of UDP says.
#[derive(Clone, Debug)]
pub struct Udp {
    pub from: (Ipv4Addr, u16),
    pub to: (Ipv4Addr, u16),
    pub text: Vec<u8>,
}

pub fn read_udp(packet: &[u8]) -> Option<Udp> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    if frame.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(frame.payload()).ok()?;
    if ip.next_header() != IpProtocol::Udp {
        return None;
    }
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    let (from, to) = (ip.src_addr(), ip.dst_addr());
    assert!(udp.verify_checksum(&from.into(), &to.into()));
    Some(Udp {
        from: (from, udp.src_port()),
        to: (to, udp.dst_port()),
        text: udp.payload().to_vec(),
    })
}

/// The end of a line.
#[derive(Default)]
struct Plug {
    arrived: VecDeque<Packet>,
    to_send: VecDeque<Packet>,
}

struct Arrived(Packet);
struct Free<'a>(&'a mut VecDeque<Packet>);

impl RxToken for Arrived {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, work: F) -> R {
        work(&self.0)
    }
}

impl TxToken for Free<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, work: F) -> R {
        let mut packet = vec![0; length];
        let result = work(&mut packet);
        self.0.push_back(packet);
        result
    }
}

impl Device for Plug {
    type RxToken<'a> = Arrived;
    type TxToken<'a> = Free<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Arrived, Free<'_>)> {
        let packet = self.arrived.pop_front()?;
        Some((Arrived(packet), Free(&mut self.to_send)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Free<'_>> {
        Some(Free(&mut self.to_send))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = 1514;
        capabilities
    }
}

fn instant(now: u64) -> Instant {
    Instant::from_micros(i64::try_from(now).unwrap())
}

/// Another computer.
pub struct Computer {
    pub address: Ipv4Addr,
    plug: Plug,
    interface: Interface,
    sockets: SocketSet<'static>,
    /// Whether it does not even answer questions for its card.
    pub is_silent: bool,
    /// Whether it answers only those.
    pub is_deaf: bool,
}

impl Computer {
    fn new(address: Ipv4Addr) -> Self {
        let mut plug = Plug::default();
        let mut config = Config::new(EthernetAddress(card_of(address)).into());
        config.random_seed = u64::from(u32::from(address));
        let mut interface = Interface::new(config, &mut plug, instant(0));
        interface.update_ip_addrs(|addresses| {
            // Everybody is in one network, also those who are far away. The router passes their
            // packets on, but nobody can see that from here.
            addresses
                .push(IpCidr::new(address.into(), 0))
                .expect("there is room");
        });
        Self {
            address,
            plug,
            interface,
            sockets: SocketSet::new(Vec::new()),
            is_silent: false,
            is_deaf: false,
        }
    }

    fn socket() -> tcp::Socket<'static> {
        let buffer = || tcp::SocketBuffer::new(vec![0; 65_535]);
        tcp::Socket::new(buffer(), buffer())
    }

    /// Accepts one connection at a port.
    pub fn listen(&mut self, port: u16) -> SocketHandle {
        let mut socket = Self::socket();
        socket.listen(port).unwrap();
        self.sockets.add(socket)
    }

    /// Connects to `net`.
    pub fn connect(&mut self, to: (Ipv4Addr, u16), from_port: u16) -> SocketHandle {
        let mut socket = Self::socket();
        let to = IpEndpoint::new(to.0.into(), to.1);
        let context = self.interface.context();
        socket.connect(context, to, from_port).unwrap();
        self.sockets.add(socket)
    }

    pub fn tcp(&mut self, socket: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut(socket)
    }

    /// Hands over bytes to send, and returns how many there was room for.
    pub fn send(&mut self, socket: SocketHandle, bytes: &[u8]) -> usize {
        self.tcp(socket).send_slice(bytes).unwrap()
    }

    /// Returns everything that has arrived.
    pub fn receive(&mut self, socket: SocketHandle) -> Vec<u8> {
        let mut bytes = Vec::new();
        let socket = self.tcp(socket);
        while socket.can_recv() {
            socket
                .recv(|part| {
                    bytes.extend_from_slice(part);
                    (part.len(), ())
                })
                .unwrap();
        }
        bytes
    }

    /// Lets it work, and returns the packets that it sends.
    fn work(&mut self, now: u64) -> Vec<Packet> {
        self.interface
            .poll(instant(now), &mut self.plug, &mut self.sockets);
        self.plug.to_send.drain(..).collect()
    }

    fn due(&mut self, now: u64) -> Option<u64> {
        let due = self.interface.poll_at(instant(now), &self.sockets)?;
        Some(u64::try_from(due.total_micros()).unwrap())
    }
}

/// What `net` has said to DHCP servers.
#[derive(Clone, Debug)]
pub struct Asked {
    pub at: u64,
    pub kind: DhcpMessageType,
    pub number: u32,
    pub from: Ipv4Addr,
    pub to: Ipv4Addr,
    pub client: Ipv4Addr,
    pub requested: Option<Ipv4Addr>,
    pub server: Option<Ipv4Addr>,
}

/// An answer of the DHCP server.
#[derive(Clone, Debug)]
pub struct Told {
    pub kind: DhcpMessageType,
    pub number: u32,
    pub own: Ipv4Addr,
    pub mask: Option<Ipv4Addr>,
    pub router: Option<Ipv4Addr>,
    pub names: Vec<Ipv4Addr>,
    pub seconds: Option<u32>,
    pub server: Option<Ipv4Addr>,
    /// Which card it is for.
    pub card: [u8; 6],
    /// Who sends it.
    pub from: Ipv4Addr,
}

impl Told {
    /// Returns the bytes.
    pub fn text(&self) -> Vec<u8> {
        let nobody = Ipv4Addr::UNSPECIFIED;
        let names = self.names.iter().copied().collect();
        let text = DhcpRepr {
            message_type: self.kind,
            transaction_id: self.number,
            secs: 0,
            client_hardware_address: EthernetAddress(self.card),
            client_ip: nobody,
            your_ip: self.own,
            server_ip: nobody,
            router: self.router,
            subnet_mask: self.mask,
            relay_agent_ip: nobody,
            broadcast: false,
            requested_ip: None,
            client_identifier: None,
            server_identifier: self.server,
            parameter_request_list: None,
            dns_servers: Some(names),
            max_size: None,
            lease_duration: self.seconds,
            renew_duration: None,
            rebind_duration: None,
            additional_options: &[],
        };
        let mut bytes = vec![0; text.buffer_len()];
        text.emit(&mut DhcpPacket::new_unchecked(&mut bytes))
            .unwrap();
        bytes
    }

    /// Returns the packet, which goes to all computers.
    pub fn packet(&self) -> Packet {
        udp_packet(
            (card_of(self.from), [0xff; 6]),
            (self.from, 67),
            (Ipv4Addr::BROADCAST, 68),
            &self.text(),
        )
    }
}

/// What a DHCP server answers.
pub type DhcpScript = Box<dyn FnMut(&Asked) -> Vec<Packet>>;

/// The answer of a server that means well.
pub fn good(asked: &Asked) -> Told {
    let kind = match asked.kind {
        DhcpMessageType::Discover => DhcpMessageType::Offer,
        _ => DhcpMessageType::Ack,
    };
    Told {
        kind,
        number: asked.number,
        own: OWN,
        mask: Some(Ipv4Addr::new(255, 255, 255, 0)),
        router: Some(ROUTER),
        names: NAMES.to_vec(),
        seconds: Some(86_400),
        server: Some(ROUTER),
        card: CARD_BYTES,
        from: ROUTER,
    }
}

/// A question for a name.
#[derive(Clone, Debug)]
pub struct Question {
    pub at: u64,
    pub server: Ipv4Addr,
    pub from: (Ipv4Addr, u16),
    pub number: u16,
    pub name: String,
    pub text: Vec<u8>,
}

/// What a name server answers: from where, to which port, and the text.
#[derive(Clone, Debug)]
pub struct Reply {
    pub from: (Ipv4Addr, u16),
    pub port: u16,
    pub text: Vec<u8>,
}

/// What the name servers answer.
pub type NameScript = Box<dyn FnMut(&Question) -> Vec<Reply>>;

/// A record in an answer.
#[derive(Clone, Debug)]
pub enum Record {
    /// The address of a name.
    Address(&'static str, [u8; 4]),
    /// The first name stands for the second one.
    Alias(&'static str, &'static str),
    /// Something else, which `net` does not know.
    Other(&'static str),
}

fn packed(name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for part in name.split('.') {
        bytes.push(u8::try_from(part.len()).unwrap());
        bytes.extend(part.as_bytes());
    }
    bytes.push(0);
    bytes
}

impl Question {
    fn read(udp: Udp, at: u64) -> Self {
        let text = udp.text;
        let mut name = String::new();
        let mut rest = &text[12..];
        while rest[0] != 0 {
            let length = usize::from(rest[0]);
            if !name.is_empty() {
                name.push('.');
            }
            name.push_str(std::str::from_utf8(&rest[1..=length]).unwrap());
            rest = &rest[1 + length..];
        }
        // An address of the internet is asked for, and nothing else follows.
        assert_eq!(rest, [0, 0, 1, 0, 1]);
        assert_eq!(text[2..12], [1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        Self {
            at,
            server: udp.to.0,
            from: udp.from,
            number: u16::from_be_bytes([text[0], text[1]]),
            name,
            text,
        }
    }

    /// Returns the bytes of an answer with this code.
    pub fn text(&self, code: u8, records: &[Record]) -> Vec<u8> {
        let mut text = self.text.clone();
        text[2] = 0x81;
        text[3] = 0x80 | code;
        text[7] = u8::try_from(records.len()).unwrap();
        for record in records {
            let (name, kind, data) = match record {
                Record::Address(name, address) => (name, 1, address.to_vec()),
                Record::Alias(name, other) => (name, 5, packed(other)),
                Record::Other(name) => (name, 16, vec![2, b'h', b'i']),
            };
            text.extend(packed(name));
            text.extend([0, kind, 0, 1, 0, 0, 0, 60, 0]);
            text.push(u8::try_from(data.len()).unwrap());
            text.extend(data);
        }
        text
    }

    /// Returns a right answer.
    pub fn reply(&self, code: u8, records: &[Record]) -> Reply {
        self.reply_with(self.text(code, records))
    }

    pub fn reply_with(&self, text: Vec<u8>) -> Reply {
        Reply {
            from: (self.server, 53),
            port: self.from.1,
            text,
        }
    }
}

/// What happens to a packet on the line. `true` means that it goes to `net`.
pub type Line = Box<dyn FnMut(bool, Packet) -> Vec<Packet>>;

/// All other computers in the network.
pub struct Outside {
    pub computers: BTreeMap<Ipv4Addr, Computer>,
    pub dhcp: DhcpScript,
    pub names: NameScript,
    pub line: Line,
    /// Everything that was said to DHCP servers.
    pub asked: Vec<Asked>,
    /// Every question for a name.
    pub questions: Vec<Question>,
    /// The packets of `net`, as they were before the line.
    pub sent: Vec<Packet>,
    /// More packets for `net`, which nothing on the line changes.
    pub more: Vec<Packet>,
    /// What is on the way to `net`.
    on_the_way: VecDeque<Packet>,
}

impl Outside {
    pub fn new() -> Self {
        let mut computers = BTreeMap::new();
        for address in [ROUTER].into_iter().chain(NAMES) {
            computers.insert(address, Computer::new(address));
        }
        Self {
            computers,
            dhcp: Box::new(|asked| vec![good(asked).packet()]),
            names: Box::new(|question| {
                vec![if question.name == "example.org" {
                    question.reply(0, &[Record::Address("example.org", [10, 0, 2, 2])])
                } else {
                    question.reply(3, &[])
                }]
            }),
            line: Box::new(|_, packet| vec![packet]),
            asked: Vec::new(),
            questions: Vec::new(),
            sent: Vec::new(),
            more: Vec::new(),
            on_the_way: VecDeque::new(),
        }
    }

    /// Returns a computer, and makes it if it does not exist.
    pub fn computer(&mut self, address: Ipv4Addr) -> &mut Computer {
        let computers = self.computers.entry(address);
        computers.or_insert_with(|| Computer::new(address))
    }

    /// Takes a packet of `net`.
    pub fn take(&mut self, packet: Packet, now: u64) {
        self.sent.push(packet.clone());
        for packet in (self.line)(false, packet) {
            self.pass(&packet, now);
        }
    }

    fn pass(&mut self, packet: &[u8], now: u64) {
        let udp = read_udp_if_whole(packet);
        match udp {
            Some(udp) if udp.to.1 == 67 => {
                let Some(asked) = read_dhcp(&udp, now) else {
                    return;
                };
                self.asked.push(asked.clone());
                let packets = (self.dhcp)(&asked);
                self.send(packets);
            }
            Some(udp) if udp.to.1 == 53 && NAMES.contains(&udp.to.0) => {
                let question = Question::read(udp, now);
                self.questions.push(question.clone());
                let replies = (self.names)(&question);
                let packets = replies.into_iter().map(|reply| {
                    let cards = (card_of(reply.from.0), CARD_BYTES);
                    udp_packet(
                        cards,
                        reply.from,
                        (question.from.0, reply.port),
                        &reply.text,
                    )
                });
                self.send(packets.collect());
            }
            _ => {
                let Ok(frame) = EthernetFrame::new_checked(packet) else {
                    return;
                };
                for computer in self.computers.values_mut() {
                    let own = EthernetAddress(card_of(computer.address));
                    let is_for_it = frame.dst_addr() == own || frame.dst_addr().is_broadcast();
                    let is_ip = frame.ethertype() == EthernetProtocol::Ipv4;
                    if is_for_it && !(computer.is_silent || computer.is_deaf && is_ip) {
                        computer.plug.arrived.push_back(packet.to_vec());
                    }
                }
            }
        }
    }

    /// Sends packets to `net` over the line.
    pub fn send(&mut self, packets: Vec<Packet>) {
        for packet in packets {
            self.on_the_way.extend((self.line)(true, packet));
        }
    }

    /// Returns what arrives at `net` now, at most so many packets.
    pub fn packets(&mut self, now: u64, most: usize) -> Vec<Packet> {
        let mut packets = Vec::new();
        for computer in self.computers.values_mut() {
            let sent = computer.work(now);
            if !computer.is_silent {
                packets.extend(sent);
            }
        }
        self.send(packets);
        self.on_the_way.extend(self.more.drain(..));
        let count = self.on_the_way.len().min(most);
        self.on_the_way.drain(..count).collect()
    }

    pub fn due(&mut self, now: u64) -> Option<u64> {
        let computers = self.computers.values_mut();
        computers.filter_map(|computer| computer.due(now)).min()
    }

    /// Returns the packets of TCP that `net` has sent since the last call.
    pub fn sent_tcp(&mut self) -> Vec<Tcp> {
        self.sent
            .drain(..)
            .filter_map(|one| read_tcp(&one))
            .collect()
    }
}

/// On a line with mistakes, a packet can have lost its meaning.
fn read_udp_if_whole(packet: &[u8]) -> Option<Udp> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    let ip = Ipv4Packet::new_checked(frame.payload()).ok()?;
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    let is_whole = ip.next_header() == IpProtocol::Udp
        && ip.verify_checksum()
        && udp.verify_checksum(&ip.src_addr().into(), &ip.dst_addr().into());
    is_whole.then(|| read_udp(packet)).flatten()
}

fn read_dhcp(udp: &Udp, at: u64) -> Option<Asked> {
    // Some old servers drop what is shorter.
    assert!(udp.text.len() >= 300, "{} bytes", udp.text.len());
    let packet = DhcpPacket::new_checked(&udp.text[..]).ok()?;
    let text = DhcpRepr::parse(&packet).ok()?;
    assert_eq!(text.client_hardware_address.0, CARD_BYTES);
    assert_eq!(udp.from.1, 68);
    assert_eq!(udp.from.0, text.client_ip);
    Some(Asked {
        at,
        kind: text.message_type,
        number: text.transaction_id,
        from: udp.from.0,
        to: udp.to.0,
        client: text.client_ip,
        requested: text.requested_ip,
        server: text.server_identifier,
    })
}

/// What the header of a packet of TCP says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tcp {
    pub from: (Ipv4Addr, u16),
    pub to: (Ipv4Addr, u16),
    /// The number of its first byte.
    pub number: i32,
    pub confirmed: i32,
    pub syn: bool,
    pub ack: bool,
    pub fin: bool,
    pub rst: bool,
    pub count: usize,
}

pub fn read_tcp(packet: &[u8]) -> Option<Tcp> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    if frame.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(frame.payload()).ok()?;
    if ip.next_header() != IpProtocol::Tcp {
        return None;
    }
    let tcp = smoltcp::wire::TcpPacket::new_checked(ip.payload()).ok()?;
    let (from, to) = (ip.src_addr(), ip.dst_addr());
    assert!(tcp.verify_checksum(&IpAddress::Ipv4(from), &IpAddress::Ipv4(to)));
    Some(Tcp {
        from: (from, tcp.src_port()),
        to: (to, tcp.dst_port()),
        number: tcp.seq_number().0,
        confirmed: tcp.ack_number().0,
        syn: tcp.syn(),
        ack: tcp.ack(),
        fin: tcp.fin(),
        rst: tcp.rst(),
        count: tcp.payload().len(),
    })
}

/// Makes a packet of TCP by hand, with a right checksum.
pub fn tcp_packet(cards: ([u8; 6], [u8; 6]), tcp: Tcp, text: &[u8]) -> Packet {
    use smoltcp::wire::{TcpControl, TcpPacket, TcpRepr, TcpSeqNumber};
    let control = match tcp {
        Tcp { rst: true, .. } => TcpControl::Rst,
        Tcp { syn: true, .. } => TcpControl::Syn,
        Tcp { fin: true, .. } => TcpControl::Fin,
        _ => TcpControl::None,
    };
    let repr = TcpRepr {
        src_port: tcp.from.1,
        dst_port: tcp.to.1,
        control,
        seq_number: TcpSeqNumber(tcp.number),
        ack_number: tcp.ack.then_some(TcpSeqNumber(tcp.confirmed)),
        window_len: 65_535,
        window_scale: None,
        max_seg_size: tcp.syn.then_some(1_460),
        sack_permitted: false,
        sack_ranges: [None; 3],
        timestamp: None,
        payload: text,
    };
    let mut bytes = vec![0; repr.buffer_len()];
    repr.emit(
        &mut TcpPacket::new_unchecked(&mut bytes),
        &tcp.from.0.into(),
        &tcp.to.0.into(),
        &ChecksumCapabilities::default(),
    );
    ip_packet(cards, (tcp.from.0, tcp.to.0), IpProtocol::Tcp, &bytes)
}
