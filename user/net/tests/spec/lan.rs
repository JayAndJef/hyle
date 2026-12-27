//! The other computers: neighbours, a DHCP server, name servers, and TCP written by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use crate::judge::{Flow, Place, card_of};
use crate::wire::{
    ACK, Arp, Body, Dhcp, EVERYBODY, FIN, Frame, ICMP, Icmp, Ip, Mac, PSH, Question, RST, Reply,
    SYN, Segment, TCP, UDP, Udp,
};

/// The number of the card of `net`.
pub const CARD: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
pub const OWN: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
pub const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// A computer in the same network.
pub const FRIEND: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 40);
/// One behind the router.
pub const FAR: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);
/// One in the same network that nobody has asked.
pub const STRANGER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 66);
pub const NAMES: [Ipv4Addr; 3] = [
    Ipv4Addr::new(10, 0, 2, 3),
    Ipv4Addr::new(9, 9, 9, 9),
    Ipv4Addr::new(149, 112, 112, 112),
];
pub const PLACE: Place = Place {
    own: OWN,
    bits: 24,
    router: Some(ROUTER),
};

/// Makes numbers for tests, with xorshift.
#[derive(Clone, Debug)]
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        let mut dice = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d_4c95_7f2d | 1);
        dice.word();
        dice
    }

    pub fn word(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, end: usize) -> usize {
        usize::try_from((self.word() >> 20) % end as u64).unwrap()
    }

    /// Returns a first number for a connection. Some are so high that the numbers begin again.
    pub fn first(&mut self) -> u32 {
        let first = u32::try_from(self.word() >> 32).unwrap();
        if self.percent(30) {
            first | 0xffff_f000
        } else {
            first
        }
    }

    pub fn percent(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Returns bytes in which every mistake shows.
pub fn text(seed: u64, length: usize) -> Vec<u8> {
    let mut dice = Dice::new(seed);
    (0..length).map(|_| dice.word().to_be_bytes()[0]).collect()
}

/// How the other side of a connection behaves.
#[derive(Clone, Copy, Debug)]
pub struct Manner {
    /// Whether it answers by itself after the start.
    pub is_alive: bool,
    /// How many bytes it takes before somebody reads them.
    pub room: usize,
    /// The most bytes in one packet, or `None` if it does not say so.
    pub most: Option<u16>,
    /// The scale of its window.
    pub scale: Option<u8>,
    /// Whether somebody reads at once what arrives.
    pub reads: bool,
    /// Whether it ends the connection as soon as `net` has ended it.
    pub ends_too: bool,
}

pub const ALIVE: Manner = Manner {
    is_alive: true,
    room: 65_535,
    most: Some(1_460),
    scale: None,
    reads: true,
    ends_too: true,
};

/// Only opens the connection. The test does all that follows.
pub const BY_HAND: Manner = Manner {
    is_alive: false,
    ..ALIVE
};

/// The other side of a connection. All places count from the first byte on, which is 0.
#[derive(Clone, Debug)]
pub struct Peer {
    pub at: Ipv4Addr,
    pub port: u16,
    /// The address and the port of `net`.
    pub to: Ipv4Addr,
    pub to_port: u16,
    pub manner: Manner,
    /// The number of the first SYN, and that of the other.
    pub first: u32,
    pub other_first: Option<u32>,
    /// All that it sends, how far it is, and how far `net` has confirmed it.
    pub bytes: Vec<u8>,
    pub sent: usize,
    pub confirmed: usize,
    pub wants_end: bool,
    pub has_sent_end: bool,
    pub is_end_confirmed: bool,
    /// How far it may send.
    pub edge: usize,
    /// The scales of both windows, if both sides have named one.
    shift: u8,
    own_shift: u8,
    has_scale: bool,
    pub other_most: usize,
    /// All that has arrived in order, and what is there already behind a hole.
    pub got: Vec<u8>,
    later: BTreeMap<usize, Vec<u8>>,
    end_at: Option<usize>,
    pub has_end: bool,
    /// How many bytes are kept because nobody reads them.
    pub kept: usize,
    pub was_reset: bool,
    /// Whether it has broken off or forgotten the connection.
    pub is_gone: bool,
    due: Option<u64>,
    wait: u64,
}

fn number(length: usize) -> u32 {
    u32::try_from(length).unwrap()
}

impl Peer {
    pub fn new(at: Ipv4Addr, port: u16, to_port: u16, manner: Manner, first: u32) -> Self {
        Self {
            at,
            port,
            to: OWN,
            to_port,
            manner,
            first,
            other_first: None,
            bytes: Vec::new(),
            sent: 0,
            confirmed: 0,
            wants_end: false,
            has_sent_end: false,
            is_end_confirmed: false,
            edge: 0,
            shift: 0,
            own_shift: 0,
            has_scale: false,
            other_most: 536,
            got: Vec::new(),
            later: BTreeMap::new(),
            end_at: None,
            has_end: false,
            kept: 0,
            was_reset: false,
            is_gone: false,
            due: None,
            wait: 1_000_000,
        }
    }

    pub fn flow(&self) -> Flow {
        (self.to_port, self.at, self.port)
    }

    fn window(&self) -> u16 {
        let room = self.manner.room - self.kept.min(self.manner.room);
        u16::try_from(room >> self.own_shift).unwrap_or(u16::MAX)
    }

    /// Makes a segment at a place in the bytes of this side.
    pub fn segment(&self, place: usize, flags: u8, data: &[u8]) -> Segment {
        let got = number(self.got.len()) + u32::from(self.has_end);
        let ack = self
            .other_first
            .map(|first| first.wrapping_add(1).wrapping_add(got));
        Segment {
            from: self.port,
            to: self.to_port,
            seq: self.first.wrapping_add(1).wrapping_add(number(place)),
            ack: ack.filter(|_| flags & ACK != 0).unwrap_or(0),
            flags,
            window: self.window(),
            options: Vec::new(),
            data: data.to_vec(),
        }
    }

    /// Puts a segment into a packet to `net`.
    pub fn pack(&self, segment: &Segment) -> Frame {
        to_net(self.at, self.to, TCP, segment.bytes(self.at, self.to))
    }

    /// Returns the place after all that it has sent.
    pub fn next(&self) -> usize {
        self.sent + usize::from(self.has_sent_end)
    }

    /// Returns a segment without bytes, which confirms what has arrived.
    pub fn ack(&self) -> Frame {
        self.pack(&self.segment(self.next(), ACK, &[]))
    }

    /// Sends the next bytes, whatever the window says.
    pub fn data(&mut self, bytes: &[u8]) -> Frame {
        let segment = self.segment(self.sent, ACK | PSH, bytes);
        self.bytes.truncate(self.sent);
        self.bytes.extend(bytes);
        self.sent += bytes.len();
        self.pack(&segment)
    }

    pub fn fin(&mut self) -> Frame {
        let segment = self.segment(self.sent, ACK | FIN, &[]);
        self.has_sent_end = true;
        self.wants_end = true;
        self.pack(&segment)
    }

    pub fn rst(&mut self) -> Frame {
        self.is_gone = true;
        self.pack(&self.segment(self.next(), RST | ACK, &[]))
    }

    /// Returns the first segment of a connection.
    pub fn syn(&self) -> Frame {
        let flags = if self.other_first.is_some() {
            SYN | ACK
        } else {
            SYN
        };
        let mut segment = self.segment(0, flags, &[]);
        segment.seq = self.first;
        if let Some(first) = self.other_first {
            segment.ack = first.wrapping_add(1);
        }
        // The window of a SYN is never scaled.
        segment.window = u16::try_from(self.manner.room).unwrap_or(u16::MAX);
        if let Some(most) = self.manner.most {
            segment.options.extend([2, 4]);
            segment.options.extend(most.to_be_bytes());
        }
        let is_usual = self.other_first.is_none() || self.has_scale;
        if let Some(scale) = self.manner.scale.filter(|_| is_usual) {
            segment.options.extend([1, 3, 3, scale]);
        }
        self.pack(&segment)
    }

    /// Returns the first segment once more, although `net` has answered.
    pub fn syn_again(&self) -> Frame {
        let mut peer = self.clone();
        peer.other_first = None;
        peer.syn()
    }

    /// Learns from the first segment of `net`.
    pub fn meets(&mut self, syn: &Segment) {
        self.other_first = Some(syn.seq);
        self.other_most = syn.largest().map_or(536, usize::from);
        self.edge = syn.window.into();
        if let (Some(scale), Some(own)) = (syn.scale(), self.manner.scale) {
            (self.shift, self.own_shift) = (scale, own);
            self.has_scale = true;
        }
    }

    pub fn is_open(&self) -> bool {
        self.other_first.is_some()
    }

    /// Gives the program behind it what has arrived.
    pub fn read(&mut self) {
        self.kept = 0;
    }

    /// Takes a segment that is no SYN, and answers nothing. Returns whether it needs an answer.
    fn note(&mut self, segment: &Segment, now: u64) -> bool {
        if segment.has(RST) {
            // It counts only with a number that the other side can know.
            let counts = self.other_first.map_or_else(
                || segment.has(ACK) && segment.ack == self.first.wrapping_add(1),
                |first| {
                    let place = segment.seq.wrapping_sub(first.wrapping_add(1));
                    let next = number(self.got.len()) + u32::from(self.has_end);
                    place.wrapping_sub(next) < number(self.manner.room.max(1))
                },
            );
            self.was_reset |= counts;
            self.is_gone |= counts;
            return false;
        }
        let first = self.other_first.unwrap().wrapping_add(1);
        let confirmed = segment.ack.wrapping_sub(self.first.wrapping_add(1));
        let confirmed = usize::try_from(confirmed).unwrap();
        // A test that sends by hand does not note everything. The judge looks at this too.
        assert!(
            confirmed <= self.next() || !self.manner.is_alive,
            "confirms what nobody has sent"
        );
        let bytes = confirmed.min(self.bytes.len());
        self.is_end_confirmed |= self.has_sent_end && confirmed == self.next();
        if bytes > self.confirmed || confirmed == self.next() {
            self.confirmed = bytes.max(self.confirmed);
            self.wait = 1_000_000;
            self.due = (self.confirmed < self.next()).then_some(now + self.wait);
        }
        if self.is_end_confirmed {
            self.due = None;
        }
        let window = usize::from(segment.window) << self.shift;
        self.edge = self.edge.max(confirmed + window);
        let place = segment.seq.wrapping_sub(first).cast_signed();
        if place < 0 {
            // It asks whether anybody is there.
            return true;
        }
        let place = usize::try_from(place).unwrap();
        let end = place + segment.data.len();
        if segment.has(FIN) {
            assert!(self.end_at.is_none_or(|old| old == end));
            self.end_at = Some(end);
        }
        if !segment.data.is_empty() {
            self.later
                .entry(place)
                .and_modify(|old| {
                    if old.len() < segment.data.len() {
                        old.clone_from(&segment.data);
                    }
                })
                .or_insert_with(|| segment.data.clone());
        }
        while let Some((&place, _)) = self.later.range(..=self.got.len()).next() {
            let piece = self.later.remove(&place).unwrap();
            let fresh = piece.get(self.got.len() - place..).unwrap_or(&[]);
            let room = self.manner.room - self.kept.min(self.manner.room);
            let fresh = &fresh[..fresh.len().min(room)];
            self.got.extend(fresh);
            if !self.manner.reads {
                self.kept += fresh.len();
            }
        }
        self.has_end |= self.end_at == Some(self.got.len());
        segment.len() > 0
    }

    /// Returns what it can send now.
    fn push(&mut self, now: u64, packets: &mut Vec<Frame>) -> bool {
        let before = packets.len();
        loop {
            let left = self.bytes.len() - self.sent;
            let room = self.edge.saturating_sub(self.sent);
            let count = left.min(room).min(self.other_most);
            let ends = self.wants_end && !self.has_sent_end && count == left;
            if count == 0 && !ends {
                break;
            }
            let data = self.bytes[self.sent..self.sent + count].to_vec();
            let flags = ACK | if ends { FIN } else { 0 };
            packets.push(self.pack(&self.segment(self.sent, flags, &data)));
            self.sent += count;
            self.has_sent_end |= ends;
        }
        let waits = self.confirmed < self.bytes.len() || self.wants_end && !self.is_end_confirmed;
        if waits && self.due.is_none() {
            self.due = Some(now + self.wait);
        }
        packets.len() > before
    }

    /// Takes a segment, and returns the answers.
    fn takes(&mut self, segment: &Segment, now: u64) -> Vec<Frame> {
        let mut packets = Vec::new();
        if self.is_gone {
            if !segment.has(RST) {
                let mut reset = self.segment(0, RST, &[]);
                reset.seq = segment.ack;
                packets.push(self.pack(&reset));
            }
            return packets;
        }
        if segment.has(SYN) {
            if self.other_first.is_none() {
                self.meets(segment);
            }
            packets.push(if segment.has(ACK) {
                self.due = None;
                self.ack()
            } else {
                self.syn()
            });
        } else {
            let needs_answer = self.note(segment, now);
            self.wants_end |= self.has_end && self.manner.ends_too;
            if !self.manner.is_alive || self.was_reset {
                return packets;
            }
            if !self.push(now, &mut packets) && needs_answer {
                packets.push(self.ack());
            }
            return packets;
        }
        if self.manner.is_alive {
            self.push(now, &mut packets);
        }
        packets
    }

    /// Sends again what nobody has confirmed.
    fn repeats(&mut self, now: u64) -> Vec<Frame> {
        let mut packets = Vec::new();
        if self.is_gone || self.due.is_none_or(|due| due > now) {
            return packets;
        }
        self.wait = (self.wait * 2).min(8_000_000);
        self.due = Some(now + self.wait);
        if self.other_first.is_none() {
            packets.push(self.syn());
            return packets;
        }
        self.sent = self.confirmed;
        self.has_sent_end = false;
        // One byte asks for the window.
        if self.edge <= self.sent && self.sent < self.bytes.len() {
            let byte = self.bytes[self.sent];
            packets.push(self.pack(&self.segment(self.sent, ACK, &[byte])));
            self.sent += 1;
        }
        self.push(now, &mut packets);
        packets
    }
}

/// Puts something into a packet to `net`, as the computer `from` or its router sends it.
pub fn to_net(from: Ipv4Addr, to: Ipv4Addr, protocol: u8, data: Vec<u8>) -> Frame {
    let sender = if PLACE.has(from) { from } else { ROUTER };
    Frame {
        to: CARD,
        from: card_of(sender),
        body: Body::Ip(Ip::new(from, to, protocol, data)),
    }
}

pub fn udp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), data: Vec<u8>) -> Frame {
    let udp = Udp {
        from: from.1,
        to: to.1,
        data,
    };
    to_net(from.0, to.0, UDP, udp.bytes(from.0, to.0))
}

