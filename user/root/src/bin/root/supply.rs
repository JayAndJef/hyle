//! The RAM at the start, before it is cut into chunks.

use abi::{BootInfo, SlotName, object};
use root::machine::Chunk;
use runtime::kernel;

use root::slots;

/// The size of a chunk, as a power of two.
const CHUNK_SIZE: u64 = 14;
/// The size of a Page, as a power of two.
const PAGE_SIZE: u64 = 12;
/// The most objects that one `retype` makes.
const MOST: u64 = 256;

/// The Untypeds from the kernel, and the table for the Pages of the notes.
pub struct Supply {
    /// How many Untypeds there are.
    untypeds: u32,
    /// The first slot of [`slots::NOTES`] that is not used yet, counted from 0.
    next: u32,
}

impl Supply {
    /// Starts with everything that the kernel has given.
    pub fn new(info: &BootInfo) -> Self {
        Self {
            untypeds: u32::try_from(info.untyped_count).unwrap_or(0),
            next: 0,
        }
    }

    /// Returns the slots of all Untypeds, largest first.
    fn untypeds(&self) -> impl Iterator<Item = SlotName> + use<> {
        let first = BootInfo::FIRST_UNTYPED;
        (first..first.saturating_add(self.untypeds)).map(SlotName::own)
    }

    /// Makes `count` objects from the first Untyped with enough room.
    pub fn make(&self, kind: u64, size: u64, count: u64, target: SlotName) {
        let mut result = Err(abi::Error::NotEnoughRam);
        for untyped in self.untypeds() {
            result = kernel::retype(untyped, kind, size, count, target);
            if result != Err(abi::Error::NotEnoughRam) {
                break;
            }
        }
        assert_eq!(result, Ok(()), "cannot make {count} objects of kind {kind}");
    }

    /// Makes a CapTable with room for so many capabilities.
    pub fn make_table(&self, count: usize, target: SlotName) {
        self.make(object::CAP_TABLE, table_size(count), 1, target);
    }

    /// Makes `count` Replies.
    pub fn make_replies(&self, count: usize) {
        for index in 0..count {
            self.make(object::REPLY, 0, 1, slots::reply(index));
        }
    }

    /// Makes a Page or a PageTable for the notes, in a new slot.
    pub fn make_new(&mut self, kind: u64) -> SlotName {
        let slot = slots::in_table(slots::NOTES, self.next);
        self.next = self.next.saturating_add(1);
        self.make(kind, 0, 1, slot);
        slot
    }

    /// Cuts all RAM that is left into chunks, but into at most so many. Returns how many there
    /// are.
    pub fn cut(self, most: usize) -> usize {
        let most = u32::try_from(most).unwrap_or(u32::MAX);
        let mut next = 0;
        for untyped in self.untypeds() {
            let mut count = MOST;
            loop {
                count = count.min(u64::from(most.saturating_sub(next)));
                // It stops when not even one more fits.
                if count == 0 {
                    break;
                }
                let target = slots::chunk(Chunk(next));
                match kernel::retype(untyped, object::UNTYPED, CHUNK_SIZE, count, target) {
                    Ok(()) => next = next.saturating_add(u32::try_from(count).unwrap_or(0)),
                    Err(abi::Error::NotEnoughRam) => count /= 2,
                    Err(error) => {
                        assert_eq!(Err(error), Ok::<(), _>(()), "cannot cut the RAM");
                        break;
                    }
                }
            }
        }
        usize::try_from(next).unwrap_or(0)
    }
}

/// Returns how many pieces of this size the RAM has at most.
fn count(info: &BootInfo, size: u64) -> u64 {
    let sizes = info.untyped.iter();
    let sizes = sizes.filter_map(|block| block.size.checked_sub(size));
    sizes.fold(0, |sum, size| {
        let count = u32::try_from(size).ok();
        let count = count.and_then(|size| 1_u64.checked_shl(size));
        sum.saturating_add(count.unwrap_or(0))
    })
}

/// Returns how many chunks the RAM has at most.
pub fn most_chunks(info: &BootInfo) -> usize {
    usize::try_from(count(info, CHUNK_SIZE)).unwrap_or(usize::MAX)
}

/// Returns how many Pages of RAM the kernel has given.
pub fn all_pages(info: &BootInfo) -> u64 {
    count(info, PAGE_SIZE)
}

/// Returns the size of a CapTable with at least so many slots, as a power of two.
fn table_size(slots: usize) -> u64 {
    // A table with 2^n places of 64 bytes has one slot less.
    let places = slots.saturating_add(1).next_power_of_two();
    u64::from(places.trailing_zeros()).saturating_add(6)
}
