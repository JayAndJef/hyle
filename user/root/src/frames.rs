//! Which RAM is free.
//!
//! All RAM is cut into chunks of 16 KiB. A chunk is free, or one block of 16 KiB, or
//! split into two or four smaller blocks. [`Frames`] keeps a list of the free chunks, and
//! one for each size of the split chunks that have a free block. So taking and giving back
//! a block takes the same few steps, however much RAM there is.

use protocol::memory::PAGE_SIZE;

use crate::machine::{Chunk, Frame, Machine, Parts};

/// Chunks whose RAM lies in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// The first of them. The run ends where the next one begins.
    pub first: Chunk,
    /// The physical address of the first one.
    pub address: u64,
}

/// Returns the physical address of a frame, or `None` if it is in none of the runs. They are
/// sorted by their first chunks.
///
/// # Examples
/// ```
/// use root::frames::{Run, address_of};
/// use root::machine::{Chunk, Frame};
///
/// let runs = [
///     Run { first: Chunk(0), address: 0x80_0000 },
///     Run { first: Chunk(10), address: 0x10_0000 },
/// ];
/// // The second frame of chunk 9, and the first one of chunk 11.
/// assert_eq!(address_of(&runs, Frame(37)), Some(0x82_5000));
/// assert_eq!(address_of(&runs, Frame(44)), Some(0x10_4000));
/// ```
#[must_use]
pub fn address_of(runs: &[Run], frame: Frame) -> Option<u64> {
    let after = runs.partition_point(|run| run.first.first_frame() <= frame);
    let run = runs.get(after.checked_sub(1)?)?;
    let offset = u64::from(frame.0.checked_sub(run.first.first_frame().0)?);
    run.address.checked_add(offset.checked_mul(PAGE_SIZE)?)
}

/// How many frames a chunk has.
pub const FRAMES_PER_CHUNK: u32 = 4;

/// Returns how many frames this many chunks have, or `None` if there are no numbers for so
/// many. All numbers are below 2^31, which is 8 TiB of RAM. So whoever keeps one in 32 bits
/// has a bit left.
pub(crate) fn frames_in(chunks: usize) -> Option<u32> {
    let frames = u32::try_from(chunks).ok()?.checked_mul(FRAMES_PER_CHUNK)?;
    (frames < 1 << 31).then_some(frames)
}

/// The number of a chunk or a frame, or none. It needs 4 bytes, and an `Option<u32>` 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Link(u32);

impl Link {
    /// Leads nowhere.
    pub(crate) const NONE: Self = Self(u32::MAX);

    /// Leads to this number. [`Frames::new`] makes sure that none is as high as the one for
    /// [`Link::NONE`].
    pub(crate) const fn to(number: u32) -> Self {
        Self(number)
    }

    /// Returns the number to which it leads.
    pub(crate) fn get(self) -> Option<u32> {
        (self != Self::NONE).then_some(self.0)
    }
}

/// What a chunk is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Nothing. It is in the list of free chunks.
    Free,
    /// One block of 16 KiB.
    Whole,
    /// Blocks of 8 KiB or 4 KiB.
    Split(Parts),
}

/// What [`Frames`] knows about one chunk.
#[derive(Clone, Copy, Debug)]
pub struct ChunkNote {
    /// What it is used for.
    state: State,
    /// If it is split, one bit for each block that is free, with bit 0 for the first one.
    free: u8,
    /// The one before it in its list.
    previous: Link,
    /// The one after it in its list.
    next: Link,
}

impl ChunkNote {
    /// A value to fill new space with.
    pub const EMPTY: Self = Self {
        state: State::Free,
        free: 0,
        previous: Link::NONE,
        next: Link::NONE,
    };
}

/// How many blocks of each size something needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need {
    /// Blocks of 16 KiB.
    pub chunks: u64,
    /// Blocks of 8 KiB.
    pub halves: u64,
    /// Blocks of 4 KiB.
    pub frames: u64,
}

/// The chunks of one kind that have something free.
#[derive(Clone, Copy, Debug)]
struct List {
    /// The first chunk.
    first: Link,
    /// How many blocks are free in all chunks of the list together.
    free: u64,
}

/// Knows for each block of RAM whether it is free.
#[derive(Debug)]
pub struct Frames<'a> {
    /// One note for each chunk.
    notes: &'a mut [ChunkNote],
    /// The free chunks.
    chunks: List,
    /// The chunks in halves of which one is free.
    halves: List,
    /// The chunks in quarters of which at least one is free.
    quarters: List,
}

/// Returns the bits of all blocks of a chunk that is split like this.
fn all_blocks(parts: Parts) -> u8 {
    match parts {
        Parts::Halves => 0b11,
        Parts::Quarters => 0b1111,
    }
}

/// Returns how many frames a block has in a chunk that is split like this.
fn frames_per_block(parts: Parts) -> u32 {
    match parts {
        Parts::Halves => 2,
        Parts::Quarters => 1,
    }
}