pub fn echo(from: Ipv4Addr, to: Ipv4Addr, rest: [u8; 4], data: &[u8]) -> Frame {
    let icmp = Icmp {
        kind: 8,
        code: 0,
        rest,
        data: data.to_vec(),
    };
    to_net(from, to, ICMP, icmp.bytes())
}

pub fn arp_question(from: Ipv4Addr, to: Ipv4Addr) -> Frame {
    Frame {
        to: EVERYBODY,
        from: card_of(from),
        body: Body::Arp(Arp {
            is_answer: false,
            from_mac: card_of(from),
            from,
            to_mac: [0; 6],
            to,
        }),
    }
}

/// What the DHCP server offers.
#[derive(Clone, Debug)]
pub struct Offer {
    pub place: Place,
    pub name_servers: Vec<Ipv4Addr>,
    /// How many seconds the address holds.
    pub seconds: Option<u32>,
    pub has_mask: bool,
    pub server: Ipv4Addr,
}

impl Offer {
    pub fn new() -> Self {
        Self {
            place: PLACE,
            name_servers: NAMES.to_vec(),
            seconds: Some(86_400),
            has_mask: true,
            server: ROUTER,
        }
    }

    /// Makes an answer of the kind 2, `OFFER`, 5, `ACK`, or 6, `NAK`.
    pub fn answer(&self, question: &Dhcp, kind: u8) -> Dhcp {
        let mut options = vec![(53, vec![kind]), (54, self.server.octets().to_vec())];
        if kind != 6 {
            if self.has_mask {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.place.bits))
                    .unwrap_or(0);
                options.push((1, mask.to_be_bytes().to_vec()));
            }
            if let Some(seconds) = self.seconds {
                options.push((51, seconds.to_be_bytes().to_vec()));
            }
            if let Some(router) = self.place.router {
                options.push((3, router.octets().to_vec()));
            }
            if !self.name_servers.is_empty() {
                let servers = self.name_servers.iter();
                options.push((6, servers.flat_map(Ipv4Addr::octets).collect()));
            }
        }
        Dhcp {
            operation: 2,
            number: question.number,
            flags: question.flags,
            client: question.client,
            yours: if kind == 6 {
                Ipv4Addr::UNSPECIFIED
            } else {
                self.place.own
            },
            card: question.card,
            options,
        }
    }

    /// Puts an answer into a packet.
    pub fn pack(&self, answer: &Dhcp) -> Frame {
        let mut frame = udp((self.server, 67), (Ipv4Addr::BROADCAST, 68), answer.bytes());
        frame.to = EVERYBODY;
        frame
    }
}

