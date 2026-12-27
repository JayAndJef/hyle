//! The packets that wait for the driver, and what the library sees of the card.

use alloc::collections::VecDeque;
use alloc::vec;

use protocol::Error;
use protocol::network_cards::MAX_PACKET;
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant;

/// How many packets can wait. One round of the library needs up to 49 places: one for each
/// connection, each question for a name, each `ping`, and DHCP.
pub(crate) const PLACES: usize = 128;

/// How many of them can be answers that a packet from outside has led to at once, such as a
/// refusal. Above that, such answers are dropped. So strangers cannot fill the queue.
pub(crate) const MOST_REPLIES: usize = 32;

/// A packet that waits.
struct Packet {
    /// How many bytes it has.
    length: usize,
    /// Whether it counts towards [`MOST_REPLIES`].
    is_reply: bool,
    /// Its bytes, and zeros behind them.
    bytes: [u8; MAX_PACKET],
}

/// The packets that wait for the driver, the oldest one first. It has its memory from the start.
pub(crate) struct Queue {
    /// The packets, at most [`PLACES`].
    packets: VecDeque<Packet>,
    /// How many of them are replies.
    replies: usize,
}

impl Queue {
    /// Is empty.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut packets = VecDeque::new();
        packets
            .try_reserve_exact(PLACES)
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self {
            packets,
            replies: 0,
        })
    }

    /// Returns how many packets wait.
    pub(crate) fn len(&self) -> usize {
        self.packets.len()
    }

    /// Returns how many places are free.
    pub(crate) fn free(&self) -> usize {
        PLACES.saturating_sub(self.len())
    }

    /// Drops all packets.
    pub(crate) fn clear(&mut self) {
        self.packets.clear();
        self.replies = 0;
    }

    /// Takes the oldest packet out and passes it on. Returns its length.
    pub(crate) fn take(&mut self, work: impl FnOnce(&mut [u8])) -> Option<usize> {
        let mut packet = self.packets.pop_front()?;
        self.replies = self.replies.saturating_sub(usize::from(packet.is_reply));
        work(packet.bytes.get_mut(..packet.length)?);
        Some(packet.length)
    }

    /// Adds a packet that `net` has made by itself, if there is room. `work` fills it.
    pub(crate) fn push(&mut self, length: usize, work: impl FnOnce(&mut [u8])) {
        let mut packet = Packet {
            length,
            is_reply: false,
            bytes: [0; MAX_PACKET],
        };
        if let Some(bytes) = packet.bytes.get_mut(..length) {
            work(bytes);
            self.add(packet);
        }
    }

    /// Lets `work` change the newest packet. It gets all bytes that a packet can have and the length,
    /// and returns a new length, or `None` if that stays.
    pub(crate) fn change_newest(
        &mut self,
        work: impl FnOnce(&mut [u8; MAX_PACKET], usize) -> Option<usize>,
    ) {
        if let Some(packet) = self.packets.back_mut()
            && let Some(length) = work(&mut packet.bytes, packet.length)
        {
            packet.length = length.min(MAX_PACKET);
        }
    }

    /// Adds a packet, or drops it if there is no room for one of this kind.
    fn add(&mut self, packet: Packet) {
        if self.free() == 0 || (packet.is_reply && self.replies >= MOST_REPLIES) {
            return;
        }
        self.replies = self.replies.saturating_add(usize::from(packet.is_reply));
        self.packets.push_back(packet);
    }
}

/// What the library sees of the card: at most one packet that has arrived, and the queue.
pub(crate) struct Line<'a> {
    /// The packet that has arrived, until the library takes it.
    pub(crate) arrived: Option<&'a [u8]>,
    /// Where packets to send go.
    pub(crate) queue: &'a mut Queue,
    /// The size of the largest packet.
    pub(crate) largest: usize,
}

/// A packet that the library reads.
pub(crate) struct Arrived<'a>(&'a [u8]);

impl RxToken for Arrived<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, work: F) -> R {
        work(self.0)
    }
}

/// A place in the queue that the library can fill.
pub(crate) struct Free<'a> {
    /// The queue.
    queue: &'a mut Queue,
    /// Whether this is for an answer to a packet that has arrived.
    is_reply: bool,
}

impl TxToken for Free<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, work: F) -> R {
        let mut packet = Packet {
            length,
            is_reply: self.is_reply,
            bytes: [0; MAX_PACKET],
        };
        if let Some(bytes) = packet.bytes.get_mut(..length) {
            let result = work(bytes);
            self.queue.add(packet);
            return result;
        }
        // The library keeps to the largest size that it was told. If it ever does not, the packet
        // is lost, and `net` goes on.
        work(&mut vec![0; length])
    }
}

impl Device for Line<'_> {
    type RxToken<'b>
        = Arrived<'b>
    where
        Self: 'b;
    type TxToken<'b>
        = Free<'b>
    where
        Self: 'b;

    fn receive(&mut self, _: Instant) -> Option<(Arrived<'_>, Free<'_>)> {
        let packet = self.arrived.take()?;
        let free = Free {
            queue: self.queue,
            is_reply: true,
        };
        Some((Arrived(packet), free))
    }

    fn transmit(&mut self, _: Instant) -> Option<Free<'_>> {
        (self.queue.free() > 0).then_some(Free {
            queue: self.queue,
            is_reply: false,
        })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = self.largest;
        capabilities
    }
}
