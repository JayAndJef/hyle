//! The ranges of one program.

use protocol::memory::{
    Access, CHOICE_START, DeviceAccess, DeviceRange, MAP_END, MAX_RANGES, PAGE_SIZE, Range,
};

use super::list::List;
use crate::machine::{DevicePage, Frame};

/// Pages in a row, by their numbers: the address divided by 4,096.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    /// The first Page.
    pub(crate) first: u64,
    /// How many there are.
    pub(crate) count: u64,
}

impl Span {
    /// Returns the Pages from one address up to another. Both are multiples of 4,096.
    pub(crate) const fn between(start: u64, end: u64) -> Self {
        Self {
            first: start / PAGE_SIZE,
            count: (end / PAGE_SIZE).saturating_sub(start / PAGE_SIZE),
        }
    }

    /// Returns the Pages of a range in a request.
    pub(crate) fn of(range: Range) -> Self {
        Self::between(range.address().get(), range.end())
    }

    /// Returns the Pages of device memory, by their physical addresses.
    pub(crate) fn of_device(range: DeviceRange) -> Self {
        Self::between(range.address().get(), range.end())
    }

    /// Returns all Pages from the one with this number on.
    pub(crate) const fn from_page(first: u64) -> Self {
        Self {
            first,
            count: u64::MAX.saturating_sub(first),
        }
    }

    /// Returns the number after the last Page.
    pub(crate) const fn end(self) -> u64 {
        self.first.saturating_add(self.count)
    }

    /// Returns whether this Page is one of them.
    pub(crate) const fn contains(self, page: u64) -> bool {
        self.first <= page && page < self.end()
    }

    /// Returns the Pages that are in both, or `None` if there are none.
    pub(crate) fn common(self, other: Self) -> Option<Self> {
        let first = self.first.max(other.first);
        let count = self.end().min(other.end()).checked_sub(first)?;
        (count > 0).then_some(Self { first, count })
    }
}

/// Returns whether a range with `access` can be used in the way that `wanted` says.
pub(crate) const fn allows(access: Access, wanted: Access) -> bool {
    wanted.bits() & !access.bits() == 0
}

/// The number of a frame, as bytes. A number would have to start at a multiple of 4, which would
/// make each range 8 bytes larger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PackedFrame([u8; 4]);

impl PackedFrame {
    /// Stores the number of a frame.
    pub(crate) const fn new(frame: Frame) -> Self {
        Self(frame.0.to_ne_bytes())
    }

    /// Returns the frame.
    pub(crate) const fn get(self) -> Frame {
        Frame(u32::from_ne_bytes(self.0))
    }
}

/// Whose Pages the ones of a range are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// They belong to the program itself.
    Own,
    /// Another program shares them. This is the number of the range among those that are
    /// borrowed, from 0 to 31.
    Borrowed(u8),
    /// They belong to a device.
    Device {
        /// The first one. The others follow it, also in the next piece.
        first: DevicePage,
        /// How they are mapped.
        access: DeviceAccess,
    },
    /// They are RAM that a device can use too.
    Lent {
        /// The first one. The others follow it.
        first: PackedFrame,
    },
}

/// One range of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProgramRange {
    /// Its Pages.
    pub(crate) span: Span,
    /// What the program may do with them.
    pub(crate) access: Access,
    /// Where the Pages come from.
    pub(crate) source: Source,
}

// The page about the design counts on this.
const _: () = assert!(size_of::<ProgramRange>() == 24);

impl ProgramRange {
    /// Returns whether its Pages belong to the program itself.
    pub(crate) fn is_own(&self) -> bool {
        self.source == Source::Own
    }

    /// If another program shares it, returns its number among those that are borrowed.
    pub(crate) const fn borrowed(&self) -> Option<u8> {
        match self.source {
            Source::Borrowed(number) => Some(number),
            Source::Own | Source::Device { .. } | Source::Lent { .. } => None,
        }
    }

    /// Returns whether its Pages belong to a device.
    pub(crate) const fn is_device(&self) -> bool {
        matches!(self.source, Source::Device { .. })
    }

    /// Returns whether its Pages are RAM that a device can use too.
    pub(crate) const fn is_lent(&self) -> bool {
        matches!(self.source, Source::Lent { .. })
    }

    /// Returns whether both are one range, because `next` starts where this one ends.
    fn joins(&self, next: &Self) -> bool {
        self.is_own()
            && next.is_own()
            && self.access == next.access
            && self.span.end() == next.span.first
    }
}

/// How many ranges a program can have.
const CAPACITY: usize = MAX_RANGES as usize;

/// The ranges of one program, in the order of their addresses. No two have a Page in
/// common. Every operation looks at each range at most twice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ranges(List<ProgramRange, CAPACITY>);

impl Ranges {
    /// No range.
    pub(crate) const EMPTY: Self = Self(List::new(ProgramRange {
        span: Span { first: 0, count: 0 },
        access: Access::Read,
        source: Source::Own,
    }));