/// What the line does with packets, in percent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Trouble {
    pub lost: usize,
    pub doubled: usize,
    pub damaged: usize,
    /// The longest time that a packet takes, in millionths of a second.
    pub delay: usize,
}

/// Something on the way to `net`. An address that the honest DHCP server gives goes with it.
#[derive(Clone, Debug)]
pub struct Way {
    due: u64,
    order: u64,
    pub bytes: Vec<u8>,
    pub offer: Option<Offer>,
}

pub type NameServer = Box<dyn FnMut(Ipv4Addr, &Question) -> Vec<Reply>>;

pub struct Lan {
    /// Computers that do not answer to ARP.
    pub absent: BTreeSet<Ipv4Addr>,
    /// Whether they answer to `ping`.
    pub has_echo: bool,
    pub offer: Offer,
    pub has_dhcp: bool,
    /// Every message to the DHCP server, with its time and the address to which it went.
    pub dhcp: Vec<(u64, Dhcp, Ipv4Addr)>,
    pub names: Option<NameServer>,
    /// Who takes connections, and how.
    pub servers: BTreeMap<(Ipv4Addr, u16), Manner>,
    /// Who refuses them.
    pub closed: BTreeSet<(Ipv4Addr, u16)>,
    pub peers: BTreeMap<Flow, Peer>,
    pub trouble: Trouble,
    pub dice: Dice,
    ways: Vec<Way>,
    order: u64,
}

