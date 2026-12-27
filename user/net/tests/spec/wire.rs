//! Packets, written and read by hand after RFC 826, 791, 792, 768, 9293, 2131, 2132 and 1035.
//!
//! Reading is strict: whatever the RFCs forbid is an error, also what most systems let pass.

use std::net::Ipv4Addr;

pub type Mac = [u8; 6];
pub type Reading<T> = Result<T, String>;

/// The number of all cards.
pub const EVERYBODY: Mac = [0xff; 6];

pub const ICMP: u8 = 1;
pub const TCP: u8 = 6;
pub const UDP: u8 = 17;

pub const FIN: u8 = 1;
pub const SYN: u8 = 2;
pub const RST: u8 = 4;
pub const PSH: u8 = 8;
pub const ACK: u8 = 16;

/// Returns the checksum of RFC 1071, which is 0 if a right one is among the bytes.
pub fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0_u32;
    for pair in bytes.chunks(2) {
        sum += u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0));
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap()
}

fn half(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn address(bytes: &[u8], at: usize) -> Ipv4Addr {
    word(bytes, at).into()
}

fn need(is_right: bool, what: &str) -> Reading<()> {
    if is_right { Ok(()) } else { Err(what.into()) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub to: Mac,
    pub from: Mac,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Arp(Arp),
    Ip(Ip),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arp {
    pub is_answer: bool,
    pub from_mac: Mac,
    pub from: Ipv4Addr,
    pub to_mac: Mac,
    pub to: Ipv4Addr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ip {
    pub from: Ipv4Addr,
    pub to: Ipv4Addr,
    pub id: u16,
    /// The flags and the place of the fragment.
    pub fragment: u16,
    pub hops: u8,
    pub protocol: u8,
    pub options: Vec<u8>,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Udp {
    pub from: u16,
    pub to: u16,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icmp {
    pub kind: u8,
    pub code: u8,
    pub rest: [u8; 4],
    pub data: Vec<u8>,
}

/// A segment of TCP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub from: u16,
    pub to: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub options: Vec<u8>,
    pub data: Vec<u8>,
}

impl Segment {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// Returns how many numbers the segment takes.
    pub fn len(&self) -> u32 {
        let flags = u32::from(self.has(SYN)) + u32::from(self.has(FIN));
        u32::try_from(self.data.len()).unwrap() + flags
    }

    /// Returns the value of an option.
    pub fn option(&self, kind: u8) -> Option<Vec<u8>> {
        let mut rest = &self.options[..];
        loop {
            match *rest {
                [] | [0, ..] => return None,
                [1, ..] => rest = &rest[1..],
                [found, length, ..] => {
                    let length = usize::from(length);
                    if length < 2 || length > rest.len() {
                        return None;
                    }
                    if found == kind {
                        return Some(rest[2..length].to_vec());
                    }
                    rest = &rest[length..];
                }
                [_] => return None,
            }
        }
    }

    pub fn largest(&self) -> Option<u16> {
        self.option(2).map(|value| half(&value, 0))
    }

    pub fn scale(&self) -> Option<u8> {
        self.option(3).map(|value| value[0])
    }

    pub fn bytes(&self, from: Ipv4Addr, to: Ipv4Addr) -> Vec<u8> {
        assert_eq!(self.options.len() % 4, 0);
        let mut bytes = Vec::new();
        bytes.extend(self.from.to_be_bytes());
        bytes.extend(self.to.to_be_bytes());
        bytes.extend(self.seq.to_be_bytes());
        bytes.extend(self.ack.to_be_bytes());
        bytes.push(u8::try_from(5 + self.options.len() / 4).unwrap() << 4);
        bytes.push(self.flags);
        bytes.extend(self.window.to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend(&self.options);
        bytes.extend(&self.data);
        let sum = checksum(&with_addresses(from, to, TCP, &bytes));
        bytes[16..18].copy_from_slice(&sum.to_be_bytes());
        bytes
    }

    fn read(ip: &Ip) -> Reading<Self> {
        let bytes = &ip.data[..];
        need(bytes.len() >= 20, "TCP: too short")?;
        let start = usize::from(bytes[12] >> 4) * 4;
        need((20..=bytes.len()).contains(&start), "TCP: wrong start")?;
        let sum = checksum(&with_addresses(ip.from, ip.to, TCP, bytes));
        need(sum == 0, "TCP: wrong checksum")?;
        let segment = Self {
            from: half(bytes, 0),
            to: half(bytes, 2),
            seq: word(bytes, 4),
            ack: word(bytes, 8),
            flags: bytes[13],
            window: half(bytes, 14),
            options: bytes[20..start].to_vec(),
            data: bytes[start..].to_vec(),
        };
        need(segment.from != 0 && segment.to != 0, "TCP: port 0")?;
        Ok(segment)
    }
}

/// Checks what follows after a packet of `net`. Only zeros may, up to the shortest length of
/// Ethernet. Otherwise, bytes of others would leak.
pub fn check_end(bytes: &[u8], frame: &Frame) -> Reading<()> {
    let length = match &frame.body {
        Body::Arp(_) => 28,
        Body::Ip(ip) => 20 + ip.options.len() + ip.data.len(),
    };
    let filling = &bytes[14 + length..];
    let is_short = filling.is_empty() || bytes.len() <= 60;
    need(is_short, "bytes after the end")?;
    need(filling.iter().all(|byte| *byte == 0), "a leak")
}

/// Checks a segment of `net` more strictly than one from outside. There, RFC 9293 wants that
/// everything counts for nothing which nobody understands.
pub fn check(ip: &Ip) -> Reading<()> {
    let bytes = &ip.data[..];
    let segment = Segment::read(ip)?;
    need(bytes[12] & 15 == 0, "TCP: bits that nobody uses")?;
    need(segment.flags & 0xe0 == 0, "TCP: strange flags")?;
    need(half(bytes, 18) == 0, "TCP: urgent without the flag")?;
    // Every option has a length that fits.
    let mut rest = &segment.options[..];
    while let [kind, ..] = *rest {
        match kind {
            0 => {
                need(rest.iter().all(|byte| *byte == 0), "TCP: after the end")?;
                break;
            }
            1 => rest = &rest[1..],
            _ => {
                let length = usize::from(*rest.get(1).ok_or("TCP: half an option")?);
                need((2..=rest.len()).contains(&length), "TCP: wrong option")?;
                let right = match kind {
                    2 => Some(4),
                    3 => Some(3),
                    4 => Some(2),
                    8 => Some(10),
                    _ => None,
                };
                need(right.is_none_or(|right| right == length), "TCP: length")?;
                rest = &rest[length..];
            }
        }
    }
    Ok(())
}

/// Puts the addresses before the bytes, as the checksums of UDP and TCP need them.
pub fn with_addresses(from: Ipv4Addr, to: Ipv4Addr, protocol: u8, bytes: &[u8]) -> Vec<u8> {
    let length = u16::try_from(bytes.len()).unwrap();
    let mut all = Vec::with_capacity(bytes.len() + 12);
    all.extend(from.octets());
    all.extend(to.octets());
    all.extend([0, protocol]);
    all.extend(length.to_be_bytes());
    all.extend(bytes);
    all
}

impl Udp {
    pub fn bytes(&self, from: Ipv4Addr, to: Ipv4Addr) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(self.from.to_be_bytes());
        bytes.extend(self.to.to_be_bytes());
        bytes.extend(u16::try_from(8 + self.data.len()).unwrap().to_be_bytes());
        bytes.extend([0; 2]);
        bytes.extend(&self.data);
        let sum = match checksum(&with_addresses(from, to, UDP, &bytes)) {
            0 => 0xffff,
            sum => sum,
        };
        bytes[6..8].copy_from_slice(&sum.to_be_bytes());
        bytes
    }

    fn read(ip: &Ip) -> Reading<Self> {
        let bytes = &ip.data[..];
        need(bytes.len() >= 8, "UDP: too short")?;
        need(
            usize::from(half(bytes, 4)) == bytes.len(),
            "UDP: wrong length",
        )?;
        // 0 would mean that there is none.
        need(half(bytes, 6) != 0, "UDP: no checksum")?;
        let sum = checksum(&with_addresses(ip.from, ip.to, UDP, bytes));
        need(sum == 0, "UDP: wrong checksum")?;
        Ok(Self {
            from: half(bytes, 0),
            to: half(bytes, 2),
            data: bytes[8..].to_vec(),
        })
    }
}

impl Icmp {
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.kind, self.code, 0, 0];
        bytes.extend(self.rest);
        bytes.extend(&self.data);
        let sum = checksum(&bytes);
        bytes[2..4].copy_from_slice(&sum.to_be_bytes());
        bytes
    }

    fn read(ip: &Ip) -> Reading<Self> {
        let bytes = &ip.data[..];
        need(bytes.len() >= 8, "ICMP: too short")?;
        need(checksum(bytes) == 0, "ICMP: wrong checksum")?;
        Ok(Self {
            kind: bytes[0],
            code: bytes[1],
            rest: bytes[4..8].try_into().unwrap(),
            data: bytes[8..].to_vec(),
        })
    }
}

impl Ip {
    /// Makes a usual packet.
    pub fn new(from: Ipv4Addr, to: Ipv4Addr, protocol: u8, data: Vec<u8>) -> Self {
        Self {
            from,
            to,
            id: 77,
            fragment: 0,
            hops: 64,
            protocol,
            options: Vec::new(),
            data,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let start = 20 + self.options.len();
        let length = u16::try_from(start + self.data.len()).unwrap();
        let mut bytes = vec![0x40 | u8::try_from(start / 4).unwrap(), 0];
        bytes.extend(length.to_be_bytes());
        bytes.extend(self.id.to_be_bytes());
        bytes.extend(self.fragment.to_be_bytes());
        bytes.extend([self.hops, self.protocol, 0, 0]);
        bytes.extend(self.from.octets());
        bytes.extend(self.to.octets());
        bytes.extend(&self.options);
        let sum = checksum(&bytes);
        bytes[10..12].copy_from_slice(&sum.to_be_bytes());
        bytes.extend(&self.data);
        bytes
    }

    pub fn tcp(&self) -> Option<Segment> {
        (self.protocol == TCP).then(|| Segment::read(self).unwrap())
    }

    pub fn udp(&self) -> Option<Udp> {
        (self.protocol == UDP).then(|| Udp::read(self).unwrap())
    }

    pub fn icmp(&self) -> Option<Icmp> {
        (self.protocol == ICMP).then(|| Icmp::read(self).unwrap())
    }

    fn read(bytes: &[u8]) -> Reading<Self> {
        need(bytes.len() >= 20, "IP: too short")?;
        need(bytes[0] >> 4 == 4, "IP: wrong version")?;
        let start = usize::from(bytes[0] & 15) * 4;
        need((20..=bytes.len()).contains(&start), "IP: wrong start")?;
        need(checksum(&bytes[..start]) == 0, "IP: wrong checksum")?;
        let length = usize::from(half(bytes, 2));
        need((start..=bytes.len()).contains(&length), "IP: wrong length")?;
        need(bytes[8] != 0, "IP: no hops")?;
        let ip = Self {
            from: address(bytes, 12),
            to: address(bytes, 16),
            id: half(bytes, 4),
            fragment: half(bytes, 6),
            hops: bytes[8],
            protocol: bytes[9],
            options: bytes[20..start].to_vec(),
            data: bytes[start..length].to_vec(),
        };
        need(ip.fragment & 0xbfff == 0, "IP: a fragment")?;
        match ip.protocol {
            TCP => drop(Segment::read(&ip)?),
            UDP => drop(Udp::read(&ip)?),
            ICMP => drop(Icmp::read(&ip)?),
            _ => {}
        }
        Ok(ip)
    }
}

impl Arp {
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0, 1, 8, 0, 6, 4, 0, 1 + u8::from(self.is_answer)];
        bytes.extend(self.from_mac);
        bytes.extend(self.from.octets());
        bytes.extend(self.to_mac);
        bytes.extend(self.to.octets());
        bytes
    }

    fn read(bytes: &[u8]) -> Reading<Self> {
        need(bytes.len() >= 28, "ARP: too short")?;
        need(bytes[..7] == [0, 1, 8, 0, 6, 4, 0], "ARP: wrong kind")?;
        need(matches!(bytes[7], 1 | 2), "ARP: wrong operation")?;
        Ok(Self {
            is_answer: bytes[7] == 2,
            from_mac: bytes[8..14].try_into().unwrap(),
            from: address(bytes, 14),
            to_mac: bytes[18..24].try_into().unwrap(),
            to: address(bytes, 24),
        })
    }
}

impl Frame {
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(self.to);
        bytes.extend(self.from);
        match &self.body {
            Body::Arp(arp) => {
                bytes.extend([8, 6]);
                bytes.extend(arp.bytes());
            }
            Body::Ip(ip) => {
                bytes.extend([8, 0]);
                bytes.extend(ip.bytes());
            }
        }
        // As every real card does it.
        bytes.resize(bytes.len().max(60), 0);
        bytes
    }

    pub fn read(bytes: &[u8]) -> Reading<Self> {
        need((14..=1_514).contains(&bytes.len()), "Ethernet: length")?;
        let body = match half(bytes, 12) {
            0x0806 => Body::Arp(Arp::read(&bytes[14..])?),
            0x0800 => Body::Ip(Ip::read(&bytes[14..])?),
            _ => return Err("Ethernet: neither IPv4 nor ARP".into()),
        };
        Ok(Self {
            to: bytes[..6].try_into().unwrap(),
            from: bytes[6..12].try_into().unwrap(),
            body,
        })
    }

    pub fn ip(&self) -> Option<&Ip> {
        match &self.body {
            Body::Ip(ip) => Some(ip),
            Body::Arp(_) => None,
        }
    }

    pub fn tcp(&self) -> Option<Segment> {
        self.ip()?.tcp()
    }

    pub fn udp(&self) -> Option<Udp> {
        self.ip()?.udp()
    }

    pub fn icmp(&self) -> Option<Icmp> {
        self.ip()?.icmp()
    }

    pub fn arp(&self) -> Option<&Arp> {
        match &self.body {
            Body::Arp(arp) => Some(arp),
            Body::Ip(_) => None,
        }
    }
}

/// A message of DHCP, without the fields for starting from a disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dhcp {
    /// 1 from a client, 2 from a server.
    pub operation: u8,
    pub number: u32,
    pub flags: u16,
    /// The address that the client has.
    pub client: Ipv4Addr,
    /// The address that it gets.
    pub yours: Ipv4Addr,
    pub card: Mac,
    pub options: Vec<(u8, Vec<u8>)>,
}