    /// Returns all of them.
    pub(crate) fn as_slice(&self) -> &[ProgramRange] {
        self.0.as_slice()
    }

    /// Removes all of them.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Returns the first range that has a Page in common with `span`.
    pub(crate) fn first_in(&self, span: Span) -> Option<ProgramRange> {
        let mut ranges = self.as_slice().iter();
        ranges
            .find(|range| range.span.common(span).is_some())
            .copied()
    }

    /// Returns the range with this Page.
    pub(crate) fn find(&self, page: u64) -> Option<ProgramRange> {
        let mut ranges = self.as_slice().iter();
        ranges.find(|range| range.span.contains(page)).copied()
    }

    /// Returns the lowest Pages from [`CHOICE_START`] on where `count` in a row are free.
    pub(crate) fn choose(&self, count: u64) -> Option<Span> {
        let mut place = Span {
            first: CHOICE_START / PAGE_SIZE,
            count,
        };
        for range in self.as_slice() {
            if range.span.common(place).is_some() {
                place.first = range.span.end();
            }
        }
        (place.end() <= MAP_END / PAGE_SIZE).then_some(place)
    }

    /// Returns the index that a new range gets, and whether it is one with the range before
    /// it and with the one after it.
    fn position(&self, new: &ProgramRange) -> (usize, bool, bool) {
        let ranges = self.as_slice();
        let index = ranges.partition_point(|range| range.span.first < new.span.first);
        let before = index.checked_sub(1).and_then(|before| ranges.get(before));
        let joins_before = before.is_some_and(|before| before.joins(new));
        let joins_after = ranges.get(index).is_some_and(|after| new.joins(after));
        (index, joins_before, joins_after)
    }

    /// Returns whether there is no room for another range that is joined with none.
    pub(crate) fn is_full(&self) -> bool {
        self.0.is_full()
    }

    /// Returns whether there is room for a new range. One that is joined with a neighbour
    /// needs none.
    pub(crate) fn has_room(&self, new: &ProgramRange) -> bool {
        let (_, joins_before, joins_after) = self.position(new);
        joins_before || joins_after || !self.0.is_full()
    }

    /// Adds a range that has no Page in common with the others. Returns `None` without doing
    /// anything if there is no [room](Self::has_room).
    pub(crate) fn insert(&mut self, new: ProgramRange) -> Option<()> {
        if !self.has_room(&new) {
            return None;
        }
        let (mut index, joins_before, joins_after) = self.position(&new);
        let mut joined = new;
        if joins_after {
            let after = self.0.remove(index)?;
            joined.span.count = joined.span.count.saturating_add(after.span.count);
        }
        if joins_before {
            index = index.checked_sub(1)?;
            let before = self.0.remove(index)?;
            joined.span.first = before.span.first;
            joined.span.count = joined.span.count.saturating_add(before.span.count);
        }
        self.0.insert(index, joined)
    }

    /// Returns whether taking these Pages out would need one more range than there can be,
    /// because they lie in the middle of one.
    pub(crate) fn cannot_split(&self, span: Span) -> bool {
        let splits = self.find(span.first).is_some_and(|range| {
            let is_inside = range.span.first < span.first && span.end() < range.span.end();
            range.is_own() && is_inside
        });
        splits && self.0.is_full()
    }

    /// Takes Pages out of the range that has all of them. What is left of it stays.
    pub(crate) fn remove(&mut self, span: Span) -> Option<()> {
        let mut ranges = self.as_slice().iter();
        let index = ranges.position(|range| range.span.contains(span.first))?;
        let old = self.0.remove(index)?;
        let after = Span {
            first: span.end(),
            count: old.span.end().saturating_sub(span.end()),
        };
        let before = Span {
            first: old.span.first,
            count: span.first.saturating_sub(old.span.first),
        };
        for rest in [after, before] {
            if rest.count > 0 {
                self.0.insert(index, ProgramRange { span: rest, ..old })?;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a range of the program's own.
    fn own(first: u64, count: u64) -> ProgramRange {
        ProgramRange {
            span: Span { first, count },
            access: Access::Read,
            source: Source::Own,
        }
    }

    /// No program can have enough memory for this, so no request can show it.
    #[test]
    fn there_is_no_choice_without_a_gap() {
        let (start, end) = (CHOICE_START / PAGE_SIZE, MAP_END / PAGE_SIZE);
        let mut ranges = Ranges::EMPTY;
        ranges.insert(own(start, 5)).unwrap();
        ranges.insert(own(start + 7, end - start - 10)).unwrap();
        // Two Pages are free after the first range, and three at the end.
        assert_eq!(ranges.choose(2).map(|span| span.first), Some(start + 5));
        assert_eq!(ranges.choose(3).map(|span| span.first), Some(end - 3));
        assert_eq!(ranges.choose(4), None);
    }
}
