//! Which addresses `mmap` uses.
//!
//! The layer chooses all addresses for `mmap` itself, because `PROT_NONE` keeps addresses without
//! memory, which the root program does not know. They lie in a part of their own, so the memory
//! of the layer is never in the way: the root program looks for that from the lowest address on.

use alloc::vec::Vec;

use protocol::memory::PAGE_SIZE;

/// Where the part for `mmap` begins: 16 TiB. No program is that large.
pub const START: u64 = 0x1000_0000_0000;

/// Where it ends: 64 TiB. The large stack lies far behind that.
pub const END: u64 = 0x4000_0000_0000;

/// What a program can do with a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Nothing: `PROT_NONE`. There is no memory.
    Kept,
    /// Reading.
    Read,
    /// Reading and writing.
    Write,
    /// Only reading was asked for, but the layer had to fill it, so writing is possible too.
    Filled,
    /// Reading and executing.
    Execute,
}

/// Some addresses in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// The first one.
    pub start: u64,
    /// The first one behind it.
    pub end: u64,
    /// What the program can do there.
    pub kind: Kind,
}

/// All ranges of `mmap`, in the order of their addresses. Two that touch each other and are of the
/// same kind are one.
#[derive(Clone, Debug, Default)]
pub struct Ranges {
    /// The ranges.
    ranges: Vec<Range>,
}

/// Rounds a size up to whole Pages. `None` if it is 0 or too large.
#[must_use]
pub fn whole_pages(size: u64) -> Option<u64> {
    let size = size.checked_next_multiple_of(PAGE_SIZE)?;
    (size != 0 && size <= END - START).then_some(size)
}

impl Ranges {
    /// Has none.
    #[must_use]
    pub const fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    /// Returns the lowest place where `size` bytes are free. `size` is a multiple of 4,096.
    #[must_use]
    pub fn find(&self, size: u64) -> Option<u64> {
        let mut start = START;
        for range in &self.ranges {
            if range.start.saturating_sub(start) >= size {
                break;
            }
            start = range.end;
        }
        (END.saturating_sub(start) >= size).then_some(start)
    }

    /// Returns the parts of a range that have something, cut to its size.
    #[must_use]
    pub fn inside(&self, start: u64, end: u64) -> Vec<Range> {
        let cut = |range: &Range| Range {
            start: range.start.max(start),
            end: range.end.min(end),
            kind: range.kind,
        };
        let parts = self.ranges.iter().map(cut);
        parts.filter(|range| range.start < range.end).collect()
    }

    /// Forgets all that is in a range.
    pub fn remove(&mut self, start: u64, end: u64) {
        let old = core::mem::take(&mut self.ranges);
        for range in old {
            let before = Range {
                end: range.end.min(start),
                ..range
            };
            let after = Range {
                start: range.start.max(end),
                ..range
            };
            for part in [before, after] {
                if part.start < part.end {
                    self.ranges.push(part);
                }
            }
        }
    }

    /// Notes a range, in place of what was there.
    pub fn set(&mut self, new: Range) {
        self.remove(new.start, new.end);
        let place = self.ranges.partition_point(|range| range.start < new.start);
        self.ranges.insert(place, new);
        self.ranges.dedup_by(|next, last| {
            let is_one = last.end == next.start && last.kind == next.kind;
            if is_one {
                last.end = next.end;
            }
            is_one
        });
    }

    /// Returns whether all of a range has something.
    #[must_use]
    pub fn is_full(&self, start: u64, end: u64) -> bool {
        let sizes = self.inside(start, end).into_iter();
        let used: u64 = sizes
            .map(|range| range.end.saturating_sub(range.start))
            .sum();
        used == end.saturating_sub(start)
    }
}
