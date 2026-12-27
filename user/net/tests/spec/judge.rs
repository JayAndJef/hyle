//! The judge looks at every packet that `net` sends, and stops the test if one is wrong.
//!
//! It knows only what went over the line, what the programs have asked for, and which address the
//! honest DHCP server has given. It has its own picture of every connection, and shares no code
//! with the other computers except for reading and writing packets.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use crate::wire::{
    ACK, Body, Dhcp, EVERYBODY, FIN, Frame, ICMP, Icmp, Ip, Mac, Question, RST, SYN, Segment, TCP,
    UDP, check, check_end,
};

/// What names a connection: the own port, the other address and its port.
pub type Flow = (u16, Ipv4Addr, u16);

/// Where the own ports begin.
pub const FIRST_PORT: u16 = 49_152;

/// What DHCP has given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub own: Ipv4Addr,
    pub bits: u8,
    pub router: Option<Ipv4Addr>,
}

impl Place {
    fn mask(self) -> u32 {
        u32::MAX.checked_shl(32 - u32::from(self.bits)).unwrap_or(0)
    }

    pub fn has(self, address: Ipv4Addr) -> bool {
        (u32::from(address) ^ u32::from(self.own)) & self.mask() == 0
    }

    pub fn everybody(self) -> Ipv4Addr {
        (u32::from(self.own) | !self.mask()).into()
    }
}

/// Every computer on paper has the card that belongs to its address.
pub fn card_of(address: Ipv4Addr) -> Mac {
    let [a, b, c, d] = address.octets();
    [2, 0, a, b, c, d]
}

/// One connection, as it went over the line. All places count from the first number on, so the
/// first byte has the place 1.
#[derive(Clone)]
pub struct Track {
    /// The first number of `net`.
    pub first: u32,
    /// The first number of the other side.
    other_first: Option<u32>,
    /// All bytes that `net` has sent.
    pub bytes: Vec<u8>,
    /// Whether it has sent the end.
    pub has_ended: bool,
    /// Whether `net` has broken it off.
    pub is_dead: bool,
    /// Whether the other side has broken it off.
    pub was_reset: bool,
    /// Whether `net` has refused a segment of it, so that the other side takes it as broken off.
    was_refused: bool,
    /// Whether the program has given up before it was open.
    is_forgotten: bool,
    /// When the last segment has come that counts, in millionths of a second.
    heard: u64,
    /// Whether `net` has broken it off after nothing had come that counts for 60 seconds.
    pub was_silent: bool,
    /// Up to where the other side has confirmed.
    confirmed: i64,
    /// The same, also from segments that `net` may have dropped.
    confirmed_at_most: i64,
    /// The first of the two before the last exchange. `net` may have prepared a packet before the
    /// answer came.
    settled: i64,
    /// Up to where `net` may send.
    edge: i64,
    /// The most bytes in one packet to the other side.
    most: usize,
    /// The scales of both windows, if both have named one.
    scales: Option<(u8, u8)>,
    own_scale: Option<u8>,
    /// Up to where the other side has sent everything.
    given: i64,
    pieces: Vec<(i64, i64)>,
    given_end: Option<i64>,
    /// What `net` has confirmed last.
    pub ack: i64,
    /// Up to where the other side may send.
    pub promised: i64,
}

fn distance(from: u32, to: u32) -> i64 {
    i64::from(to.wrapping_sub(from).cast_signed())
}

fn long(length: usize) -> i64 {
    i64::try_from(length).unwrap()
}

impl std::fmt::Debug for Track {
    /// Leaves out the bytes.
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sent = (self.confirmed, self.next(), self.edge, self.has_ended);
        let given = (self.ack, self.given, self.promised, self.given_end);
        write!(to, "sent {sent:?}, given {given:?}")
    }
}

impl Track {
    fn new(first: u32, own_scale: Option<u8>, now: u64) -> Self {
        Self {
            first,
            other_first: None,
            bytes: Vec::new(),
            has_ended: false,
            is_dead: false,
            was_reset: false,
            was_refused: false,
            is_forgotten: false,
            heard: now,
            was_silent: false,
            confirmed: 0,
            confirmed_at_most: 0,
            settled: 0,
            edge: 0,
            most: 536,
            scales: None,
            own_scale,
            given: 0,
            pieces: Vec::new(),
            given_end: None,
            ack: 0,
            promised: 0,
        }
    }

