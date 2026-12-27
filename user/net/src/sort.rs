//! Looks at each packet from outside before the library does, and says who shall get it.
//!
//! Most of what strangers can send ends here: everything that is not for this computer alone, that
//! is damaged, or whose sender cannot be real.

use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use protocol::network::{End, Host};
use protocol::network_cards::{CardNumber, MAX_PACKET};
use smoltcp::wire::{
    DHCP_CLIENT_PORT, DHCP_SERVER_PORT, EthernetAddress, EthernetFrame, EthernetProtocol,
    Icmpv4Message, Icmpv4Packet, IpAddress, IpProtocol, Ipv4Packet, TcpOption, TcpPacket,
    TcpSeqNumber, UdpPacket,
};

use crate::stack::Place;

/// What a packet from outside is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sorted<'a> {
    /// The library answers it by itself, or refuses it.
    Usual,
    /// Somebody asks for the number of a card, or answers that.
    Arp,
    /// It belongs to a connection, or wants to open one.
    Tcp {
        /// The other computer.
        other: End,
        /// The own port.
        port: NonZeroU16,
        /// What it wants.
        wish: Wish,
    },
    /// A DHCP server says something.
    Dhcp {
        /// Its address.
        server: Host,
        /// What it says.
        text: &'a [u8],
    },
    /// Somebody has sent this to a port of UDP.
    Udp {
        /// The other computer.
        other: End,
        /// The own port.
        port: NonZeroU16,
        /// What it has sent.
        text: &'a [u8],
    },
    /// The answer to a `ping`.
    Echo {
        /// Who answers.
        other: Host,
        /// The number of the `ping`.
        number: u16,
        /// Its number in a row of them.
        sequence: u16,
        /// The bytes that have come back.
        bytes: &'a [u8],
    },
}

/// What a packet of TCP wants, as far as `net` needs to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wish {
    /// Whether it wants to open a connection.
    pub(crate) opens: bool,
    /// Whether it has the mark for that, whatever else it wants.
    pub(crate) begins: bool,
    /// Whether it breaks one off.
    pub(crate) resets: bool,
    /// Whether the other computer takes no more bytes at the moment.
    pub(crate) is_full: bool,
    /// How many bytes it takes, before the scale.
    pub(crate) window: u16,
    /// How often this number must be doubled in all later packets. Only the first one says that.
    pub(crate) scale: u8,
    /// The number of the byte that it expects next, if it says that.
    pub(crate) expects: Option<i32>,
    /// The number of its first byte.
    pub(crate) number: i32,
    /// How many bytes it has.
    pub(crate) count: i32,
    /// Whether it says that nothing more comes after them.
    pub(crate) ends: bool,
}

impl Wish {
    /// Returns the number after its last byte.
    pub(crate) const fn end(&self) -> i32 {
        self.number.wrapping_add(self.count)
    }
}

/// What a packet of TCP is that this computer sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sent {
    /// The own port.
    pub(crate) port: u16,
    /// The other computer, and its port.
    pub(crate) other: (Ipv4Addr, u16),
    /// The number of its first byte.
    pub(crate) number: i32,
    /// How many numbers it takes: one for each byte, for the beginning and for the end.
    pub(crate) count: i32,
    /// How many bytes it has.
    pub(crate) bytes: usize,
    /// The number of the byte that this computer expects next, if the packet says that.
    pub(crate) confirms: Option<i32>,
    /// How many bytes it takes.
    pub(crate) window: u16,
    /// Whether it refuses a packet that belongs to no connection. Its number is then the one that
    /// this packet has asked for.
    pub(crate) refuses: bool,
}

impl Sent {
    /// Reads a packet to send. `None` if it is not one of TCP.
    pub(crate) fn read(packet: &[u8]) -> Option<Self> {
        let frame = EthernetFrame::new_checked(packet).ok()?;
        if frame.ethertype() != EthernetProtocol::Ipv4 {
            return None;
        }
        let packet = Ipv4Packet::new_checked(frame.payload()).ok()?;
        if packet.next_header() != IpProtocol::Tcp {
            return None;
        }
        let segment = TcpPacket::new_checked(packet.payload()).ok()?;
        Some(Self {
            port: segment.src_port(),
            other: (packet.dst_addr(), segment.dst_port()),
            number: segment.seq_number().0,
            count: i32::try_from(segment.segment_len()).ok()?,
            bytes: segment.payload().len(),
            confirms: segment.ack().then(|| segment.ack_number().0),
            window: segment.window_len(),
            refuses: segment.rst() && !segment.ack(),
        })
    }
}

