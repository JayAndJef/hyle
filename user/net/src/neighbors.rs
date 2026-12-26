//! The numbers of the other cards in this network, and asking for them with ARP.
//!
//! The library does this too, and keeps the numbers. But it asks at most once each second for all
//! connections together, and always for the first one that needs it. So a program that connects to
//! an address at which nobody answers would keep all others waiting. `net` asks by itself, for
//! each address once a second, and passes the answers on to the library.

use alloc::vec::Vec;
use core::net::Ipv4Addr;

use protocol::Error;
use protocol::network_cards::CardNumber;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr,
};

use crate::clock::SECOND;
use crate::queue::Queue;
use crate::stack::Place;

/// How long the library keeps a number.
const LIFETIME: u64 = 60 * SECOND;

/// How long before the end of that `net` asks again, so that nothing has to wait.
const EARLY: u64 = 5 * SECOND;

/// How long it waits for an answer before it asks again.
const PAUSE: u64 = SECOND;

/// How many addresses it knows about at once. As many as the library keeps.
const MOST: usize = 64;

/// What is known about one address.
#[derive(Clone, Copy, Debug)]
struct Neighbor {
    /// The address.
    address: Ipv4Addr,
    /// How long the library knows the number of its card. In the past if it does not.
    known_until: u64,
    /// When `net` may ask again.
    ask_at: u64,
}

/// All addresses in this network that matter at the moment.
#[derive(Debug)]
pub(crate) struct Neighbors {
    /// The addresses. It has its memory from the start.
    all: Vec<Neighbor>,
}

impl Neighbors {
    /// Knows nobody.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut all = Vec::new();
        all.try_reserve_exact(MOST)
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self { all })
    }

    /// Forgets all.
    pub(crate) fn clear(&mut self) {
        self.all.clear();
    }

    /// Returns the entry for an address. If there is no room, the oldest one goes.
    fn entry(&mut self, address: Ipv4Addr) -> Option<&mut Neighbor> {
        let mut all = self.all.iter();
        let index = all.position(|one| one.address == address);
        let new = Neighbor {
            address,
            known_until: 0,
            ask_at: 0,
        };
        let index = if let Some(index) = index {
            index
        } else if self.all.len() < MOST {
            self.all.push(new);
            self.all.len().saturating_sub(1)
        } else {
            let all = self.all.iter().enumerate();
            let (oldest, _) = all.min_by_key(|(_, one)| one.known_until.max(one.ask_at))?;
            *self.all.get_mut(oldest)? = new;
            oldest
        };
        self.all.get_mut(index)
    }

    /// Reads a packet of ARP that the library gets too, and learns from it what the library does.
    pub(crate) fn learn(&mut self, packet: &[u8], place: Place, now: u64) {
        let arp = EthernetFrame::new_checked(packet)
            .and_then(|frame| ArpRepr::parse(&ArpPacket::new_checked(frame.payload())?));
        if let Ok(ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Request | ArpOperation::Reply,
            source_hardware_addr: card,
            source_protocol_addr: address,
            target_protocol_addr: target,
            ..
        }) = arp
            && target == place.own.get()
            && place.is_near(address)
            && card.is_unicast()
            && let Some(neighbor) = self.entry(address)
        {
            neighbor.known_until = now.saturating_add(LIFETIME);
        }
    }

    /// Makes sure that somebody asks for the number of the card at this address if it is not known,
    /// or not for much longer. Returns when that is due again.
    pub(crate) fn look_for(
        &mut self,
        address: Ipv4Addr,
        (card, own): (CardNumber, Ipv4Addr),
        queue: &mut Queue,
        now: u64,
    ) -> Option<u64> {
        let neighbor = self.entry(address)?;
        let due = neighbor.known_until.saturating_sub(EARLY);
        let due = due.max(neighbor.ask_at);
        if now < due {
            return Some(due);
        }
        neighbor.ask_at = now.saturating_add(PAUSE);
        let question = ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Request,
            source_hardware_addr: EthernetAddress(card.bytes()),
            source_protocol_addr: own,
            target_hardware_addr: EthernetAddress::BROADCAST,
            target_protocol_addr: address,
        };
        let header = EthernetRepr {
            src_addr: EthernetAddress(card.bytes()),
            dst_addr: EthernetAddress::BROADCAST,
            ethertype: EthernetProtocol::Arp,
        };
        let length = header.buffer_len().saturating_add(question.buffer_len());
        queue.push(length, |bytes| {
            let mut frame = EthernetFrame::new_unchecked(bytes);
            header.emit(&mut frame);
            question.emit(&mut ArpPacket::new_unchecked(frame.payload_mut()));
        });
        Some(neighbor.ask_at)
    }
}
