//! The RAM at the start, before it is cut into chunks.

use abi::{BootInfo, SlotName, object};
use root::machine::Chunk;
use runtime::kernel;

use crate::slots;

/// The size of a chunk, as a power of two.
const CHUNK_SIZE: u64 = 14;
/// The size of a Page, as a power of two.
const PAGE_SIZE: u64 = 12;
/// The most objects that one `retype` makes.
const MOST: u64 = 256;

/// The Untypeds from the kernel, and the slots after those with a fixed meaning.
pub struct Supply {
    /// How many Untypeds there are.
    untypeds: u32,
    /// The first slot that is not used yet.
    next: u32,
}

impl Supply {
    /// Starts with everything that the kernel has given.
    pub fn new(info: &BootInfo) -> Self {
        Self {
            untypeds: u32::try_from(info.untyped_count).unwrap_or(0),
            next: slots::FIRST_FREE,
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

    /// Makes one object of a fixed size in a new slot.
    pub fn make_new(&mut self, kind: u64) -> SlotName {
        let slot = SlotName::own(self.next);
        self.next = self.next.saturating_add(1);
        self.make(kind, 0, 1, slot);
        slot
    }

    /// Cuts all RAM that is left into chunks, and returns how many there are.
    pub fn cut(self) -> usize {
        let mut next = 0;
        for untyped in self.untypeds() {
            let mut count = MOST;
            // It stops when not even one more fits.
            while count > 0 {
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
pub fn table_size(slots: usize) -> u64 {
    // A table with 2^n places of 64 bytes has one slot less.
    let places = slots.saturating_add(1).next_power_of_two();
    u64::from(places.trailing_zeros()).saturating_add(6)
}