/// Changes the number of a packet of TCP to send.
pub(crate) fn renumber(packet: &mut [u8], number: i32) {
    change(packet, |segment| {
        segment.set_seq_number(TcpSeqNumber(number))
    });
}

/// Changes something in the header of a packet of TCP. `None` if it is not one.
pub(crate) fn change(
    packet: &mut [u8],
    work: impl FnOnce(&mut TcpPacket<&mut [u8]>),
) -> Option<()> {
    let mut frame = EthernetFrame::new_checked(packet).ok()?;
    let mut inner = Ipv4Packet::new_checked(frame.payload_mut()).ok()?;
    let (source, target) = (inner.src_addr(), inner.dst_addr());
    let mut segment = TcpPacket::new_checked(inner.payload_mut()).ok()?;
    work(&mut segment);
    segment.fill_checksum(&IpAddress::Ipv4(source), &IpAddress::Ipv4(target));
    Some(())
}

/// Returns a copy of a packet of TCP with a change in its header.
fn changed(
    packet: &[u8],
    work: impl FnOnce(&mut TcpPacket<&mut [u8]>),
) -> Option<([u8; MAX_PACKET], usize)> {
    let mut copy = [0; MAX_PACKET];
    let bytes = copy.get_mut(..packet.len())?;
    bytes.copy_from_slice(packet);
    change(bytes, work)?;
    Some((copy, packet.len()))
}

/// Returns a copy of a packet of TCP in which the other computer takes one more byte.
pub(crate) fn with_room(packet: &[u8]) -> Option<([u8; MAX_PACKET], usize)> {
    changed(packet, |segment| segment.set_window_len(1))
}

/// Returns a copy of a packet of TCP that confirms everything before this number, and in which the
/// other computer takes so many bytes from there on.
pub(crate) fn confirming(
    packet: &[u8],
    number: i32,
    window: u16,
) -> Option<([u8; MAX_PACKET], usize)> {
    changed(packet, |segment| {
        segment.set_ack_number(TcpSeqNumber(number));
        segment.set_window_len(window);
    })
}

/// Turns a packet of TCP into one without bytes that only asks how far this computer is. `next` is
/// the number that it expects, and `expected` the one that the other computer expects.
pub(crate) fn question(
    packet: &[u8],
    next: i32,
    expected: i32,
) -> Option<([u8; MAX_PACKET], usize)> {
    let (mut copy, length) = shorten(packet, 0)?;
    change(copy.get_mut(..length)?, |segment| {
        segment.clear_flags();
        segment.set_ack(true);
        segment.set_seq_number(TcpSeqNumber(next.wrapping_sub(1)));
        segment.set_ack_number(TcpSeqNumber(expected));
    })?;
    Some((copy, length))
}

/// How many bytes the headers of Ethernet, IPv4 and TCP have together, without options.
pub(crate) const HEADERS: usize = 14 + 20 + 20;

/// What a packet of TCP says that `net` makes by itself.
pub(crate) struct Segment<'a> {
    /// The number of its first byte.
    pub(crate) number: i32,
    /// The number up to which it confirms everything.
    pub(crate) confirms: i32,
    /// How many bytes this computer takes from there on.
    pub(crate) window: u16,
    /// Whether nothing more comes after its bytes.
    pub(crate) ends: bool,
    /// Its bytes.
    pub(crate) bytes: &'a [u8],
}