/// Returns the chunk of a frame.
pub(crate) fn chunk_of(frame: Frame) -> Chunk {
    Chunk(frame.0 / FRAMES_PER_CHUNK)
}

/// Turns the number of a chunk into an index. One that does not fit is behind the end of
/// every slice.
fn index(chunk: u32) -> usize {
    usize::try_from(chunk).unwrap_or(usize::MAX)
}

impl<'a> Frames<'a> {
    /// Starts with all chunks free. There is one for each note, and what the notes hold
    /// does not matter. Returns `None` if the frames of so many chunks have no numbers.
    ///
    /// Goes through all chunks. Nothing else here does.
    pub fn new(notes: &'a mut [ChunkNote]) -> Option<Self> {
        let count = u32::try_from(notes.len()).ok()?;
        // So the highest number of a frame is far below `Link::NONE`.
        frames_in(notes.len())?;
        for (number, note) in (0..count).zip(notes.iter_mut()) {
            let next = number + 1;
            *note = ChunkNote {
                previous: number.checked_sub(1).map_or(Link::NONE, Link::to),
                next: if next < count {
                    Link::to(next)
                } else {
                    Link::NONE
                },
                ..ChunkNote::EMPTY
            };
        }
        let nothing = List {
            first: Link::NONE,
            free: 0,
        };
        Some(Self {
            notes,
            chunks: List {
                first: if count > 0 { Link::to(0) } else { Link::NONE },
                free: u64::from(count),
            },
            halves: nothing,
            quarters: nothing,
        })
    }

    /// Returns how many frames belong to nobody, also those in larger blocks.
    #[must_use]
    pub fn free_frames(&self) -> u64 {
        4 * self.chunks.free + 2 * self.halves.free + self.quarters.free
    }

    /// Returns whether all these blocks can be taken, one after the other in any order.
    ///
    /// Halves come only from chunks in halves, and frames only from chunks in quarters. So
    /// what is missing there costs free chunks, and nothing else counts.
    #[must_use]
    pub fn fits(&self, need: Need) -> bool {
        let for_halves = need.halves.saturating_sub(self.halves.free).div_ceil(2);
        let for_frames = need.frames.saturating_sub(self.quarters.free).div_ceil(4);
        let chunks = need.chunks.saturating_add(for_halves);
        chunks.saturating_add(for_frames) <= self.chunks.free
    }

    /// Takes a block of 16 KiB. Returns `None` if no chunk is free.
    pub fn take_chunk(&mut self) -> Option<Chunk> {
        self.take_free(State::Whole, 0)
    }

    /// Takes all four blocks of a chunk in quarters, so that they lie next to each other. Returns
    /// `None` if no chunk is free. Each of them goes back with [`give_back`](Self::give_back).
    pub fn take_quarters(&mut self, machine: &mut impl Machine) -> Option<Chunk> {
        let chunk = self.take_free(State::Split(Parts::Quarters), 0)?;
        machine.split(chunk, Parts::Quarters);
        Some(chunk)
    }

    /// Takes a block of 8 or 4 KiB. Returns `None` if none is free, and no chunk to split
    /// either.
    pub fn take(&mut self, machine: &mut impl Machine, parts: Parts) -> Option<Frame> {
        let chunk = match self.list(State::Split(parts)).and_then(|l| l.first.get()) {
            Some(chunk) => Chunk(chunk),
            None => {
                let chunk = self.take_free(State::Split(parts), all_blocks(parts))?;
                machine.split(chunk, parts);
                self.enter(chunk);
                chunk
            }
        };
        let note = self.notes.get_mut(index(chunk.0))?;
        let block = note.free.trailing_zeros();
        // Clears the lowest bit that is set.
        note.free &= note.free.wrapping_sub(1);
        let is_full = note.free == 0;
        if let Some(list) = self.list(State::Split(parts)) {
            list.free = list.free.saturating_sub(1);
        }
        if is_full {
            self.leave(chunk);
        }
        let first = chunk.0.checked_mul(FRAMES_PER_CHUNK)?;
        first
            .checked_add(block * frames_per_block(parts))
            .map(Frame)
    }

    /// Gives back a block of 16 KiB, and destroys what was made from it.
    pub fn give_back_chunk(&mut self, machine: &mut impl Machine, chunk: Chunk) {
        let state = self.notes.get(index(chunk.0)).map(|note| note.state);
        debug_assert_eq!(state, Some(State::Whole), "{chunk:?} is not in use");
        if state == Some(State::Whole) {
            machine.join(chunk);
            self.make_free(chunk);
        }
    }

