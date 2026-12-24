//! Finds the frame for a Page or a PageTable of a program.
//!
//! It is a hash table. Each **bucket** leads to a chain of frames, and the note of each
//! frame leads to the next one. There are as many buckets as frames.
//!
//! **How long a chain can be.** Pages in a row are in buckets in a row. There are at least
//! as many buckets as Pages with a frame, so one range has at most one Page in each bucket.
//! The same goes for its PageTables of each level. So a chain has at most 4 frames for each
//! range, stack or archive: 520 for a program that chooses its addresses on purpose to
//! reach that. It does not depend on how much memory the programs have.

use crate::frames::Link;
use crate::machine::{Frame, PLACES, Place};

/// How many bits of an address each level of PageTables uses.
const LEVEL_BITS: u32 = 9;

/// How many kinds of keys each program has: Pages, and PageTables of three levels.
const LEVELS: u64 = 4;

/// Where the level starts in a [`Key`]. The number of a Page has 35 bits.
const LEVEL_SHIFT: u32 = 48;

/// Where the place starts in a [`Key`].
const PLACE_SHIFT: u32 = 56;

/// What a frame is for: a Page or PageTable of one program, at one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key(u64);

impl Key {
    /// Names the PageTable of this level, from 1 to 3, that leads to a Page. Level 0 is the
    /// Page itself. The Page lies in memory that a program can have, so its number has at
    /// most 35 bits.
    pub(crate) fn new(place: Place, level: u32, page: u64) -> Self {
        let place = u64::try_from(place.index()).unwrap_or(u64::MAX);
        let number = table_number(level, page);
        Self((place << PLACE_SHIFT) | (u64::from(level) << LEVEL_SHIFT) | number)
    }

    /// Undoes [`Key::new`]: returns the place, the level, and the first Page.
    #[cfg(feature = "fake")]
    pub(crate) fn parts(self) -> (Option<Place>, u32, u64) {
        let place = usize::try_from(self.0 >> PLACE_SHIFT).ok();
        let level = u32::try_from((self.0 >> LEVEL_SHIFT) & (LEVELS - 1)).unwrap_or(0);
        let number = self.0 & ((1 << LEVEL_SHIFT) - 1);
        let page = number << (LEVEL_BITS * level);
        (place.and_then(Place::new), level, page)
    }

    /// Returns the number of the bucket out of `buckets`, or `None` if there are none.
    fn bucket(self, buckets: usize) -> Option<usize> {
        let buckets = u64::try_from(buckets).ok()?;
        let place = self.0 >> PLACE_SHIFT;
        let level = (self.0 >> LEVEL_SHIFT) & (LEVELS - 1);
        let number = self.0 & ((1 << LEVEL_SHIFT) - 1);
        // Most programs use the same addresses, so each one and each level starts somewhere
        // else. All numbers are far too small for an overflow.
        let programs = LEVELS.saturating_mul(PLACES as u64);
        let step = (buckets / programs).saturating_add(1);
        let start = (place * LEVELS + level).saturating_mul(step);
        let bucket = number.saturating_add(start).checked_rem(buckets)?;
        usize::try_from(bucket).ok()
    }
}

/// Returns which PageTable of a level leads to a Page, counted from address 0. For level 0,
/// that is the number of the Page.
pub(crate) const fn table_number(level: u32, page: u64) -> u64 {
    page >> (LEVEL_BITS * level)
}

/// How far a frame for a Page has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// It belongs to an address, but nothing has been made from it.
    Promised,
    /// It is a Page, which its program cannot use yet. Another one may, if it borrows it.
    Made,
    /// Its program can use it.
    Mapped,
}

/// What [`Memory`](super::Memory) knows about one frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameNote {
    /// What it is for, if it is in a chain.
    key: Key,
    /// The next one in the chain.
    next: Link,
    /// For a PageTable: how many Pages of ranges, used or not, or how many PageTables are
    /// in it. It has 512 entries.
    pub(crate) contents: u16,
    /// For a Page: how far it has come.
    pub(crate) progress: Progress,
}

impl FrameNote {
    /// A value to fill new space with.
    pub const EMPTY: Self = Self {
        key: Key(0),
        next: Link::NONE,
        contents: 0,
        progress: Progress::Promised,
    };
}

/// The start of a chain.
#[derive(Clone, Copy, Debug)]
pub struct Bucket(Link);