impl Lan {
    pub fn new() -> Self {
        Self {
            absent: BTreeSet::new(),
            has_echo: true,
            offer: Offer::new(),
            has_dhcp: true,
            dhcp: Vec::new(),
            names: None,
            servers: BTreeMap::new(),
            closed: BTreeSet::new(),
            peers: BTreeMap::new(),
            trouble: Trouble::default(),
            dice: Dice::new(1),
            ways: Vec::new(),
            order: 0,
        }
    }

    /// Sends bytes to `net`.
    pub fn send_bytes(&mut self, now: u64, bytes: Vec<u8>, offer: Option<Offer>) {
        let trouble = self.trouble;
        if self.dice.percent(trouble.lost) {
            return;
        }
        let times = 1 + usize::from(self.dice.percent(trouble.doubled));
        for _ in 0..times {
            let mut bytes = bytes.clone();
            // Only IP has checksums. For the rest, the card looks at that of Ethernet.
            if self.dice.percent(trouble.damaged) && bytes[12..14] == [8, 0] {
                let at = 14 + self.dice.below(bytes.len() - 14);
                bytes[at] ^= 1 << self.dice.below(8);
            }
            let delay = self.dice.below(trouble.delay + 1) as u64;
            self.order += 1;
            self.ways.push(Way {
                due: now + delay,
                order: self.order,
                bytes,
                offer: offer.clone(),
            });
        }
    }