    /// Gives back a block of 8 or 4 KiB. [`Machine::clear`] has destroyed everything that
    /// was made from it.
    pub fn give_back(&mut self, machine: &mut impl Machine, block: Frame) {
        let chunk = chunk_of(block);
        let Some(note) = self.notes.get_mut(index(chunk.0)) else {
            debug_assert!(false, "{block:?} does not exist");
            return;
        };
        let State::Split(parts) = note.state else {
            debug_assert!(false, "{chunk:?} is not split");
            return;
        };
        let bit = 1 << ((block.0 % FRAMES_PER_CHUNK) / frames_per_block(parts));
        if note.free & bit != 0 {
            debug_assert!(false, "{block:?} is free already");
            return;
        }
        let was_full = note.free == 0;
        note.free |= bit;
        let is_unused = note.free == all_blocks(parts);
        if let Some(list) = self.list(State::Split(parts)) {
            list.free += 1;
        }
        if was_full {
            self.enter(chunk);
        }
        if is_unused {
            self.leave(chunk);
            if let Some(list) = self.list(State::Split(parts)) {
                list.free = list
                    .free
                    .saturating_sub(u64::from(all_blocks(parts).count_ones()));
            }
            machine.join(chunk);
            self.make_free(chunk);
        }
    }

    /// Takes the first free chunk out of its list, and notes its new use and its free
    /// blocks.
    fn take_free(&mut self, state: State, free: u8) -> Option<Chunk> {
        let chunk = Chunk(self.chunks.first.get()?);
        self.leave(chunk);
        self.chunks.free = self.chunks.free.saturating_sub(1);
        let note = self.notes.get_mut(index(chunk.0))?;
        note.state = state;
        note.free = free;
        if let Some(list) = self.list(state) {
            list.free += u64::from(free.count_ones());
        }
        Some(chunk)
    }

    /// Puts a chunk that is in no list into the one of free chunks.
    fn make_free(&mut self, chunk: Chunk) {
        if let Some(note) = self.notes.get_mut(index(chunk.0)) {
            note.state = State::Free;
            note.free = 0;
        }
        self.chunks.free += 1;
        self.enter(chunk);
    }

    /// Returns the list for chunks in this state. Those that are one block have none.
    fn list(&mut self, state: State) -> Option<&mut List> {
        match state {
            State::Free => Some(&mut self.chunks),
            State::Whole => None,
            State::Split(Parts::Halves) => Some(&mut self.halves),
            State::Split(Parts::Quarters) => Some(&mut self.quarters),
        }
    }

    /// Puts a chunk at the front of the list for its state.
    fn enter(&mut self, chunk: Chunk) {
        let Some(state) = self.notes.get(index(chunk.0)).map(|note| note.state) else {
            return;
        };
        let Some(list) = self.list(state) else {
            return;
        };
        let second = core::mem::replace(&mut list.first, Link::to(chunk.0));
        if let Some(note) = self.notes.get_mut(index(chunk.0)) {
            note.previous = Link::NONE;
            note.next = second;
        }
        if let Some(note) = self.note_at(second) {
            note.previous = Link::to(chunk.0);
        }
    }

    /// Takes a chunk out of the list for its state.
    fn leave(&mut self, chunk: Chunk) {
        let Some(note) = self.notes.get_mut(index(chunk.0)) else {
            return;
        };
        let state = note.state;
        let previous = core::mem::replace(&mut note.previous, Link::NONE);
        let next = core::mem::replace(&mut note.next, Link::NONE);
        if let Some(note) = self.note_at(next) {
            note.previous = previous;
        }
        if let Some(note) = self.note_at(previous) {
            note.next = next;
        } else if let Some(list) = self.list(state) {
            list.first = next;
        }
    }

    /// Returns the note to which a link leads.
    fn note_at(&mut self, link: Link) -> Option<&mut ChunkNote> {
        self.notes.get_mut(index(link.get()?))
    }

    /// Returns what every chunk is used for, and the bits of its free blocks.
    #[cfg(feature = "fake")]
    pub(crate) fn states(&self) -> impl Iterator<Item = (State, u8)> + '_ {
        self.notes.iter().map(|note| (note.state, note.free))
    }

    /// Checks for a test that every chunk with something free is in the right list, and that
    /// the numbers of free blocks are right.
    ///
    /// # Panics
    /// If something is wrong.
    #[cfg(feature = "fake")]
    pub(crate) fn check(&self) {
        let halves = State::Split(Parts::Halves);
        let quarters = State::Split(Parts::Quarters);
        for (list, state) in [
            (self.chunks, State::Free),
            (self.halves, halves),
            (self.quarters, quarters),
        ] {
            let (mut length, mut free) = (0, 0);
            let (mut link, mut previous) = (list.first, Link::NONE);
            while let Some(number) = link.get() {
                let note = self.notes.get(index(number)).copied();
                let note = note.unwrap_or(ChunkNote::EMPTY);
                assert_eq!((note.state, note.previous), (state, previous));
                length += 1;
                free += match state {
                    State::Free => 1,
                    _ => u64::from(note.free.count_ones()),
                };
                (link, previous) = (note.next, link);
                assert!(length <= self.notes.len(), "a list of chunks has no end");
            }
            assert_eq!(free, list.free, "free blocks of {state:?}");
            let belongs =
                |note: &&ChunkNote| note.state == state && (state == State::Free || note.free != 0);
            assert_eq!(length, self.notes.iter().filter(belongs).count());
        }
    }
}