impl Dhcp {
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.operation, 1, 6, 0];
        bytes.extend(self.number.to_be_bytes());
        bytes.extend([0; 2]);
        bytes.extend(self.flags.to_be_bytes());
        bytes.extend(self.client.octets());
        bytes.extend(self.yours.octets());
        bytes.extend([0; 8]);
        bytes.extend(self.card);
        bytes.resize(236, 0);
        bytes.extend([99, 130, 83, 99]);
        for (kind, value) in &self.options {
            bytes.extend([*kind, u8::try_from(value.len()).unwrap()]);
            bytes.extend(value);
        }
        bytes.push(255);
        bytes
    }

    pub fn read(bytes: &[u8]) -> Reading<Self> {
        need(bytes.len() >= 241, "DHCP: too short")?;
        need(bytes[1..4] == [1, 6, 0], "DHCP: wrong kind of card")?;
        need(bytes[236..240] == [99, 130, 83, 99], "DHCP: no options")?;
        need(bytes[34..236].iter().all(|byte| *byte == 0), "DHCP: a leak")?;
        let mut options = Vec::new();
        let mut at = 240;
        loop {
            match *bytes.get(at).ok_or("DHCP: no end")? {
                0 => at += 1,
                255 => break,
                kind => {
                    let length = usize::from(*bytes.get(at + 1).ok_or("DHCP: half")?);
                    let value = bytes.get(at + 2..at + 2 + length).ok_or("DHCP: half")?;
                    need(
                        options.iter().all(|(other, _)| *other != kind),
                        "DHCP: an option twice",
                    )?;
                    options.push((kind, value.to_vec()));
                    at += 2 + length;
                }
            }
        }
        let rest = &bytes[at + 1..];
        need(rest.iter().all(|byte| *byte == 0), "DHCP: after the end")?;
        Ok(Self {
            operation: bytes[0],
            number: word(bytes, 4),
            flags: half(bytes, 10),
            client: address(bytes, 12),
            yours: address(bytes, 16),
            card: bytes[28..34].try_into().unwrap(),
            options,
        })
    }

    pub fn option(&self, kind: u8) -> Option<&[u8]> {
        let found = self.options.iter().find(|(other, _)| *other == kind);
        found.map(|(_, value)| &value[..])
    }

    pub fn address(&self, kind: u8) -> Option<Ipv4Addr> {
        self.option(kind).map(|value| address(value, 0))
    }

    /// Returns the kind of the message: 1 is `DISCOVER`, and 3 is `REQUEST`.
    pub fn kind(&self) -> u8 {
        self.option(53).unwrap()[0]
    }
}