impl Bucket {
    /// A value to fill new space with.
    pub const EMPTY: Self = Self(Link::NONE);
}

/// The hash table for all programs together.
#[derive(Debug)]
pub(crate) struct Index<'a> {
    /// The note of each frame.
    notes: &'a mut [FrameNote],
    /// The start of each chain.
    buckets: &'a mut [Bucket],
}

/// Turns the number of a frame into an index of the notes.
fn position(frame: Frame) -> usize {
    usize::try_from(frame.0).unwrap_or(usize::MAX)
}

impl<'a> Index<'a> {
    /// Starts with nothing in it. Goes through all buckets, and nothing else here does.
    pub(crate) fn new(notes: &'a mut [FrameNote], buckets: &'a mut [Bucket]) -> Self {
        buckets.fill(Bucket::EMPTY);
        Self { notes, buckets }
    }

    /// Returns the note of a frame.
    pub(crate) fn note(&self, frame: Frame) -> Option<&FrameNote> {
        self.notes.get(position(frame))
    }

    /// Returns the note of a frame, to change it.
    pub(crate) fn note_mut(&mut self, frame: Frame) -> Option<&mut FrameNote> {
        self.notes.get_mut(position(frame))
    }

    /// Returns the first frame of the chain where a key belongs.
    fn start(&mut self, key: Key) -> Option<&mut Link> {
        let bucket = key.bucket(self.buckets.len())?;
        self.buckets.get_mut(bucket).map(|bucket| &mut bucket.0)
    }

    /// Returns the frame for a key.
    pub(crate) fn find(&self, key: Key) -> Option<Frame> {
        let bucket = key.bucket(self.buckets.len())?;
        let mut link = self.buckets.get(bucket)?.0;
        while let Some(frame) = link.get().map(Frame) {
            let note = self.note(frame)?;
            if note.key == key {
                return Some(frame);
            }
            link = note.next;
        }
        None
    }

    /// Adds a frame for a key that has none, and starts a new note about it.
    pub(crate) fn insert(&mut self, key: Key, frame: Frame) -> Option<()> {
        let next = *self.start(key)?;
        *self.note_mut(frame)? = FrameNote {
            key,
            next,
            ..FrameNote::EMPTY
        };
        *self.start(key)? = Link::to(frame.0);
        Some(())
    }

    /// Takes out the frame for a key, and returns it with its last note.
    pub(crate) fn remove(&mut self, key: Key) -> Option<(Frame, FrameNote)> {
        let mut before = None;
        let mut link = *self.start(key)?;
        loop {
            let frame = Frame(link.get()?);
            let note = *self.note(frame)?;
            if note.key != key {
                before = Some(frame);
                link = note.next;
                continue;
            }
            match before {
                None => *self.start(key)? = note.next,
                Some(before) => self.note_mut(before)?.next = note.next,
            }
            return Some((frame, note));
        }
    }

    /// Returns every frame in the table with its key and note.
    #[cfg(feature = "fake")]
    pub(crate) fn entries(&self) -> impl Iterator<Item = (Key, Frame, FrameNote)> + '_ {
        self.buckets.iter().flat_map(|bucket| {
            let next = |link: Link| {
                let frame = Frame(link.get()?);
                Some((frame, *self.note(frame)?))
            };
            let chain = core::iter::successors(next(bucket.0), move |(_, note)| next(note.next));
            chain.map(|(frame, note)| (note.key, frame, note))
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;

    use super::*;

    /// The bound on the length of a chain rests on this.
    #[test]
    fn pages_in_a_row_never_share_a_bucket() {
        // Around a place where the PageTables of all levels change.
        let first = 0x2_0000_0000 + (1 << 27) - 500;
        for buckets in [1000, 1024, 4099_usize] {
            for place in [0, 127] {
                let mut used = vec![false; buckets];
                for page in first..first + 1000 {
                    let key = Key::new(Place::new(place).unwrap(), 0, page);
                    let bucket = key.bucket(buckets).unwrap();
                    assert!(!std::mem::replace(&mut used[bucket], true));
                }
            }
            // The same goes for PageTables of one level.
            let mut used = vec![false; buckets];
            for table in 0..1000 {
                let key = Key::new(Place::FIRST, 1, first + 512 * table);
                let bucket = key.bucket(buckets).unwrap();
                assert!(!std::mem::replace(&mut used[bucket], true));
            }
        }
    }
}
