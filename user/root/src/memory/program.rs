//! What the memory server knows about one program.

use protocol::memory::{
    MAX_BORROWED, MAX_PAGES, MAX_SHARES, PROGRAM_PAGES, SHARED_PAGES_PER_TABLE, SharedAccess,
};

use super::ObjectFrames;
use super::index::Tree;
use super::ranges::{Ranges, Span};
use crate::chain::{Chain, Links};
use crate::machine::{Chunk, Frame, PLACES, Place};

/// How many shares a program can have.
pub(crate) const SHARES: usize = MAX_SHARES as usize;

/// Pages that a program shares with another one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Share {
    /// Its number.
    pub(crate) number: ShareNumber,
    /// The Pages, by the addresses of their owner.
    pub(crate) span: Span,
    /// What the other program may do with them.
    pub(crate) access: SharedAccess,
    /// The other program.
    pub(crate) borrower: Place,
    /// If that one has mapped it, which of its borrowed ranges it is.
    pub(crate) mapped: Option<u8>,
    /// Its neighbours in the list of everything that is shared with the same program.
    pub(crate) links: Links,
}

/// How many entries for shares there are at all places together.
const ENTRIES: u64 = (PLACES * SHARES) as u64;

/// The number of a share. It is the number of its entry + 2^19 × a number that grows with
/// each share. So nobody has to search for a share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareNumber(pub(crate) u64);

impl ShareNumber {
    /// Joins the two parts. Returns `None` after 2^45 shares, which is 11 years with 100,000
    /// new ones per second.
    pub(crate) fn new(entry: ShareEntry, counter: u64) -> Option<Self> {
        let start = counter.checked_mul(ENTRIES)?;
        start.checked_add(u64::from(entry.number()?)).map(Self)
    }

    /// Returns the entry where a share with this number would be. There may be none.
    pub(crate) fn entry(self) -> Option<ShareEntry> {
        ShareEntry::from_number(u32::try_from(self.0 % ENTRIES).ok()?)
    }
}

/// Where a share is noted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareEntry {
    /// The owner of the share.
    pub(crate) owner: Place,
    /// Which of its shares it is, from 0 to 127.
    pub(crate) index: usize,
}

impl ShareEntry {
    /// Counts the entries of all places in a row.
    pub(crate) fn number(self) -> Option<u32> {
        let before = self.owner.index().checked_mul(SHARES)?;
        u32::try_from(before.checked_add(self.index)?).ok()
    }

    /// Undoes [`number`](Self::number).
    pub(crate) fn from_number(number: u32) -> Option<Self> {
        let number = usize::try_from(number).ok()?;
        Some(Self {
            owner: Place::new(number / SHARES)?,
            index: number % SHARES,
        })
    }
}

/// How many blocks the capabilities for the largest borrowed range need.
const MAX_ROOMS: usize = MAX_PAGES.div_ceil(SHARED_PAGES_PER_TABLE) as usize;

/// How many ranges a program can borrow.
const BORROWED: usize = MAX_BORROWED as usize;

/// What a program knows about a range that another program shares with it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Borrow {
    /// The share, or `None` if it has ended.
    pub(crate) share: Option<ShareNumber>,
    /// The blocks for the capabilities. They are there as long as the share.
    pub(crate) rooms: [Option<Frame>; MAX_ROOMS],
    /// One bit for each Page of the range that the program can use through the share.
    mapped: [u64; 4],
}

impl Borrow {
    /// A new range, without anything mapped.
    pub(crate) fn new(share: ShareNumber) -> Self {
        Self {
            share: Some(share),
            rooms: [None; MAX_ROOMS],
            mapped: [0; 4],
        }
    }

    /// Returns the block for the capability of a Page of the range.
    pub(crate) fn room(&self, page: u8) -> Option<Frame> {
        let number = u64::from(page) / SHARED_PAGES_PER_TABLE;
        *self.rooms.get(usize::try_from(number).ok()?)?
    }

    /// Returns whether the program can use this Page of the range.
    pub(crate) fn is_mapped(&self, page: u8) -> bool {
        let word = self.mapped.get(usize::from(page / 64));
        word.is_some_and(|word| word & (1 << (page % 64)) != 0)
    }

    /// Notes that the program can use this Page of the range.
    pub(crate) fn set_mapped(&mut self, page: u8) {
        if let Some(word) = self.mapped.get_mut(usize::from(page / 64)) {
            *word |= 1 << (page % 64);
        }
    }
}