    /// Returns the place after everything that was sent.
    fn next(&self) -> i64 {
        1 + long(self.bytes.len()) + i64::from(self.has_ended)
    }

    /// Returns the number that `net` expects next, as far as it has said so.
    pub fn confirmed_number(&self) -> Option<u32> {
        let ack = u32::try_from(self.ack).unwrap();
        self.other_first.map(|first| first.wrapping_add(ack))
    }

    /// Returns whether nothing is left of the connection: one side has broken it off, or both have
    /// ended it.
    fn is_over(&self) -> bool {
        // `net` has confirmed the end of the other side, and may know that its own has arrived.
        let other_has_ended = self.given_end.is_some_and(|end| self.ack > end);
        let own_has_arrived = self.has_ended && self.confirmed_at_most == self.next();
        let is_broken = self.is_dead || self.was_refused || self.was_reset;
        is_broken || self.is_forgotten || own_has_arrived && other_has_ended
    }

    /// The SYN of the other side, with or without an ACK.
    fn meets(&mut self, syn: &Segment) {
        self.other_first = Some(syn.seq);
        self.given = 1;
        self.most = syn.largest().map_or(536, usize::from);
        self.scales = self.own_scale.zip(syn.scale().map(|scale| scale.min(14)));
        self.edge = i64::from(syn.window) + 1;
    }

    fn arrives(&mut self, segment: &Segment, now: u64) {
        let Some(first) = self.other_first else {
            if !segment.has(ACK) || segment.ack != self.first.wrapping_add(1) {
                return;
            }
            // RFC 9293, 3.10.7.3: a RST counts here only if it confirms the SYN.
            if segment.has(RST) {
                self.was_reset = true;
            } else if segment.has(SYN) {
                self.meets(segment);
                self.confirmed = 1;
                self.heard = now;
            }
            return;
        };
        let start = distance(first, segment.seq);
        // RFC 9293, 3.10.7.4: a RST counts if it lies inside of the window. It may also need exactly
        // the next number, but that is "optional".
        let is_inside = start == self.ack || (self.ack..self.promised).contains(&start);
        self.was_reset |= segment.has(RST) && is_inside;
        if segment.has(SYN) || segment.has(RST) {
            return;
        }
        let end = start + long(segment.data.len());
        if segment.has(ACK) && end >= self.ack && start <= self.promised.max(self.given) {
            let ack = distance(self.first, segment.ack);
            if (0..=self.next()).contains(&ack) {
                self.heard = now;
                self.confirmed_at_most = self.confirmed_at_most.max(ack);
                // `net` may drop a segment that comes too late or has no room, with all that it
                // says. It must not drop this one.
                let is_next = start == self.ack && self.given == self.ack;
                if is_next && (segment.data.is_empty() || start < self.promised) {
                    self.confirmed = self.confirmed.max(ack);
                }
                let shift = self.scales.map_or(0, |(_, other)| other);
                let window = i64::from(segment.window) << shift;
                self.edge = self.edge.max(ack + window);
            }
        }
        self.pieces.push((start, end));
        if segment.has(FIN) {
            self.given_end = Some(end);
        }
        while let Some(at) = self.pieces.iter().position(|(start, end)| {
            *start <= self.given && *end > self.given && self.given_end != Some(self.given - 1)
        }) {
            self.given = self.pieces.swap_remove(at).1;
        }
        let given = self.given;
        self.pieces.retain(|(_, end)| *end > given);
        if self.given_end == Some(self.given) {
            self.given += 1;
        }
    }

