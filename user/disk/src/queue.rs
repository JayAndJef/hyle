//! The memory that the driver shares with the device: the queue with its three parts, the header
//! and the result of the one request, and the blocks.
//!
//! The specification describes the queue in section 2.7 ("Split Virtqueues"), and the request of
//! a disk in section 5.2.6.
//!
//! **The device can write anything here, at any time.** So the driver never uses a number from
//! this memory as a place or a length. It reads four of them, compares each with the only one
//! that is right, and refuses everything else. What it needs itself, it keeps in its own memory.
//!
//! One Page holds everything but the blocks:
//!
//! | From | Holds | Written by |
//! |---|---|---|
//! | 0 | The descriptors: up to 32 pieces of memory, each with address, size and direction | Driver |
//! | 512 | The available ring: which requests there are | Driver |
//! | 1,024 | The used ring: which of them are finished | Device |
//! | 2,048 | The header: read or write, and from where | Driver |
//! | 2,064 | The result, 1 byte | Device |

use protocol::Failure;
use protocol::disk::BLOCK_SIZE;
use protocol::memory::Pages;
use runtime::buffer::OutsideBuffer;
use runtime::root::{DevicePages, Mapping, Root, RootCalls};

use crate::trouble::Trouble;

/// The most descriptors that the driver uses, a power of 2.
pub const MOST_DESCRIPTORS: u16 = 32;

/// How many descriptors a request has besides those for blocks: for the header and the result.
pub const OTHER_DESCRIPTORS: u16 = 2;

/// How many bytes lie in one piece for the device: 4 Pages, the most that the root program gives.
pub const PIECE_SIZE: u64 = 4 * BLOCK_SIZE;

/// How many such pieces there are for blocks. Together, they hold 16.
const PIECES: usize = 4;

/// Where the descriptors start.
const DESCRIPTORS: u64 = 0;
/// Where the available ring starts.
const AVAILABLE: u64 = 512;
/// Where the used ring starts.
const USED: u64 = 1_024;
/// Where the header starts.
const HEADER: u64 = 2_048;
/// Where the result is.
const RESULT: u64 = 2_064;

/// How many bytes a descriptor has.
const DESCRIPTOR_SIZE: u64 = 16;
/// How many bytes the header has.
const HEADER_SIZE: u32 = 16;

/// In a descriptor: another one follows.
const NEXT: u16 = 1 << 0;
/// In a descriptor: the device writes there.
const DEVICE_WRITES: u16 = 1 << 1;

/// What the result holds until the device has written it. It is no result.
const NO_RESULT: u8 = 0xff;

/// What the disk should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Read blocks.
    Read,
    /// Write blocks.
    Write,
    /// Store everything.
    Flush,
}

impl Kind {
    /// Returns its number in the header.
    const fn number(self) -> u32 {
        match self {
            Self::Read => 0,
            Self::Write => 1,
            Self::Flush => 4,
        }
    }
}

/// A request to the disk.
#[derive(Clone, Copy, Debug)]
pub struct Order {
    /// What to do.
    pub kind: Kind,
    /// The first sector. A sector has 512 bytes. 0 for a flush.
    pub sector: u64,
    /// How many bytes of blocks there are. 0 for a flush.
    pub size: u32,
    /// How many bytes one descriptor may name, a power of 2 from 512 to [`PIECE_SIZE`]. `size` is
    /// so small that there are enough descriptors.
    pub step: u32,
}

/// How far a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The device has not finished it.
    Working,
    /// It has succeeded.
    Done,
    /// It has failed, and the device can go on.
    Failed,
    /// The device has written something that no working device writes. Whether it has finished
    /// the request is not certain.
    Nonsense,
}

/// What the driver does wrong once, for the test of the whole system.
#[cfg(feature = "testing")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mischief {
    /// It crashes while the device works on a request.
    Crash,
    /// It tells the device to write to an address that does not belong to it.
    WrongAddress,
}

#[cfg(feature = "testing")]
impl Mischief {
    /// An address that the root program has not given to the driver. If nothing limits the
    /// device, this can be the RAM of anybody.
    pub const ADDRESS: u64 = 0x0060_0000;
}

