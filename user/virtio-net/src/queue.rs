//! A queue: the RAM through which packets go to the card, or come from it.
//!
//! The specification describes the queue in section 2.7 ("Split Virtqueues"), and what stands in
//! front of each packet in section 5.1.6.
//!
//! **The card can write anything here, at any time.** So the driver never uses a number from this
//! RAM as a place or a length. It reads three of them for each packet, compares each with what it
//! remembers itself, and refuses everything else. It writes a descriptor anew each time, in case the
//! card has changed it.
//!
//! One Page holds the queue itself:
//!
//! | From | Holds | Written by |
//! |---|---|---|
//! | 0 | The descriptors: up to 64 pieces of RAM, each with address, size and direction | Driver |
//! | 1,024 | The available ring: which of them the card has got | Driver |
//! | 2,048 | The used ring: which of them it has finished | Card |
//!
//! The packets have up to 32 Pages more, with two places in each. Descriptor 5 always leads to place
//! 5, so one bit for each place says who has it.

use protocol::memory::Pages;
use protocol::network_cards::MAX_PACKET;
use protocol::{Error, Failure};
use runtime::root::{DevicePages, Root, RootCalls};
use virtio::Addresses;

use crate::trouble::Trouble;

/// The most places that a queue uses, a power of 2.
pub const MOST_PLACES: u16 = 64;

/// How many bytes a place has.
pub const PLACE_SIZE: usize = 2_048;

/// How many bytes stand in front of each packet (`virtio_net_hdr`).
pub const HEADER_SIZE: usize = 12;

/// How many bytes of a place the card may use: these, and the largest packet.
pub const MOST_BYTES: usize = HEADER_SIZE + MAX_PACKET;

/// How many Pages the driver gets in one piece, and how many places are in them.
const PIECE: (u64, u16) = (4, 8);

/// How many such pieces a queue can need.
const PIECES: usize = 8;

/// Where the descriptors start.
const DESCRIPTORS: u64 = 0;
/// Where the available ring starts.
const AVAILABLE: u64 = 1_024;
/// Where the used ring starts.
const USED: u64 = 2_048;
/// How many bytes a descriptor has.
const DESCRIPTOR_SIZE: u64 = 16;

/// In a descriptor: the card writes there.
const CARD_WRITES: u16 = 1 << 1;

/// The contents of a place.
pub type Bytes = [u8; PLACE_SIZE];

/// In which direction packets go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the card to the driver.
    Receive,
    /// From the driver to the card.
    Send,
}

/// A queue, and the places for its packets.
#[derive(Debug)]
pub struct Queue {
    /// In which direction it goes.
    direction: Direction,
    /// The Page with the queue itself.
    page: DevicePages,
    /// The places, 8 in each piece. Those that a small queue does not need are `None`.
    pieces: [Option<DevicePages>; PIECES],
    /// How many places there are, a power of 2 up to [`MOST_PLACES`].
    size: u16,
    /// How many places the card has got since the start. It begins again at 0 after 65,535, and so
    /// does the next one.
    given: u16,
    /// How many of them it has given back.
    finished: u16,
    /// The places that the card has now, with one bit for each.
    with_card: u64,
}

impl Queue {
    /// Gets the RAM for a queue with so many places, a power of 2 up to [`MOST_PLACES`]. The driver
    /// has all of them.
    ///
    /// # Errors
    /// [`Trouble::NoMemory`].
    pub fn new(
        root: &Root<impl RootCalls>,
        direction: Direction,
        size: u16,
    ) -> Result<Self, Trouble> {
        let get = |count| {
            let pages = Pages::new(count).ok_or(Failure::Error(Error::OutOfMemory));
            let pages = pages.and_then(|pages| root.device_pages(pages));
            pages.map_err(Trouble::NoMemory)
        };
        let (pages, places) = PIECE;
        let mut pieces = [const { None }; PIECES];
        let needed = usize::from(size.div_ceil(places));
        for piece in pieces.iter_mut().take(needed) {
            *piece = Some(get(pages)?);
        }
        Ok(Self {
            direction,
            page: get(1)?,
            pieces,
            size,
            given: 0,
            finished: 0,
            with_card: 0,
        })
    }