/// Fills a packet of TCP. The addresses and ports come from an earlier one of the same connection.
/// `packet` has [`HEADERS`] and the bytes. `None` if the earlier one is none.
pub(crate) fn fill(packet: &mut [u8], earlier: &[u8; HEADERS], text: &Segment<'_>) -> Option<()> {
    let (headers, bytes) = packet.split_at_mut_checked(HEADERS)?;
    headers.copy_from_slice(earlier);
    bytes
        .get_mut(..text.bytes.len())?
        .copy_from_slice(text.bytes);
    let total = packet.len().checked_sub(14)?;
    let mut frame = EthernetFrame::new_checked(&mut *packet).ok()?;
    let mut inner = Ipv4Packet::new_unchecked(frame.payload_mut());
    inner.set_total_len(u16::try_from(total).ok()?);
    inner.fill_checksum();
    TcpPacket::new_unchecked(inner.payload_mut()).set_header_len(20);
    change(packet, |segment| {
        segment.clear_flags();
        segment.set_ack(true);
        segment.set_psh(!text.bytes.is_empty());
        segment.set_fin(text.ends);
        segment.set_seq_number(TcpSeqNumber(text.number));
        segment.set_ack_number(TcpSeqNumber(text.confirms));
        segment.set_window_len(text.window);
    })
}

/// Returns a copy of a packet of TCP that has only its first `count` bytes, and does not say that
/// nothing more comes.
pub(crate) fn shorten(packet: &[u8], count: usize) -> Option<([u8; MAX_PACKET], usize)> {
    let mut copy = [0; MAX_PACKET];
    let bytes = copy.get_mut(..packet.len())?;
    bytes.copy_from_slice(packet);
    let mut frame = EthernetFrame::new_checked(&mut *bytes).ok()?;
    let mut inner = Ipv4Packet::new_checked(frame.payload_mut()).ok()?;
    let segment = TcpPacket::new_checked(inner.payload_mut()).ok()?;
    let segment = usize::from(segment.header_len()).saturating_add(count);
    let total = usize::from(inner.header_len()).saturating_add(segment);
    inner.set_total_len(u16::try_from(total).ok()?.min(inner.total_len()));
    inner.fill_checksum();
    change(bytes, |segment| segment.set_fin(false))?;
    Some((copy, packet.len()))
}

/// Returns a copy of a packet of TCP that has no bytes, and only says that nothing more comes after
/// this number.
pub(crate) fn only_end(packet: &[u8], end: i32) -> Option<([u8; MAX_PACKET], usize)> {
    let (mut copy, length) = shorten(packet, 0)?;
    change(copy.get_mut(..length)?, |segment| {
        segment.set_seq_number(TcpSeqNumber(end));
        segment.set_fin(true);
    })?;
    Some((copy, length))
}

/// Says what a packet is. `None` means that nobody shall get it.
pub(crate) fn sort(packet: &[u8], card: CardNumber, place: Option<Place>) -> Option<Sorted<'_>> {
    let frame = EthernetFrame::new_checked(packet).ok()?;
    let own = EthernetAddress(card.bytes());
    let is_for_all = frame.dst_addr().is_broadcast();
    if !(is_for_all || frame.dst_addr() == own) || !frame.src_addr().is_unicast() {
        return None;
    }
    match frame.ethertype() {
        // The library looks at both addresses itself.
        EthernetProtocol::Arp => place.map(|_| Sorted::Arp),
        EthernetProtocol::Ipv4 => sort_ip(frame.payload(), is_for_all, place),
        _ => None,
    }
}

/// Does the same with the part behind the header of Ethernet.
fn sort_ip(packet: &[u8], is_for_all: bool, place: Option<Place>) -> Option<Sorted<'_>> {
    let packet = Ipv4Packet::new_checked(packet).ok()?;
    // For the library, a fragment would be a whole packet.
    let is_fragment = packet.more_frags() || packet.frag_offset() != 0;
    if packet.version() != 4 || !packet.verify_checksum() || is_fragment {
        return None;
    }
    let source = Host::new(packet.src_addr())?;
    if place.is_some_and(|place| !place.is_other(source.get())) {
        return None;
    }
    let target = packet.dst_addr();
    let payload = packet.payload();
    if packet.next_header() == IpProtocol::Udp
        && let Some(sorted) = sort_dhcp(payload, source, target)
    {
        return sorted;
    }
    // Nothing that went to several computers is answered.
    if is_for_all || place.is_none_or(|place| target != place.own.get()) {
        return None;
    }
    match packet.next_header() {
        IpProtocol::Tcp => sort_tcp(payload, source, target),
        IpProtocol::Udp => sort_udp(payload, source, target),
        IpProtocol::Icmp => sort_icmp(payload, source),
        _ => Some(Sorted::Usual),
    }
}

