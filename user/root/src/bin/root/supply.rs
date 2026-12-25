//! The RAM at the start, before it is cut into chunks.

use abi::{BootInfo, SlotName, object};
use root::frames::Run;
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
    /// How many bytes of each Untyped are used.
    used: [u64; BootInfo::MAX_UNTYPED],
}

impl Supply {
    /// Starts with everything that the kernel has given.
    pub fn new(info: &BootInfo) -> Self {
        Self {
            untypeds: u32::try_from(info.untyped_count).unwrap_or(0),
            next: 0,
            used: [0; BootInfo::MAX_UNTYPED],
        }
    }

    /// Returns the slots of all Untypeds, largest first.
    fn untypeds(&self) -> impl Iterator<Item = SlotName> + use<> {
        let first = BootInfo::FIRST_UNTYPED;
        (first..first.saturating_add(self.untypeds)).map(SlotName::own)
    }

    /// Makes `count` objects from the first Untyped with enough room.
    pub fn make(&mut self, kind: u64, size: u64, count: u64, target: SlotName) {
        let mut result = Err(abi::Error::NotEnoughRam);
        for (untyped, used) in self.untypeds().zip(&mut self.used) {
            result = kernel::retype(untyped, kind, size, count, target);
            if result != Err(abi::Error::NotEnoughRam) {
                let bytes = bytes_of(kind, size);
                let start = used.next_multiple_of(bytes);
                *used = start.saturating_add(bytes.saturating_mul(count));
                break;
            }
        }
        assert_eq!(result, Ok(()), "cannot make {count} objects of kind {kind}");
    }

    /// Makes a CapTable with room for so many capabilities.
    pub fn make_table(&mut self, count: usize, target: SlotName) {
        self.make(object::CAP_TABLE, table_size(count), 1, target);
    }

    /// Makes `count` Replies.
    pub fn make_replies(&mut self, count: usize) {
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
    /// are, and writes into `runs` where they lie. It has an entry for each Untyped.
    pub fn cut<'r>(self, info: &BootInfo, most: usize, runs: &'r mut [Run]) -> (usize, &'r [Run]) {
        let most = u32::try_from(most).unwrap_or(u32::MAX);
        let mut next: u32 = 0;
        let mut entries = runs.iter_mut();
        for ((untyped, used), block) in self.untypeds().zip(self.used).zip(&info.untyped) {
            let first = next;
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
            if next == first {
                continue;
            }
            let start = used.next_multiple_of(1 << CHUNK_SIZE);
            let size = u64::from(next.saturating_sub(first)) << CHUNK_SIZE;
            // If there could be more chunks, these reach up to the end. So this checks that
            // `used` is right.
            let end = start.saturating_add(size);
            assert!(
                next == most || end == 1 << block.size,
                "lost count of the RAM"
            );
            if let Some(run) = entries.next() {
                *run = Run {
                    first: Chunk(first),
                    address: block.start.saturating_add(start),
                };
            }
        }
        let unused = entries.len();
        let used = runs.len().saturating_sub(unused);
        let count = usize::try_from(next).unwrap_or(0);
        (count, runs.get(..used).unwrap_or(&[]))
    }
}

/// Returns how many bytes an object needs, as `docs/spec/objects.md` says. It starts at a
/// multiple of that.
fn bytes_of(kind: u64, size: u64) -> u64 {
    match kind {
        object::ENDPOINT | object::NOTIFICATION => 64,
        object::REPLY => 64,
        object::PAGE => 1 << PAGE_SIZE,
        object::PAGE_TABLE | object::ADDRESS_SPACE => 2 << PAGE_SIZE,
        _ => 1 << size,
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
