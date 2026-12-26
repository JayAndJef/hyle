//! The queue: the RAM through which the driver and the device talk about requests. The blocks lie
//! elsewhere, in the [`Memory`] of each request.
//!
//! The specification describes the queue in section 2.7 ("Split Virtqueues"), and the request of
//! a disk in section 5.2.6.
//!
//! **The device can write anything here, at any time.** So the driver never uses a number from
//! this RAM as a place or a length. It reads four of them for each request, compares each with
//! what it remembers itself, and refuses everything else.
//!
//! One Page holds everything:
//!
//! | From | Holds | Written by |
//! |---|---|---|
//! | 0 | The descriptors: up to 64 pieces of RAM, each with address, size and direction | Driver |
//! | 1,024 | The available ring: which requests there are | Driver |
//! | 2,048 | The used ring: which of them are finished | Device |
//! | 3,072 | A header for each tag, with 16 bytes: read or write, and from where | Driver |
//! | 3,584 | A result for each tag, 1 byte | Device |

use block_server::{Memory, PIECE_BLOCKS, TAGS, Tag};
use protocol::Failure;
use protocol::disk::BLOCK_SIZE;
use protocol::memory::Pages;
use runtime::buffer::OutsideBuffer;
use runtime::root::{DevicePages, Root, RootCalls};

use crate::trouble::Trouble;

/// The most descriptors that the driver uses, a power of 2. Eight reads of 16 blocks and a flush
/// need 50, if one descriptor can name 16 KiB.
pub const MOST_DESCRIPTORS: u16 = 64;

/// How many descriptors a request has besides those for blocks: for the header and the result.
pub const OTHER_DESCRIPTORS: u16 = 2;

/// How many bytes of blocks lie next to each other for the device.
pub const PIECE_SIZE: u64 = PIECE_BLOCKS * BLOCK_SIZE;

/// Where the descriptors start.
const DESCRIPTORS: u64 = 0;
/// Where the available ring starts.
const AVAILABLE: u64 = 1_024;
/// Where the used ring starts.
const USED: u64 = 2_048;
/// Where the headers start.
const HEADERS: u64 = 3_072;
/// Where the results start.
const RESULTS: u64 = 3_584;

/// How many bytes a descriptor has.
const DESCRIPTOR_SIZE: u64 = 16;
/// How many bytes a header has.
const HEADER_SIZE: u32 = 16;

/// In a descriptor: another one follows.
const NEXT: u16 = 1 << 0;
/// In a descriptor: the device writes there.
const DEVICE_WRITES: u16 = 1 << 1;

/// What a result holds until the device has written it. It is no result.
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

/// A request to the device.
#[derive(Clone, Copy, Debug)]
pub struct Request {
    /// What to do.
    pub kind: Kind,
    /// The first sector. A sector has 512 bytes. 0 for a flush.
    pub sector: u64,
    /// The RAM for the blocks, and which of its bytes is the first. `None` for a flush.
    pub memory: Option<(Memory, u64)>,
    /// How many bytes of blocks there are. 0 for a flush.
    pub size: u32,
    /// How many bytes one descriptor may name, a power of 2 from 512 to [`PIECE_SIZE`]. The first
    /// byte is a multiple of it, or of a block. `size` is so small that there are enough
    /// descriptors in an empty queue.
    pub step: u32,
}

/// What the driver remembers of a request on which the device works.
#[derive(Clone, Copy, Debug)]
struct Sent {
    /// Its first descriptor.
    head: u16,
    /// All its descriptors, with one bit for each.
    descriptors: u64,
    /// How many bytes the device should write, apart from the result.
    expected: u32,
}

/// The queue.
#[derive(Debug)]
pub struct Queue {
    /// The Page with everything.
    page: DevicePages,
    /// How many descriptors there are, a power of 2 up to [`MOST_DESCRIPTORS`].
    size: u16,
    /// How many requests the driver has sent since the last [`Queue::clear`]. It begins again at
    /// 0 after 65,535, and so does the next one.
    sent: u16,
    /// How many of them have been finished.
    finished: u16,
    /// The descriptors in use, with one bit for each.
    used: u64,
    /// The requests in progress, by their tags.
    requests: [Option<Sent>; TAGS],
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

/// The driver itself has computed a wrong place, which cannot happen. The request fails then.
impl From<OutsideBuffer> for Trouble {
    fn from(OutsideBuffer: OutsideBuffer) -> Self {
        Self::Nonsense
    }
}

/// Returns the place of a tag in a list whose entries have `size` bytes.
fn place(list: u64, tag: Tag, size: u32) -> Result<u64, Trouble> {
    let tag = u64::try_from(tag).map_err(|_| Trouble::Nonsense)?;
    Ok(list + tag * u64::from(size))
}

impl Queue {
    /// Gets the RAM for a queue, which is empty.
    ///
    /// # Errors
    /// [`Trouble::NoMemory`].
    pub fn new(root: &Root<impl RootCalls>) -> Result<Self, Trouble> {
        let page = Pages::new(1).ok_or(Trouble::NoMemory(Failure::Malformed))?;
        Ok(Self {
            page: root.device_pages(page).map_err(Trouble::NoMemory)?,
            size: MOST_DESCRIPTORS,
            sent: 0,
            finished: 0,
            used: 0,
            requests: [None; TAGS],
        })
    }