/// Returns the other end of a connection.
fn end(address: Host, port: u16) -> Option<End> {
    Some(End {
        address: address.get(),
        port: NonZeroU16::new(port)?,
    })
}

/// Recognizes what goes to the port for DHCP. The address can be any: the own one, that of
/// everybody, or the one that the server offers. The inner `None` means that the packet is wrong.
fn sort_dhcp(payload: &[u8], source: Host, target: Ipv4Addr) -> Option<Option<Sorted<'_>>> {
    let packet = UdpPacket::new_checked(payload).ok()?;
    if packet.dst_port() != DHCP_CLIENT_PORT {
        return None;
    }
    let is_right = packet.src_port() == DHCP_SERVER_PORT
        && packet.verify_checksum(&IpAddress::Ipv4(source.get()), &IpAddress::Ipv4(target));
    Some(is_right.then(|| Sorted::Dhcp {
        server: source,
        text: packet.payload(),
    }))
}

/// Looks at a packet of TCP.
fn sort_tcp(payload: &[u8], source: Host, target: Ipv4Addr) -> Option<Sorted<'_>> {
    let packet = TcpPacket::new_checked(payload).ok()?;
    if !packet.verify_checksum(&IpAddress::Ipv4(source.get()), &IpAddress::Ipv4(target)) {
        return None;
    }
    Some(Sorted::Tcp {
        other: end(source, packet.src_port())?,
        port: NonZeroU16::new(packet.dst_port())?,
        wish: Wish {
            begins: packet.syn(),
            opens: packet.syn() && !packet.ack() && !packet.rst() && !packet.fin(),
            resets: packet.rst(),
            is_full: packet.window_len() == 0,
            window: packet.window_len(),
            scale: read_scale(packet.options()),
            expects: packet.ack().then(|| packet.ack_number().0),
            number: packet.seq_number().0,
            count: i32::try_from(packet.payload().len()).ok()?,
            ends: packet.fin(),
        },
    })
}

/// Finds the scale of the window. Without one, or with a mistake before it, it is 0.
fn read_scale(options: &[u8]) -> u8 {
    let mut rest = options;
    while let Ok((next, option)) = TcpOption::parse(rest) {
        match option {
            // The library uses the same limit, which is that of RFC 7323.
            TcpOption::WindowScale(scale) => return scale.min(14),
            TcpOption::EndOfList => return 0,
            _ => rest = next,
        }
    }
    0
}

/// Looks at a packet of UDP.
fn sort_udp(payload: &[u8], source: Host, target: Ipv4Addr) -> Option<Sorted<'_>> {
    let packet = UdpPacket::new_checked(payload).ok()?;
    if !packet.verify_checksum(&IpAddress::Ipv4(source.get()), &IpAddress::Ipv4(target)) {
        return None;
    }
    Some(Sorted::Udp {
        other: end(source, packet.src_port())?,
        port: NonZeroU16::new(packet.dst_port())?,
        text: packet.payload(),
    })
}

/// Looks at a packet of ICMP. Reports of mistakes are dropped, because everybody can forge them.
fn sort_icmp(payload: &[u8], source: Host) -> Option<Sorted<'_>> {
    let packet = Icmpv4Packet::new_checked(payload).ok()?;
    if !packet.verify_checksum() {
        return None;
    }
    match (packet.msg_type(), packet.msg_code()) {
        (Icmpv4Message::EchoRequest, 0) => Some(Sorted::Usual),
        (Icmpv4Message::EchoReply, 0) => Some(Sorted::Echo {
            other: source,
            number: packet.echo_ident(),
            sequence: packet.echo_seq_no(),
            bytes: packet.data(),
        }),
        _ => None,
    }
}
