//! What the memory server knows about one program.

use protocol::memory::{MAX_BORROWED, MAX_PAGES, MAX_SHARES, SHARED_PAGES_PER_PAGE, SharedAccess};

use super::ObjectFrames;
use super::list::List;
use super::ranges::{Ranges, Span};
use crate::machine::{Chunk, Frame, PLACES, Place};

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
}

/// The number of a share. It is the place of the owner + 128 × a number that grows with
/// each share, so nobody has to search through the shares of all programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareNumber(pub(crate) u64);

impl ShareNumber {
    /// Joins the two parts. Returns `None` after 2^57 shares.
    pub(crate) fn new(owner: Place, counter: u64) -> Option<Self> {
        let owner = u64::try_from(owner.index()).ok()?;
        let start = counter.checked_mul(PLACES as u64)?;
        start.checked_add(owner).map(Self)
    }

    /// Returns the place of the program that would own a share with this number. There may
    /// be none.
    pub(crate) fn owner(self) -> Option<Place> {
        Place::new(usize::try_from(self.0 % PLACES as u64).ok()?)
    }
}

/// How many frames the capabilities for the largest borrowed range need.
const MAX_ROOMS: usize = MAX_PAGES.div_ceil(SHARED_PAGES_PER_PAGE) as usize;

/// How many ranges a program can borrow.
const BORROWED: usize = MAX_BORROWED as usize;

/// What a program knows about a range that another program shares with it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Borrow {
    /// The share, or `None` if it has ended.
    pub(crate) share: Option<ShareNumber>,
    /// The frames for the capabilities. They are there as long as the share.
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
    /// For its Thread and its objects.
    pub(crate) objects: ObjectFrames,
}

/// What the memory server knows about one program.
#[derive(Clone, Debug)]
pub struct Program {
    /// Its own blocks, or `None` if there is no program at this place.
    pub(crate) core: Option<Core>,
    /// How many Pages it may have.
    pub(crate) limit: u64,
    /// How many Pages count at the moment.
    pub(crate) used: u64,
    /// Its ranges, without stack and archive.
    pub(crate) ranges: Ranges,
    /// How many Pages the archive has in its memory. 0 for all but `init`.
    pub(crate) archive_pages: u64,
    /// What it shares with others.
    pub(crate) shares: List<Share, { MAX_SHARES as usize }>,
    /// The ranges that others share with it. [`ProgramRange::borrowed`] is an index here.
    ///
    /// [`ProgramRange::borrowed`]: super::ranges::ProgramRange::borrowed
    pub(crate) borrowed: [Option<Borrow>; BORROWED],
}

impl Program {
    /// A value to fill new space with: no program.
    pub const EMPTY: Self = Self {
        core: None,
        limit: 0,
        used: 0,
        ranges: Ranges::EMPTY,
        archive_pages: 0,
        shares: List::new(Share {
            number: ShareNumber(0),
            span: Span { first: 0, count: 0 },
            access: SharedAccess::Read,
            borrower: Place::FIRST,
            mapped: None,
        }),
        borrowed: [None; BORROWED],
    };

    /// Forgets the program. This does not use [`Program::EMPTY`], whose 10 KiB would go over
    /// the stack.
    pub(crate) fn reset(&mut self) {
        self.core = None;
        self.limit = 0;
        self.used = 0;
        self.ranges.clear();
        self.archive_pages = 0;
        self.shares.clear();
        self.borrowed.fill(None);
    }

    /// Returns the share with this number.
    pub(crate) fn share(&self, number: ShareNumber) -> Option<&Share> {
        let mut shares = self.shares.as_slice().iter();
        shares.find(|share| share.number == number)
    }

    /// Returns the share with this number, to change it.
    pub(crate) fn share_mut(&mut self, number: ShareNumber) -> Option<&mut Share> {
        let mut shares = self.shares.as_mut_slice().iter_mut();
        shares.find(|share| share.number == number)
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