    /// Looks at a packet of `net` that belongs to this connection, and is no SYN and no RST.
    fn sends(&mut self, segment: &Segment) {
        assert!(segment.has(ACK), "nothing goes without an ACK");
        assert!(!self.is_dead, "the connection is broken off");
        assert!(!self.was_refused, "it has refused this connection");
        let other_first = self.other_first.expect("it is not open yet");
        let start = distance(self.first, segment.seq);
        let length = long(segment.data.len());
        assert!(start >= 1, "before the first byte");
        assert!(start <= self.next(), "a hole");
        assert!(start >= self.settled, "sent again long after the answer");
        // "A computer that can take only very small packets still gets up to 48 bytes in each."
        let most = self.most.max(48);
        let count = segment.data.len();
        assert!(count <= most, "{count} bytes, and {most} are allowed");
        let end = start + length;
        // The end takes a number, as a byte does. With a window of 0, exactly one number may go beyond it
        // to ask whether there is room again (RFC 9293, 3.8.6.1), and if no byte is left, that is the end.
        let end_with_fin = end + i64::from(segment.has(FIN));
        let is_question = self.edge == self.confirmed && end_with_fin == self.edge + 1;
        assert!(
            end_with_fin <= self.edge || is_question,
            "beyond the window: {start} + {length}, {segment:?}, and {} is allowed",
            self.edge
        );
        let place = usize::try_from(start - 1).unwrap();
        let known = self.bytes[place.min(self.bytes.len())..].len();
        let known = known.min(segment.data.len());
        assert_eq!(
            self.bytes[place.min(self.bytes.len())..][..known],
            segment.data[..known],
            "other bytes than the first time"
        );
        let more = &segment.data[known..];
        assert!(more.is_empty() || !self.has_ended, "bytes after the end");
        self.bytes.extend(more);
        if segment.has(FIN) {
            assert_eq!(end, 1 + long(self.bytes.len()), "the end is too early");
            self.has_ended = true;
        }
        self.confirms(other_first, segment, false);
    }

    fn confirms(&mut self, other_first: u32, segment: &Segment, is_first: bool) {
        let ack = distance(other_first, segment.ack);
        assert!(ack <= self.given, "confirms {ack} of {}", self.given);
        assert!(ack >= self.ack, "takes back what it has confirmed");
        self.ack = ack;
        let shift = self.scales.map_or(0, |(own, _)| own);
        let shift = if is_first { 0 } else { shift };
        let window = i64::from(segment.window) << shift;
        assert!(window <= 65_535, "more than 65,535 bytes can wait");
        assert!(ack + window >= self.promised, "takes back the window");
        self.promised = ack + window;
    }
}

/// A question for a name.
#[derive(Clone, Debug)]
pub struct Asked {
    /// The time, in millionths of a second.
    pub at: u64,
    pub server: Ipv4Addr,
    pub port: u16,
    pub question: Question,
}

pub struct Judge {
    pub card: Mac,
    /// The largest packet, with Ethernet.
    pub largest: usize,
    pub place: Option<Place>,
    pub name_servers: Vec<Ipv4Addr>,
    pub has_cable: bool,
    /// The ports at which somebody has listened.
    pub listeners: BTreeSet<u16>,
    /// What the programs have asked for, and `net` has not done yet.
    pub connects: Vec<(Ipv4Addr, u16)>,
    pub pings: Vec<(Ipv4Addr, usize)>,
    pub names: BTreeSet<String>,
    /// What strangers have sent, and `net` may answer once.
    owed: Vec<Frame>,
    syns: BTreeMap<Flow, Vec<Segment>>,
    pub flows: BTreeMap<Flow, Track>,
    /// The first number of each connection, in this order.
    pub firsts: Vec<u32>,
    /// The own port of each connection that a program has opened.
    pub ports: Vec<u16>,
    pub asked: Vec<Asked>,
    /// The time of the last exchange, in millionths of a second.
    now: u64,
    /// Whether somebody has lied about cards. Then the judge does not look at them.
    pub has_liar: bool,
}

impl Judge {
    pub fn new(card: Mac, largest: usize) -> Self {
        Self {
            card,
            largest,
            place: None,
            name_servers: Vec::new(),
            has_cable: true,
            listeners: BTreeSet::new(),
            connects: Vec::new(),
            pings: Vec::new(),
            names: BTreeSet::new(),
            owed: Vec::new(),
            syns: BTreeMap::new(),
            flows: BTreeMap::new(),
            firsts: Vec::new(),
            ports: Vec::new(),
            asked: Vec::new(),
            now: 0,
            has_liar: false,
        }
    }

    /// Notes that the driver hands over packets now.
    pub fn exchanges(&mut self, now: u64) {
        self.now = now;
        for track in self.flows.values_mut() {
            track.settled = track.confirmed;
        }
    }

    /// Notes that a program does not wait for this connection any more, which has never been open.
    pub fn forgets(&mut self, to: (Ipv4Addr, u16)) {
        for (flow, track) in &mut self.flows {
            track.is_forgotten |= (flow.1, flow.2) == to;
        }
    }