/// All memory of the queue.
#[derive(Debug)]
pub struct Queue {
    /// The Page with everything but the blocks.
    control: DevicePages,
    /// The blocks.
    blocks: [DevicePages; PIECES],
    /// How many descriptors there are, a power of 2 up to [`MOST_DESCRIPTORS`].
    size: u16,
    /// How many requests there have been since the last [`Queue::clear`].
    count: u16,
    /// The request that is running.
    order: Option<Order>,
    /// What to do wrong with the next request.
    #[cfg(feature = "testing")]
    pub mischief: Option<Mischief>,
}

/// Where the device finds the parts of the queue.
#[derive(Clone, Copy, Debug)]
pub struct Addresses {
    /// The descriptors.
    pub descriptors: u64,
    /// The available ring.
    pub available: u64,
    /// The used ring.
    pub used: u64,
}

/// Memory that has been asked for, piece by piece. If one is refused, the others stay here for
/// the next time: the root program does not use such Pages again for anybody else, so giving
/// them back would waste them.
#[derive(Debug, Default)]
pub struct Pieces {
    /// The Page with everything but the blocks.
    control: Option<DevicePages>,
    /// Those for the blocks.
    blocks: [Option<DevicePages>; PIECES],
}

impl Pieces {
    /// Gets what is missing, and makes a queue out of all of it.
    ///
    /// # Errors
    /// [`Trouble::NoMemory`].
    pub fn complete(&mut self, root: &Root<impl RootCalls>) -> Result<Queue, Trouble> {
        fill(&mut self.control, root, 1)?;
        for piece in &mut self.blocks {
            fill(piece, root, PIECE_SIZE / BLOCK_SIZE)?;
        }
        let [a, b, c, d] = &mut self.blocks;
        let taken = (self.control.take(), a.take(), b.take(), c.take(), d.take());
        let (Some(control), Some(a), Some(b), Some(c), Some(d)) = taken else {
            return Err(Trouble::NoMemory(Failure::Malformed));
        };
        Ok(Queue {
            control,
            blocks: [a, b, c, d],
            size: MOST_DESCRIPTORS,
            count: 0,
            order: None,
            #[cfg(feature = "testing")]
            mischief: None,
        })
    }
}

/// Gets memory for one place, if it is empty.
///
/// # Errors
/// [`Trouble::NoMemory`].
fn fill(
    place: &mut Option<DevicePages>,
    root: &Root<impl RootCalls>,
    pages: u64,
) -> Result<(), Trouble> {
    if place.is_none() {
        let pages = Pages::new(pages).ok_or(Trouble::NoMemory(Failure::Malformed))?;
        *place = Some(root.device_pages(pages).map_err(Trouble::NoMemory)?);
    }
    Ok(())
}

/// The driver itself has computed a wrong place, which cannot happen. The request fails then.
impl From<OutsideBuffer> for Trouble {
    fn from(OutsideBuffer: OutsideBuffer) -> Self {
        Self::Nonsense
    }
}

impl Queue {
    /// Forgets everything, and starts with so many descriptors, a power of 2 up to
    /// [`MOST_DESCRIPTORS`]. **Only after the device has finished its reset.** Before that, it
    /// can still write here.
    ///
    /// # Errors
    /// None in practice.
    pub fn clear(&mut self, size: u16) -> Result<(), Trouble> {
        self.control.write(0, &[0; 4_096])?;
        self.size = size;
        self.count = 0;
        self.order = None;
        Ok(())
    }

    /// Returns where the device finds the parts of the queue.
    pub const fn addresses(&self) -> Addresses {
        let start = self.control.device().get();
        // All lie in this Page.
        Addresses {
            descriptors: start + DESCRIPTORS,
            available: start + AVAILABLE,
            used: start + USED,
        }
    }