/// The blocks that a program has without asking for them, apart from its stack.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Core {
    /// For its AddressSpace.
    pub(crate) address_space: Frame,
    /// For its CapTable.
    pub(crate) cap_table: Chunk,
    /// For the CapTable with what the root program keeps for it.
    pub(crate) kept_table: Frame,
    /// For its Thread and its objects.
    pub(crate) objects: ObjectFrames,
}

/// What counts for all programs that share one limit, as `docs/spec/copies.md` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pot {
    /// How many Pages they may have together.
    pub(crate) limit: u64,
    /// How many count at the moment: the sum of [`share_of`] for each of them, and
    /// [`PROGRAM_PAGES`] for each one that is `gone`.
    pub(crate) used: u64,
    /// How many of them count for programs with a pot of their own.
    pub(crate) given: u64,
    /// How many programs of the pot have no memory any more, but still count.
    pub(crate) gone: u64,
}

impl Pot {
    /// Nobody is in it.
    pub(crate) const EMPTY: Self = Self {
        limit: 0,
        used: 0,
        given: 0,
        gone: 0,
    };

    /// Returns whether so many more Pages can count for it.
    pub(crate) const fn has_left(&self, more: u64) -> bool {
        self.used.saturating_add(more) <= self.limit
    }
}

/// Returns what a program with so many Pages counts for its pot. While it is ending, that is
/// never less than what its result will count.
pub(crate) const fn share_of(used: u64) -> u64 {
    if used > PROGRAM_PAGES {
        used
    } else {
        PROGRAM_PAGES
    }
}

/// What the memory server knows about one program. It takes about 10 KiB.
#[derive(Clone, Copy, Debug)]
pub struct Program {
    /// Its own blocks, or `None` if there is no program at this place.
    pub(crate) core: Option<Core>,
    /// The first program of its pot, which is often itself.
    pub(crate) first: Place,
    /// What the whole pot has. Only the first program uses this.
    pub(crate) pot: Pot,
    /// How many Pages count for this program at the moment.
    pub(crate) used: u64,
    /// How many of them count for the programs that it has created.
    pub(crate) given: u64,
    /// Its Pages and PageTables.
    pub(crate) tree: Tree,
    /// Its ranges, without stack and archive.
    pub(crate) ranges: Ranges,
    /// How many Pages the archive has in its memory. 0 for all but `init`.
    pub(crate) archive_pages: u64,
    /// What it shares with others. Each share stays where it is until it ends.
    pub(crate) shares: [Option<Share>; SHARES],
    /// What others share with it, mapped or not. Its items are the numbers of entries.
    pub(crate) offered: Chain,
    /// The ranges that others share with it. [`Source::Borrowed`] holds an index here.
    ///
    /// [`Source::Borrowed`]: super::ranges::Source::Borrowed
    pub(crate) borrowed: [Option<Borrow>; BORROWED],
}

impl Program {
    /// A value to fill new space with: no program.
    pub const EMPTY: Self = Self {
        core: None,
        first: Place::FIRST,
        pot: Pot::EMPTY,
        used: 0,
        given: 0,
        tree: Tree::EMPTY,
        ranges: Ranges::EMPTY,
        archive_pages: 0,
        shares: [None; SHARES],
        offered: Chain::EMPTY,
        borrowed: [None; BORROWED],
    };

    /// Forgets the program. This does not use [`Program::EMPTY`], which would go over the
    /// stack.
    pub(crate) fn reset(&mut self) {
        self.core = None;
        self.first = Place::FIRST;
        self.pot = Pot::EMPTY;
        self.used = 0;
        self.given = 0;
        self.tree = Tree::EMPTY;
        self.ranges.clear();
        self.archive_pages = 0;
        self.shares.fill(None);
        self.offered = Chain::EMPTY;
        self.borrowed.fill(None);
    }

    /// Returns the share with this number, if it is at this index.
    pub(crate) fn share(&self, index: usize, number: ShareNumber) -> Option<&Share> {
        let share = self.shares.get(index)?.as_ref()?;
        (share.number == number).then_some(share)
    }

    /// The same as [`share`](Self::share), to change it.
    pub(crate) fn share_mut(&mut self, index: usize, number: ShareNumber) -> Option<&mut Share> {
        let share = self.shares.get_mut(index)?.as_mut()?;
        (share.number == number).then_some(share)
    }

    /// Returns what is known about a borrowed range.
    pub(crate) fn borrow(&self, index: u8) -> Option<&Borrow> {
        self.borrowed.get(usize::from(index))?.as_ref()
    }

    /// Returns what is known about a borrowed range, to change it.
    pub(crate) fn borrow_mut(&mut self, index: u8) -> Option<&mut Borrow> {
        self.borrowed.get_mut(usize::from(index))?.as_mut()
    }
}