/// A question for a name server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub number: u16,
    /// As it was sent, without a dot at the end.
    pub name: String,
}

/// Writes a name as RFC 1035 has it, without the shorter form.
pub fn name_bytes(name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for part in name.split('.').filter(|part| !part.is_empty()) {
        bytes.push(u8::try_from(part.len()).unwrap());
        bytes.extend(part.bytes());
    }
    bytes.push(0);
    bytes
}

impl Question {
    pub fn read(bytes: &[u8]) -> Reading<Self> {
        need(bytes.len() >= 12, "DNS: too short")?;
        // A usual question that asks the server to find out everything.
        need(half(bytes, 2) == 0x0100, "DNS: wrong flags")?;
        need(
            bytes[4..12] == [0, 1, 0, 0, 0, 0, 0, 0],
            "DNS: not exactly one question",
        )?;
        let mut parts = Vec::new();
        let mut at = 12;
        loop {
            let length = usize::from(*bytes.get(at).ok_or("DNS: no end")?);
            at += 1;
            if length == 0 {
                break;
            }
            need(length < 64, "DNS: wrong part")?;
            let part = bytes.get(at..at + length).ok_or("DNS: half a part")?;
            parts.push(String::from_utf8(part.to_vec()).map_err(|_| "DNS: text")?);
            at += length;
        }
        need(bytes[at..] == [0, 1, 0, 1], "DNS: not a question for IPv4")?;
        Ok(Self {
            number: half(bytes, 0),
            name: parts.join("."),
        })
    }
}