    /// Forgets everything, and starts with so many descriptors, a power of 2 up to
    /// [`MOST_DESCRIPTORS`]. **Only after the device has finished its reset.** Before that, it
    /// can still write here.
    ///
    /// # Errors
    /// None in practice.
    pub fn clear(&mut self, size: u16) -> Result<(), Trouble> {
        self.page.write(0, &[0; 4_096])?;
        self.size = size;
        self.sent = 0;
        self.finished = 0;
        self.used = 0;
        self.requests = [None; TAGS];
        Ok(())
    }

    /// Returns where the device finds the parts of the queue.
    pub const fn addresses(&self) -> Addresses {
        let start = self.page.device().get();
        // All lie in this Page.
        Addresses {
            descriptors: start + DESCRIPTORS,
            available: start + AVAILABLE,
            used: start + USED,
        }
    }

    /// Puts a request into the queue. No request with this tag is in progress. Returns `false` if
    /// there are not enough descriptors now. Otherwise, the caller must notify the device.
    ///
    /// # Errors
    /// None in practice.
    pub fn send(&mut self, tag: Tag, request: Request) -> Result<bool, Trouble> {
        let count = request.size.div_ceil(request.step);
        let free = u32::from(self.size).saturating_sub(self.used.count_ones());
        if count + u32::from(OTHER_DESCRIPTORS) > free {
            return Ok(false);
        }
        let header = place(HEADERS, tag, HEADER_SIZE)?;
        let result = place(RESULTS, tag, 1)?;
        self.page.write_word(header, request.kind.number())?;
        self.page.write_word(header + 4, 0_u32)?;
        self.page.write_word(header + 8, request.sector)?;
        self.page.write_word(result, NO_RESULT)?;

        // From the last to the first, because each one names the next.
        let start = self.page.device().get();
        let before = self.used;
        let mut next = self.describe(start + result, 1, DEVICE_WRITES, None)?;
        let direction = match request.kind {
            Kind::Read => DEVICE_WRITES,
            Kind::Write | Kind::Flush => 0,
        };
        for number in (0..count).rev() {
            let done = number * request.step;
            let size = request.step.min(request.size - done);
            let (memory, first) = request.memory.ok_or(Trouble::Nonsense)?;
            let byte = first + u64::from(done);
            // No step reaches over the end of a piece, because both are powers of 2.
            let block = memory.block(byte / BLOCK_SIZE).ok_or(Trouble::Nonsense)?;
            next = self.describe(block + byte % BLOCK_SIZE, size, direction, Some(next))?;
        }
        let head = self.describe(start + header, HEADER_SIZE, 0, Some(next))?;

        let sent = self.requests.get_mut(tag).ok_or(Trouble::Nonsense)?;
        *sent = Some(Sent {
            head,
            descriptors: self.used & !before,
            expected: match request.kind {
                Kind::Read => request.size,
                Kind::Write | Kind::Flush => 0,
            },
        });
        let entry = u64::from(self.sent % self.size);
        self.page.write_word(AVAILABLE + 4 + 2 * entry, head)?;
        self.sent = self.sent.wrapping_add(1);
        // The device may look at everything above as soon as it sees the new number.
        self.page.keep_order();
        self.page.write_word(AVAILABLE + 2, self.sent)?;
        self.page.keep_order();
        Ok(true)
    }

    /// Writes a descriptor that is free, and returns its number.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if there is none, which cannot happen.
    fn describe(
        &mut self,
        address: u64,
        size: u32,
        flags: u16,
        next: Option<u16>,
    ) -> Result<u16, Trouble> {
        let number = u16::try_from(self.used.trailing_ones()).map_err(|_| Trouble::Nonsense)?;
        if number >= self.size {
            return Err(Trouble::Nonsense);
        }
        self.used |= 1 << number;
        let place = DESCRIPTORS + DESCRIPTOR_SIZE * u64::from(number);
        let flags = if next.is_some() { flags | NEXT } else { flags };
        self.page.write_word(place, address)?;
        self.page.write_word(place + 8, size)?;
        self.page.write_word(place + 12, flags)?;
        self.page.write_word(place + 14, next.unwrap_or(0))?;
        Ok(number)
    }

    /// Returns a request that the device has finished since the last call, and whether it has
    /// worked. `None` if there is no other.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if the device has written something that no working device writes.
    /// Which requests it has finished is not certain then.
    pub fn next_finished(&mut self) -> Result<Option<(Tag, bool)>, Trouble> {
        let new = self.page.read_word::<u16>(USED + 2)?;
        let new = usize::from(new.wrapping_sub(self.finished));
        if new == 0 {
            return Ok(None);
        }
        if new > self.requests.iter().flatten().count() {
            return Err(Trouble::Nonsense);
        }
        // What the device has written before that number is there now.
        self.page.keep_order();
        let entry = USED + 4 + 8 * u64::from(self.finished % self.size);
        let head = self.page.read_word::<u32>(entry)?;
        let written = self.page.read_word::<u32>(entry + 4)?;
        let mut requests = self.requests.iter_mut().enumerate();
        let (tag, request) = requests
            .find(|(_, sent)| sent.is_some_and(|sent| u32::from(sent.head) == head))
            .ok_or(Trouble::Nonsense)?;
        let sent = request.take().ok_or(Trouble::Nonsense)?;
        let result = self.page.read_word::<u8>(place(RESULTS, tag, 1)?)?;
        self.finished = self.finished.wrapping_add(1);
        self.used &= !sent.descriptors;
        // The result is one byte more.
        if written > sent.expected + 1 || result > 2 {
            return Err(Trouble::Nonsense);
        }
        // The device may name fewer bytes than it has written. Then the others can be old.
        Ok(Some((tag, result == 0 && written >= sent.expected)))
    }
}