    pub fn send(&mut self, now: u64, frame: &Frame) {
        self.send_bytes(now, frame.bytes(), None);
    }

    /// Returns what arrives now, 64 packets at most.
    pub fn packets(&mut self, now: u64) -> Vec<Way> {
        let mut again = Vec::new();
        for peer in self.peers.values_mut() {
            again.extend(peer.repeats(now));
        }
        for frame in again {
            self.send(now, &frame);
        }
        let mut ready: Vec<_> = self.ways.extract_if(.., |way| way.due <= now).collect();
        ready.sort_by_key(|way| (way.due, way.order));
        let rest = ready.split_off(ready.len().min(64));
        self.ways.extend(rest);
        ready
    }

    /// Forgets all packets on the way.
    pub fn clear(&mut self) {
        self.ways.clear();
    }

    /// Returns when something happens next.
    pub fn due(&self) -> Option<u64> {
        let ways = self.ways.iter().map(|way| way.due);
        let peers = self.peers.values().filter(|peer| !peer.is_gone);
        ways.chain(peers.filter_map(|peer| peer.due)).min()
    }

    /// Puts new bytes of a connection on the way.
    pub fn push(&mut self, now: u64, flow: Flow) {
        let mut packets = Vec::new();
        let peer = self.peers.get_mut(&flow).unwrap();
        if peer.is_open() && !peer.is_gone {
            peer.push(now, &mut packets);
        }
        for frame in packets {
            self.send(now, &frame);
        }
    }

