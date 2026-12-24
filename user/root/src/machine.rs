//! What the root program can do with kernel objects.
//!
//! An action cannot fail. The library makes sure of everything that the kernel would
//! check, so a refusal is a mistake in the root program, which must then stop.

use protocol::memory::Access;

/// How many programs there can be at once.
pub const PLACES: usize = protocol::programs::MAX_PROGRAMS as usize;

/// Where the root program keeps what it knows about one program: from 0 to 127. Another
/// program can get the place later, but never the same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place(u8);

impl Place {
    /// The place with the index 0.
    pub const FIRST: Self = Self(0);

    /// Returns the place with this index, if there is one.
    pub fn new(index: usize) -> Option<Self> {
        let index = u8::try_from(index).ok()?;
        (usize::from(index) < PLACES).then_some(Self(index))
    }

    /// Returns its index in a list of [`PLACES`] entries.
    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// The number of a piece of 16 KiB of RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chunk(pub u32);

/// The number of a piece of 4 KiB of RAM. Frame `4 * n` is the first one of chunk `n`.
/// Blocks of 8 and 16 KiB are named by their first frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Frame(pub u32);

/// Into what a chunk is split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parts {
    /// Two blocks of 8 KiB.
    Halves,
    /// Four frames.
    Quarters,
}

/// Where a program has a borrowed Page: one that another program shares with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrowed {
    /// The program that borrows it.
    pub place: Place,
    /// Which of its borrowed ranges it is in, from 0 to 31.
    pub range: u8,
    /// Which Page of the range it is, from 0 to 255.
    pub page: u8,
}

/// What a frame is filled with when it becomes a Page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contents {
    /// Zeros.
    Empty,
    /// The Page with this number of the archive, with zeros after its end.
    Archive(u32),
    /// A copy of another frame, which is a Page.
    CopyOf(Frame),
}

/// The actions about RAM and mappings.
pub trait Machine {
    /// Splits a free chunk into blocks.
    fn split(&mut self, chunk: Chunk, parts: Parts);

    /// Makes a chunk free again, by destroying everything that was made from it. Either it
    /// is split and nothing in it is in use, or it is a CapTable.
    fn join(&mut self, chunk: Chunk);

    /// Destroys everything that was made from a block of a split chunk, with all copies
    /// and mappings. The block can then become something else.
    fn clear(&mut self, block: Frame);

    /// Makes a frame of a chunk in quarters a Page.
    fn make_page(&mut self, frame: Frame, contents: Contents);

    /// Makes a chunk that is not split the CapTable of a program.
    fn make_cap_table(&mut self, chunk: Chunk, place: Place);

    /// Makes a block of 8 KiB the AddressSpace of a program.
    fn make_address_space(&mut self, block: Frame, place: Place);

    /// Makes a block of 8 KiB a PageTable, and maps it for this address at the next free
    /// level of a program's AddressSpace.
    fn map_table(&mut self, block: Frame, place: Place, address: u64);

    /// Maps a Page of the program itself.
    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access);

    /// Makes room for the capabilities of a borrowed range, from this frame.
    /// `number` is from 0 to 4, and each one has room for 63 Pages.
    fn make_borrowed(&mut self, frame: Frame, place: Place, range: u8, number: u8);

    /// Maps a Page of another program. It stays until the Page, or the frame with the room
    /// for its capability, is cleared.
    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access);
}
