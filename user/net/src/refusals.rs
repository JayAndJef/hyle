//! Corrects the refusals of the library, so that the other computer can tell what was refused.
//!
//! | Refusal | The library | It must |
//! |---|---|---|
//! | ICMP, of a packet for which nobody is there | Builds the header of the packet anew, and leaves out its number, its flags and its options | Contain the start of the packet as it was (RFC 1122, 3.2.2) |
//! | TCP, of a packet that confirms nothing | Has no numbers, unless the packet wants to open a connection | Confirm everything in the packet (RFC 9293, 3.10.7.1) |
//!
//! The library has decided already that there is a refusal, and to which card it goes. Only what is
//! in it changes here.

use protocol::network_cards::MAX_PACKET;
use smoltcp::wire::{
    EthernetFrame, EthernetProtocol, Icmpv4Message, Icmpv4Packet, IpProtocol, Ipv4Packet,
    TcpPacket, TcpSeqNumber,
};

use crate::sort::change;

/// How many bytes the headers of Ethernet, IP and ICMP have in a packet of this program.
const FRAME_HEADER: usize = 14;
/// The second one of them, without options.
const IP_HEADER: usize = 20;
/// The third one.
const ICMP_HEADER: usize = 8;

/// How many bytes a refusal can have without the header of Ethernet. Every computer takes that many
/// (RFC 1122, 3.3.2).
const LARGEST: usize = 576;

/// Corrects the first `length` bytes of `answer`, if they refuse the packet `arrived`. Returns how
/// many bytes the answer has then, or `None` if it stays as it is.
pub(crate) fn correct(
    answer: &mut [u8; MAX_PACKET],
    length: usize,
    arrived: &[u8],
) -> Option<usize> {
    let frame = EthernetFrame::new_checked(answer.get(..length)?).ok()?;
    let refused = EthernetFrame::new_checked(arrived).ok()?;
    if (frame.ethertype(), refused.ethertype()) != (EthernetProtocol::Ipv4, EthernetProtocol::Ipv4)
    {
        return None;
    }
    let packet = Ipv4Packet::new_checked(frame.payload()).ok()?;
    let refused = refused.payload();
    match packet.next_header() {
        IpProtocol::Icmp => {
            let kind = Icmpv4Packet::new_checked(packet.payload()).ok()?.msg_type();
            (kind == Icmpv4Message::DstUnreachable).then_some(())?;
            quote(answer, refused)
        }
        IpProtocol::Tcp => confirm(answer.get_mut(..length)?, refused).map(|()| length),
        _ => None,
    }
}

/// Puts the start of the refused packet into a refusal of ICMP.
fn quote(answer: &mut [u8; MAX_PACKET], refused: &[u8]) -> Option<usize> {
    let whole = Ipv4Packet::new_checked(refused).ok()?.total_len();
    let headers = IP_HEADER.saturating_add(ICMP_HEADER);
    let count = usize::from(whole).min(LARGEST.saturating_sub(headers));
    let quoted = refused.get(..count)?;
    let start = FRAME_HEADER.saturating_add(headers);
    let length = start.saturating_add(count);
    answer.get_mut(start..length)?.copy_from_slice(quoted);

    let packet = answer.get_mut(FRAME_HEADER..length)?;
    let total = u16::try_from(packet.len()).ok()?;
    // The old length can be larger or smaller, so nothing checks it here.
    let mut packet = Ipv4Packet::new_unchecked(packet);
    packet.set_total_len(total);
    packet.fill_checksum();
    let mut packet = Ipv4Packet::new_checked(packet.into_inner()).ok()?;
    Icmpv4Packet::new_checked(packet.payload_mut())
        .ok()?
        .fill_checksum();
    Some(length)
}

/// Lets a refusal of TCP confirm all that is in the refused packet, if that confirms nothing itself.
fn confirm(answer: &mut [u8], refused: &[u8]) -> Option<()> {
    let refused = Ipv4Packet::new_checked(refused).ok()?;
    let refused = TcpPacket::new_checked(refused.payload()).ok()?;
    if refused.ack() {
        return None;
    }
    let count = i32::try_from(refused.segment_len()).ok()?;
    let end = TcpSeqNumber(refused.seq_number().0.wrapping_add(count));
    change(answer, |segment| {
        if segment.rst() && !segment.ack() {
            segment.set_ack(true);
            segment.set_ack_number(end);
        }
    })
}