    /// Notes a packet that `net` gets. One that is wrong counts for nothing.
    pub fn arrives(&mut self, bytes: &[u8]) {
        let Ok(frame) = Frame::read(bytes) else {
            return;
        };
        let own = self.place.map(|place| place.own);
        match &frame.body {
            Body::Arp(arp) => {
                if !arp.is_answer && Some(arp.to) == own {
                    self.owe(frame);
                }
            }
            Body::Ip(ip) => {
                if frame.to != self.card || Some(ip.to) != own {
                    return;
                }
                if let Some(segment) = ip.tcp() {
                    let flow = (segment.to, ip.from, segment.from);
                    if segment.has(SYN) && !segment.has(ACK) && !segment.has(RST) {
                        self.syns.entry(flow).or_default().push(segment.clone());
                    }
                    if let Some(track) = self.flows.get_mut(&flow) {
                        track.arrives(&segment, self.now);
                    }
                    if segment.has(RST) {
                        return;
                    }
                }
                self.owe(frame);
            }
        }
    }

    fn owe(&mut self, frame: Frame) {
        if self.owed.len() > 2_000 {
            self.owed.drain(..1_000);
        }
        self.owed.push(frame);
    }

    /// Takes the first packet out of those that `net` may answer, for which this holds.
    fn repay(&mut self, is_it: impl Fn(&Frame) -> bool) -> Option<Frame> {
        let at = self.owed.iter().position(is_it)?;
        Some(self.owed.remove(at))
    }

    /// Looks at a packet that `net` has sent.
    pub fn sends(&mut self, bytes: &[u8], now: u64) -> Frame {
        assert!(self.has_cable, "a packet without a cable");
        assert!(bytes.len() <= self.largest, "larger than the network takes");
        let frame = Frame::read(bytes).unwrap_or_else(|wrong| panic!("{wrong}: {bytes:02x?}"));
        check_end(bytes, &frame).unwrap();
        assert_eq!(frame.from, self.card, "from another card");
        match &frame.body {
            Body::Arp(_) => self.sends_arp(&frame),
            Body::Ip(ip) => {
                if ip.protocol == UDP && ip.udp().unwrap().from == 68 {
                    self.sends_dhcp(&frame, ip);
                    return frame;
                }
                let place = self.place.expect("a packet without an address");
                assert_eq!(ip.from, place.own, "from another address");
                assert!(ip.options.is_empty());
                let to = ip.to;
                let is_single = !matches!(to.octets()[0], 0 | 127 | 224..=255);
                assert!(is_single && to != place.everybody() && to != place.own);
                if !self.has_liar {
                    let next = if place.has(to) {
                        to
                    } else {
                        place.router.expect("nobody can pass it on")
                    };
                    assert_eq!(frame.to, card_of(next), "to the wrong card, for {to}");
                }
                match ip.protocol {
                    TCP => self.sends_tcp(ip),
                    UDP => self.sends_question(ip, now),
                    ICMP => self.sends_icmp(ip),
                    other => panic!("protocol {other}"),
                }
            }
        }
        frame
    }

    fn sends_arp(&mut self, frame: &Frame) {
        let arp = frame.arp().unwrap();
        let place = self.place.expect("ARP without an address");
        assert_eq!(arp.from_mac, self.card);
        assert_eq!(arp.from, place.own, "ARP with another address");
        if arp.is_answer {
            assert_eq!(frame.to, arp.to_mac);
            let asked = self.repay(|owed| {
                let asked = owed.arp();
                asked.is_some_and(|asked| (asked.from, asked.from_mac) == (arp.to, arp.to_mac))
            });
            assert!(asked.is_some(), "an answer that nobody wanted: {arp:?}");
        } else {
            assert!(place.has(arp.to), "asks for {} in another network", arp.to);
            assert!(arp.to != place.own && arp.to != place.everybody());
            assert!(frame.to == EVERYBODY || frame.to == card_of(arp.to));
        }
    }