/// An answer of a name server.
#[derive(Clone, Debug)]
pub struct Reply {
    pub number: u16,
    pub flags: u16,
    /// Each with its kind and class.
    pub questions: Vec<(String, u16, u16)>,
    /// The name, the kind, the class and the value.
    pub answers: Vec<(String, u16, u16, Vec<u8>)>,
}

impl Reply {
    /// Answers with these addresses.
    pub fn new(question: &Question, addresses: &[Ipv4Addr]) -> Self {
        let answers = addresses.iter().map(|address| {
            let name = question.name.clone();
            (name, 1, 1, address.octets().to_vec())
        });
        Self {
            number: question.number,
            flags: 0x8180,
            questions: vec![(question.name.clone(), 1, 1)],
            answers: answers.collect(),
        }
    }

    /// Answers with an error: 2 is that it cannot, 3 that there is no such name, 5 a refusal.
    pub fn error(question: &Question, error: u16) -> Self {
        let mut reply = Self::new(question, &[]);
        reply.flags |= error;
        reply
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(self.number.to_be_bytes());
        bytes.extend(self.flags.to_be_bytes());
        bytes.extend(u16::try_from(self.questions.len()).unwrap().to_be_bytes());
        bytes.extend(u16::try_from(self.answers.len()).unwrap().to_be_bytes());
        bytes.extend([0; 4]);
        for (name, kind, class) in &self.questions {
            bytes.extend(name_bytes(name));
            bytes.extend(kind.to_be_bytes());
            bytes.extend(class.to_be_bytes());
        }
        for (name, kind, class, value) in &self.answers {
            bytes.extend(name_bytes(name));
            bytes.extend(kind.to_be_bytes());
            bytes.extend(class.to_be_bytes());
            bytes.extend(300_u32.to_be_bytes());
            bytes.extend(u16::try_from(value.len()).unwrap().to_be_bytes());
            bytes.extend(value);
        }
        bytes
    }
}
