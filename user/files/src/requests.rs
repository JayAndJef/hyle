//! The requests to the disk that are in progress, and where each one is.

use alloc::vec;
use alloc::vec::Vec;

use crate::blocks::{BLOCK, Blocks, Broken, DiskSize, MOST, PLACES};

/// Why a request was begun.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Somebody waits for these blocks.
    Read,
    /// Somebody will probably ask for these blocks soon.
    Ahead,
    /// These blocks are written.
    Write,
}

/// A request in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Begun {
    /// Its first block.
    pub(crate) first: u64,
    /// How many blocks it has.
    pub(crate) count: usize,
    /// Why it was begun.
    pub(crate) kind: Kind,
    /// Its number. Later ones have higher numbers.
    number: u64,
}

impl Begun {
    /// Returns whether one of these blocks belongs to it.
    pub(crate) fn touches(&self, first: u64, count: usize) -> bool {
        let is_before = |first: u64, count: usize, other: u64| {
            let end = u64::try_from(count).map_or(u64::MAX, |count| first.saturating_add(count));
            end <= other
        };
        !is_before(self.first, self.count, first) && !is_before(first, count, self.first)
    }
}

/// A disk, with what is in progress there. This only keeps the list. [`CachedDisk`] decides what
/// is begun and when it is finished.
///
/// [`CachedDisk`]: crate::CachedDisk
#[derive(Debug)]
pub(crate) struct Requests<B> {
    /// The disk itself.
    blocks: B,
    /// What is at each place.
    places: [Option<Begun>; PLACES],
    /// The number of the next request.
    next: u64,
    /// The blocks of the read that was finished last.
    bytes: Vec<u8>,
}

impl<B: Blocks> Requests<B> {
    /// Begins with all places free.
    pub(crate) fn new(blocks: B) -> Self {
        Self {
            blocks,
            places: [None; PLACES],
            next: 0,
            bytes: vec![0; MOST.saturating_mul(BLOCK)],
        }
    }

    /// Asks how large the disk is.
    pub(crate) fn size(&mut self) -> Result<DiskSize, Broken> {
        self.blocks.size()
    }

    /// Returns the places where something is in progress, with the oldest request first.
    pub(crate) fn all(&self) -> impl Iterator<Item = (usize, Begun)> + use<B> {
        let mut places = self.places;
        core::iter::from_fn(move || {
            let taken = places.iter().enumerate();
            let taken = taken.filter_map(|(place, begun)| Some((place, (*begun)?)));
            let (place, begun) = taken.min_by_key(|(_, begun)| begun.number)?;
            *places.get_mut(place)? = None;
            Some((place, begun))
        })
    }

    /// Returns a free place.
    pub(crate) fn free(&self) -> Option<usize> {
        self.places.iter().position(Option::is_none)
    }

    /// Returns the oldest request that has one of these blocks.
    pub(crate) fn at(&self, first: u64, count: usize) -> Option<(usize, Begun)> {
        self.all().find(|(_, begun)| begun.touches(first, count))
    }

    /// Notes that a request has begun.
    fn note(&mut self, place: usize, first: u64, count: usize, kind: Kind) {
        if let Some(entry) = self.places.get_mut(place) {
            *entry = Some(Begun {
                first,
                count,
                kind,
                number: self.next,
            });
            self.next = self.next.saturating_add(1);
        }
    }

    /// Begins to read at a free place.
    pub(crate) fn begin_read(
        &mut self,
        place: usize,
        first: u64,
        count: usize,
        kind: Kind,
    ) -> Result<(), Broken> {
        self.blocks.begin_read(place, first, count)?;
        self.note(place, first, count, kind);
        Ok(())
    }

    /// Begins to write at a free place.
    pub(crate) fn begin_write(
        &mut self,
        place: usize,
        first: u64,
        bytes: &[u8],
    ) -> Result<(), Broken> {
        self.blocks.begin_write(place, first, bytes)?;
        let count = bytes.len() / BLOCK;
        self.note(place, first, count, Kind::Write);
        Ok(())
    }

    /// Waits for the request at a place that is taken, and returns the blocks that it has read.
    pub(crate) fn finish(&mut self, place: usize) -> Result<&[u8], Broken> {
        let begun = self.places.get_mut(place).and_then(Option::take);
        let begun = begun.ok_or(Broken)?;
        let count = if begun.kind == Kind::Write {
            0
        } else {
            begun.count
        };
        let bytes = self.bytes.get_mut(..count.saturating_mul(BLOCK));
        let bytes = bytes.ok_or(Broken)?;
        self.blocks.finish(place, bytes)?;
        Ok(bytes)
    }

    /// Returns whether a failure has taken the writes since the last flush with it.
    pub(crate) fn has_lost(&mut self) -> bool {
        self.blocks.has_lost()
    }

    /// Stores everything that was written.
    pub(crate) fn flush(&mut self) -> Result<(), Broken> {
        self.blocks.flush()
    }
}