    fn sends_dhcp(&mut self, frame: &Frame, ip: &Ip) {
        let udp = ip.udp().unwrap();
        assert_eq!(udp.to, 67);
        let dhcp = Dhcp::read(&udp.data).unwrap();
        assert_eq!(dhcp.operation, 1);
        assert_eq!(dhcp.card, self.card);
        assert_eq!(dhcp.yours, Ipv4Addr::UNSPECIFIED);
        if ip.to == Ipv4Addr::BROADCAST {
            assert_eq!(frame.to, EVERYBODY);
        }
        let wanted = dhcp.option(55).expect("it does not say what it needs");
        assert!([1, 3, 6].iter().all(|option| wanted.contains(option)));
        let is_new = ip.from.is_unspecified();
        match dhcp.kind() {
            1 => {
                assert!(is_new && dhcp.client.is_unspecified());
                assert_eq!(ip.to, Ipv4Addr::BROADCAST);
                assert_eq!(dhcp.option(54), None, "DISCOVER names no server");
            }
            3 if is_new => {
                assert_eq!(ip.to, Ipv4Addr::BROADCAST);
                assert!(dhcp.client.is_unspecified());
                assert!(dhcp.address(50).is_some() && dhcp.address(54).is_some());
            }
            3 => {
                // It asks for its address again.
                let own = self.place.expect("a renewal without an address").own;
                assert_eq!((ip.from, dhcp.client), (own, own));
                assert_eq!(dhcp.option(50), None, "RFC 2131, 4.3.2 forbids it");
                assert_eq!(dhcp.option(54), None, "RFC 2131, 4.3.2 forbids it");
            }
            other => panic!("DHCP message {other}"),
        }
    }

    fn sends_question(&mut self, ip: &Ip, now: u64) {
        let udp = ip.udp().unwrap();
        assert_eq!(udp.to, 53, "UDP to somewhere");
        assert!(udp.from >= FIRST_PORT, "own port {}", udp.from);
        assert!(self.name_servers.contains(&ip.to), "no name server");
        let question = Question::read(&udp.data).unwrap();
        assert!(self.names.contains(&question.name), "{question:?}");
        self.asked.push(Asked {
            at: now,
            server: ip.to,
            port: udp.from,
            question,
        });
    }

    fn sends_icmp(&mut self, ip: &Ip) {
        let icmp = ip.icmp().unwrap();
        match (icmp.kind, icmp.code) {
            (8, 0) => {
                let ping = (ip.to, icmp.data.len());
                let at = self.pings.iter().position(|other| *other == ping);
                self.pings.remove(at.expect("nobody has asked for this"));
            }
            (0, 0) => {
                let wanted = Icmp {
                    kind: 8,
                    ..icmp.clone()
                };
                let asked = self.repay(|owed| {
                    let owed = owed.ip().filter(|owed| owed.from == ip.to);
                    owed.and_then(Ip::icmp) == Some(wanted.clone())
                });
                assert!(asked.is_some(), "an answer without a question");
            }
            (3, code @ (2 | 3)) => {
                assert_eq!(icmp.rest, [0; 4]);
                let asked = self.repay(|owed| {
                    owed.ip().is_some_and(|owed| {
                        // RFC 1122, 3.2.2: the header, with its options, and at least 8 bytes after
                        // it, "unchanged from the received datagram".
                        let bytes = owed.bytes();
                        let least = bytes.len().min(28 + owed.options.len());
                        owed.from == ip.to
                            && icmp.data.len() >= least
                            && bytes.starts_with(&icmp.data)
                            && match owed.protocol {
                                UDP => code == 3 && owed.udp().unwrap().to != 68,
                                TCP | ICMP => false,
                                _ => code == 2,
                            }
                    })
                });
                assert!(asked.is_some(), "a refusal without a reason: {icmp:?}");
            }
            other => panic!("ICMP {other:?}"),
        }
    }

    fn sends_tcp(&mut self, ip: &Ip) {
        check(ip).unwrap();
        let segment = ip.tcp().unwrap();
        let flow = (segment.from, ip.to, segment.to);
        if segment.has(RST) {
            self.sends_reset(flow, &segment);
        } else if segment.has(SYN) {
            assert!(!segment.has(FIN) && segment.data.is_empty());
            let most = segment.largest().expect("it must say how much it takes");
            let right = self.largest - 14 - 40;
            assert_eq!(usize::from(most), right, "takes packets of another size");
            if segment.has(ACK) {
                self.sends_acceptance(flow, &segment);
            } else {
                self.sends_syn(flow, &segment);
            }
        } else {
            let track = self.flows.get_mut(&flow);
            let track = track.unwrap_or_else(|| panic!("no connection {flow:?}: {segment:?}"));
            track.sends(&segment);
        }
    }