    /// Takes a packet of `net`.
    pub fn take(&mut self, frame: &Frame, now: u64) {
        let trouble = self.trouble;
        if self.dice.percent(trouble.lost) {
            return;
        }
        match &frame.body {
            Body::Arp(arp) => {
                if !arp.is_answer && !self.absent.contains(&arp.to) {
                    let answer = Frame {
                        to: arp.from_mac,
                        from: card_of(arp.to),
                        body: Body::Arp(Arp {
                            is_answer: true,
                            from_mac: card_of(arp.to),
                            from: arp.to,
                            to_mac: arp.from_mac,
                            to: arp.from,
                        }),
                    };
                    self.send(now, &answer);
                }
            }
            Body::Ip(ip) => match ip.protocol {
                TCP => self.take_tcp(ip, now),
                UDP => self.take_udp(ip, now),
                _ => {
                    let icmp = ip.icmp().unwrap();
                    if self.has_echo && icmp.kind == 8 {
                        let icmp = Icmp { kind: 0, ..icmp };
                        let answer = to_net(ip.to, ip.from, ICMP, icmp.bytes());
                        self.send(now, &answer);
                    }
                }
            },
        }
    }

    fn take_udp(&mut self, ip: &Ip, now: u64) {
        let udp = ip.udp().unwrap();
        if udp.to == 67 {
            let dhcp = Dhcp::read(&udp.data).unwrap();
            self.dhcp.push((now, dhcp.clone(), ip.to));
            if !self.has_dhcp {
                return;
            }
            let kind = if dhcp.kind() == 1 { 2 } else { 5 };
            let wants = dhcp.address(50).unwrap_or(dhcp.client);
            // Somebody who wants another address has to begin again.
            let kind = if kind == 5 && wants != self.offer.place.own {
                6
            } else {
                kind
            };
            let answer = self.offer.pack(&self.offer.answer(&dhcp, kind));
            let offer = (kind == 5).then(|| self.offer.clone());
            self.send_bytes(now, answer.bytes(), offer);
        } else if let Some(names) = &mut self.names {
            let question = Question::read(&udp.data).unwrap();
            for reply in names(ip.to, &question) {
                let answer = self::udp((ip.to, 53), (ip.from, udp.from), reply.bytes());
                self.send(now, &answer);
            }
        }
    }

    fn take_tcp(&mut self, ip: &Ip, now: u64) {
        let segment = ip.tcp().unwrap();
        let flow = (segment.from, ip.to, segment.to);
        let is_new = segment.has(SYN) && !segment.has(ACK);
        if is_new {
            let is_known = self
                .peers
                .get(&flow)
                .is_some_and(|peer| peer.other_first == Some(segment.seq));
            if let (false, Some(manner)) = (is_known, self.servers.get(&(ip.to, segment.to))) {
                let first = self.dice.first();
                let peer = Peer::new(ip.to, segment.to, segment.from, *manner, first);
                self.peers.insert(flow, peer);
            } else if self.closed.contains(&(ip.to, segment.to)) {
                let reset = Segment {
                    from: segment.to,
                    to: segment.from,
                    seq: 0,
                    ack: segment.seq.wrapping_add(1),
                    flags: RST | ACK,
                    window: 0,
                    options: Vec::new(),
                    data: Vec::new(),
                };
                let answer = to_net(ip.to, ip.from, TCP, reset.bytes(ip.to, ip.from));
                self.send(now, &answer);
                return;
            }
        }
        if let Some(peer) = self.peers.get_mut(&flow) {
            peer.to = ip.from;
            for frame in peer.takes(&segment, now) {
                self.send(now, &frame);
            }
        }
    }

    /// Begins a connection to `net`.
    pub fn connect(&mut self, now: u64, from: (Ipv4Addr, u16), to: u16, manner: Manner) -> Flow {
        let first = self.dice.first();
        let mut peer = Peer::new(from.0, from.1, to, manner, first);
        peer.to = self.offer.place.own;
        peer.due = manner.is_alive.then_some(now + 1_000_000);
        let flow = peer.flow();
        self.send(now, &peer.syn());
        self.peers.insert(flow, peer);
        flow
    }
}