    /// Returns where the card finds the parts of the queue.
    pub const fn addresses(&self) -> Addresses {
        let start = self.page.device().get();
        // All lie in this Page.
        Addresses {
            descriptors: start + DESCRIPTORS,
            available: start + AVAILABLE,
            used: start + USED,
        }
    }

    /// Returns how many places the driver has.
    pub fn room(&self) -> u16 {
        // There are never more bits than places.
        let with_card = self.with_card.count_ones();
        u16::try_from(with_card).map_or(0, |count| self.size.saturating_sub(count))
    }

    /// Returns a place that the driver has.
    pub fn free_place(&self) -> Option<u16> {
        let place = u16::try_from(self.with_card.trailing_ones()).ok()?;
        (place < self.size).then_some(place)
    }

    /// Returns the RAM of a place, and where it begins there.
    fn find(&self, place: u16) -> Result<(&DevicePages, u64), Trouble> {
        let (_, places) = PIECE;
        let piece = self.pieces.get(usize::from(place / places));
        let piece = piece.and_then(Option::as_ref).ok_or(Trouble::Nonsense)?;
        Ok((piece, u64::from(place % places) * PLACE_SIZE as u64))
    }

    /// Fills `copy` with the first bytes of a place that the driver has.
    ///
    /// # Errors
    /// None in practice.
    pub fn read(&self, place: u16, copy: &mut [u8]) -> Result<(), Trouble> {
        let (piece, start) = self.find(place)?;
        Ok(piece.read(start, copy)?)
    }

    /// Fills a place that the driver has, and gives it to the card. The card may use the first
    /// `length` bytes. It hears of that with [`publish`](Self::publish).
    ///
    /// `bytes` is the whole place, so nothing that was there before stays.
    ///
    /// # Errors
    /// None in practice.
    pub fn give(&mut self, place: u16, bytes: &Bytes, length: usize) -> Result<(), Trouble> {
        let (piece, start) = self.find(place)?;
        piece.write(start, bytes)?;
        let address = piece.device().get() + start;
        let length = u32::try_from(length).map_err(|_| Trouble::Nonsense)?;
        let flags = match self.direction {
            Direction::Receive => CARD_WRITES,
            Direction::Send => 0,
        };
        let descriptor = DESCRIPTORS + DESCRIPTOR_SIZE * u64::from(place);
        self.page.write_word(descriptor, address)?;
        self.page.write_word(descriptor + 8, length)?;
        self.page.write_word(descriptor + 12, flags)?;
        self.page.write_word(descriptor + 14, 0_u16)?;
        let entry = u64::from(self.given % self.size);
        self.page.write_word(AVAILABLE + 4 + 2 * entry, place)?;
        self.given = self.given.wrapping_add(1);
        self.with_card |= 1 << place;
        Ok(())
    }

    /// Lets the card see all places that it has got. The caller must notify it then.
    ///
    /// # Errors
    /// None in practice.
    pub fn publish(&self) -> Result<(), Trouble> {
        // The card may look at everything before this as soon as it sees the new number.
        self.page.keep_order();
        self.page.write_word(AVAILABLE + 2, self.given)?;
        self.page.keep_order();
        Ok(())
    }

    /// Returns a place that the card has given back since the last call, and how many bytes it says
    /// to have written there. `None` if there is no other. The driver has the place again.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if the card names a place that it does not have.
    pub fn take_back(&mut self) -> Result<Option<(u16, u32)>, Trouble> {
        let new = self.page.read_word::<u16>(USED + 2)?;
        let new = new.wrapping_sub(self.finished);
        if new == 0 {
            return Ok(None);
        }
        if u32::from(new) > self.with_card.count_ones() {
            return Err(Trouble::Nonsense);
        }
        // What the card has written before that number is there now.
        self.page.keep_order();
        let entry = USED + 4 + 8 * u64::from(self.finished % self.size);
        let place = self.page.read_word::<u32>(entry)?;
        let written = self.page.read_word::<u32>(entry + 4)?;
        let place = u16::try_from(place).map_err(|_| Trouble::Nonsense)?;
        if place >= self.size || self.with_card & 1 << place == 0 {
            return Err(Trouble::Nonsense);
        }
        self.finished = self.finished.wrapping_add(1);
        self.with_card &= !(1 << place);
        Ok(Some((place, written)))
    }
}