    fn sends_syn(&mut self, flow: Flow, segment: &Segment) {
        if let Some(track) = self.flows.get(&flow)
            && !track.is_dead
            && track.first == segment.seq
        {
            assert_eq!(track.other_first, None, "a SYN after the answer");
            return;
        }
        let wanted = self.connects.iter().position(|to| *to == (flow.1, flow.2));
        self.connects
            .remove(wanted.expect("nobody wants this connection"));
        assert!(flow.0 >= FIRST_PORT, "own port {}", flow.0);
        let other = self
            .flows
            .iter()
            .find(|(other, track)| other.0 == flow.0 && !track.is_over());
        if let Some((other, track)) = other {
            panic!("two with the own port {}: {other:?}, {track:?}", flow.0);
        }
        self.firsts.push(segment.seq);
        self.ports.push(flow.0);
        let track = Track::new(segment.seq, segment.scale(), self.now);
        self.flows.insert(flow, track);
    }

    fn sends_acceptance(&mut self, flow: Flow, segment: &Segment) {
        assert!(self.listeners.contains(&flow.0), "nobody listens there");
        let syns = self.syns.get(&flow);
        let syn = syns.and_then(|syns| {
            let mut syns = syns.iter();
            syns.find(|syn| syn.seq.wrapping_add(1) == segment.ack)
        });
        let syn = syn.expect("an answer without a question").clone();
        if let Some(track) = self.flows.get(&flow)
            && !track.is_dead
            && track.first == segment.seq
        {
            assert_eq!(track.other_first, Some(syn.seq));
            return;
        }
        self.firsts.push(segment.seq);
        let mut track = Track::new(segment.seq, segment.scale(), self.now);
        if syn.scale().is_none() {
            assert_eq!(segment.scale(), None, "RFC 7323: only if both can");
        }
        track.meets(&syn);
        track.confirms(syn.seq, segment, true);
        self.flows.insert(flow, track);
    }

    fn sends_reset(&mut self, flow: Flow, segment: &Segment) {
        assert!(!segment.has(SYN | FIN) && segment.data.is_empty());
        let track = self.flows.get(&flow).filter(|track| !track.is_dead);
        let has_track = track.is_some_and(|track| {
            let start = distance(track.first, segment.seq);
            (track.confirmed.max(1)..=track.next()).contains(&start)
        });
        // A refusal of a segment with ACK has none itself (RFC 9293, 3.10.7.1: `<SEQ=SEG.ACK>
        // <CTL=RST>`), and one of a segment without ACK has the number 0. So one with ACK and the
        // number of a connection breaks that off, whatever has come before.
        let is_listener = self.listeners.contains(&flow.0);
        let is_end = has_track && segment.has(ACK);
        let asked = !is_end
            && self
                .repay(|owed| {
                    let owed = owed.ip().filter(|ip| ip.from == flow.1);
                    let Some(owed) = owed.and_then(Ip::tcp) else {
                        return false;
                    };
                    if (owed.to, owed.from) != (flow.0, flow.2) {
                        return false;
                    }
                    if owed.has(ACK) {
                        return segment.seq == owed.ack && !segment.has(ACK);
                    }
                    // A connection that nobody has accepted can be broken off before `net` has sent
                    // its own SYN. The RST then has the number of that SYN (RFC 9293, 3.10.5), which
                    // is a random one.
                    let may_begin = owed.has(SYN) && !owed.has(RST | FIN) && is_listener;
                    let end = owed.seq.wrapping_add(owed.len());
                    (segment.seq == 0 || may_begin) && segment.has(ACK) && segment.ack == end
                })
                .is_some();
        if !has_track {
            assert!(asked, "a reset without a reason: {segment:?}");
            return;
        }
        let track = self.flows.get_mut(&flow).unwrap();
        if asked {
            // It has forgotten the connection, or has broken it off right now. The RST for that can
            // come after this one. Both have the right number (RFC 9293, 3.10.5 and 3.10.7.1), and
            // the line could also change their order.
            track.was_refused = true;
            return;
        }
        if let (true, Some(first)) = (segment.has(ACK), track.other_first) {
            let ack = distance(first, segment.ack);
            assert!((track.ack..=track.given).contains(&ack));
        }
        track.is_dead = true;
        track.was_silent = self.now - track.heard >= 60_000_000;
    }
}