    /// Puts a request into the queue. The one before is finished. The caller must notify the
    /// device afterwards.
    ///
    /// # Errors
    /// None in practice.
    pub fn send(&mut self, order: Order) -> Result<(), Trouble> {
        self.control.write_word(HEADER, order.kind.number())?;
        self.control.write_word(HEADER + 4, 0_u32)?;
        self.control.write_word(HEADER + 8, order.sector)?;
        self.control.write_word(RESULT, NO_RESULT)?;

        let start = self.control.device().get();
        let mut number = 0;
        self.describe(&mut number, start + HEADER, HEADER_SIZE, NEXT)?;
        let direction = match order.kind {
            Kind::Read => DEVICE_WRITES,
            Kind::Write | Kind::Flush => 0,
        };
        let mut done = 0;
        while done < order.size {
            // No step reaches over the end of a piece, because both are powers of 2.
            let (piece, place) = self.piece(done.into()).ok_or(Trouble::Nonsense)?;
            let address = piece.device().get() + place;
            #[cfg(feature = "testing")]
            let address = match self.mischief {
                Some(Mischief::WrongAddress) => Mischief::ADDRESS,
                _ => address,
            };
            let size = order.step.min(order.size - done);
            self.describe(&mut number, address, size, direction | NEXT)?;
            done += size;
        }
        self.describe(&mut number, start + RESULT, 1, DEVICE_WRITES)?;

        // The request always starts with descriptor 0.
        let entry = u64::from(self.count % self.size);
        self.control.write_word(AVAILABLE + 4 + 2 * entry, 0_u16)?;
        self.count = self.count.wrapping_add(1);
        self.order = Some(order);
        // The device may look at everything above as soon as it sees the new number.
        self.control.keep_order();
        self.control.write_word(AVAILABLE + 2, self.count)?;
        self.control.keep_order();
        Ok(())
    }

    /// Writes the next descriptor.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if there are too many, which cannot happen.
    fn describe(
        &self,
        number: &mut u16,
        address: u64,
        size: u32,
        flags: u16,
    ) -> Result<(), Trouble> {
        if *number >= self.size {
            return Err(Trouble::Nonsense);
        }
        let place = DESCRIPTORS + DESCRIPTOR_SIZE * u64::from(*number);
        *number += 1;
        let next = if flags & NEXT == 0 { 0 } else { *number };
        self.control.write_word(place, address)?;
        self.control.write_word(place + 8, size)?;
        self.control.write_word(place + 12, flags)?;
        self.control.write_word(place + 14, next)?;
        Ok(())
    }

    /// Looks whether the device has finished the request.
    ///
    /// # Errors
    /// None in practice.
    pub fn look(&mut self) -> Result<Progress, Trouble> {
        let Some(order) = self.order else {
            return Ok(Progress::Nonsense);
        };
        let finished = self.control.read_word::<u16>(USED + 2)?;
        if finished == self.count.wrapping_sub(1) {
            return Ok(Progress::Working);
        }
        if finished != self.count {
            return Ok(Progress::Nonsense);
        }
        // What the device has written before that number is there now.
        self.control.keep_order();
        let entry = USED + 4 + 8 * u64::from(finished.wrapping_sub(1) % self.size);
        let first = self.control.read_word::<u32>(entry)?;
        let written = self.control.read_word::<u32>(entry + 4)?;
        let result = self.control.read_word::<u8>(RESULT)?;
        let expected = match order.kind {
            Kind::Read => order.size,
            Kind::Write | Kind::Flush => 0,
        };
        // The result is one byte more.
        if first != 0 || written > expected + 1 {
            return Ok(Progress::Nonsense);
        }
        self.order = None;
        Ok(match result {
            // The device may name fewer bytes than it has written. Then the others can be old.
            0 if written >= expected => Progress::Done,
            0..=2 => Progress::Failed,
            _ => Progress::Nonsense,
        })
    }

    /// Copies a block from the buffer of a client. `from` and `to` count blocks.
    ///
    /// # Errors
    /// None in practice.
    pub fn take_in(&self, buffer: &Mapping, from: u64, to: u64) -> Result<(), Trouble> {
        let mut block = [0; 4_096];
        buffer.read(from * BLOCK_SIZE, &mut block)?;
        let (piece, place) = self.piece(to * BLOCK_SIZE).ok_or(Trouble::Nonsense)?;
        piece.write(place, &block)?;
        Ok(())
    }

    /// Copies a block to the buffer of a client. `from` and `to` count blocks.
    ///
    /// # Errors
    /// None in practice.
    pub fn hand_out(&self, buffer: &Mapping, from: u64, to: u64) -> Result<(), Trouble> {
        let mut block = [0; 4_096];
        let (piece, place) = self.piece(from * BLOCK_SIZE).ok_or(Trouble::Nonsense)?;
        piece.read(place, &mut block)?;
        buffer.write(to * BLOCK_SIZE, &block)?;
        Ok(())
    }

    /// Returns the piece of memory with this byte of the blocks, and the place in it.
    fn piece(&self, place: u64) -> Option<(&DevicePages, u64)> {
        let index = usize::try_from(place / PIECE_SIZE).ok()?;
        Some((self.blocks.get(index)?, place % PIECE_SIZE))
    }
}
