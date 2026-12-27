//! What the root program can do with kernel objects.
//!
//! An action cannot fail. The library makes sure of everything that the kernel would
//! check, so a refusal is a mistake in the root program, which must then stop.

use protocol::memory::{Access, DeviceAccess, PROGRAM_PAGES};
use protocol::pci;

use crate::frames::FRAMES_PER_CHUNK;

/// The most programs that there can be at once. A computer with less RAM has room for fewer,
/// as [`places_for`] says.
pub const PLACES: usize = protocol::programs::MAX_PROGRAMS as usize;

/// Returns how many programs there can be, if the kernel has given the root program this many
/// Pages of RAM. It is at least 1, so that there can be an `init`.
///
/// # Examples
/// ```
/// use root::machine::places_for;
///
/// // 128 MiB.
/// assert_eq!(places_for(32_768), 409);
/// // 2 GiB.
/// assert_eq!(places_for(524_288), 4096);
/// ```
#[must_use]
pub fn places_for(pages: u64) -> usize {
    let places = usize::try_from(pages / PROGRAM_PAGES).unwrap_or(PLACES);
    places.clamp(1, PLACES)
}

/// Where the root program keeps what it knows about one program: from 0 to 4,095. Another
/// program can get the place later, but never the same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place(u16);

impl Place {
    /// The place with the index 0.
    pub const FIRST: Self = Self(0);

    /// Returns the place with this index, if there is one.
    pub fn new(index: usize) -> Option<Self> {
        let index = u16::try_from(index).ok()?;
        (usize::from(index) < PLACES).then_some(Self(index))
    }

    /// Returns its index in a list with an entry for each place.
    pub fn index(self) -> usize {
        usize::from(self.0)
    }

    /// Returns its index, for a list that runs through the notes.
    pub(crate) fn number(self) -> u32 {
        u32::from(self.0)
    }

    /// Undoes [`number`](Self::number).
    pub(crate) fn from_number(number: u32) -> Option<Self> {
        Self::new(usize::try_from(number).ok()?)
    }
}

/// The number of a piece of 16 KiB of RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chunk(pub u32);

impl Chunk {
    /// Returns its first frame.
    #[must_use]
    pub const fn first_frame(self) -> Frame {
        Frame(self.0.saturating_mul(FRAMES_PER_CHUNK))
    }

    /// Returns all of its frames, in their order.
    pub fn frames(self) -> impl Iterator<Item = Frame> {
        let first = self.first_frame().0;
        (first..first.saturating_add(FRAMES_PER_CHUNK)).map(Frame)
    }
}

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
    /// The block with the room for its capability, from [`Machine::make_borrowed`].
    pub room: Frame,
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

/// An Untyped of device memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceNode {
    /// The one with this index in the boot information.
    Boot(u8),
    /// The half of another one, with this number from 0 to 253. The two halves of one Untyped
    /// have an even number and the next one, and the lower half has the even number.
    Half(u8),
}

/// The slot for a Page of device memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DevicePage {
    /// Which of the pieces of 1 MiB it is in, from 0 to 62.
    pub piece: u8,
    /// Which Page of the piece it is, from 0 to 255.
    pub index: u8,
}

/// The slot for the second capability of a Page that a device can use. The kernel allows one
/// mapping for each capability, and the first one is for the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeviceCopy {
    /// The chunk with the CapTable, from [`Machine::make_copy_table`].
    pub table: Chunk,
    /// Which slot there, from 0 to 251.
    pub index: u8,
}

/// The actions about RAM, device memory and mappings.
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

    /// Returns where a frame is for a device: its physical address.
    fn device_address(&self, frame: Frame) -> u64;

    /// Makes a block of 8 KiB the CapTable in which the root program keeps its own
    /// capabilities for a program, such as the one for its AddressSpace. This comes before
    /// everything else that is made for the program.
    fn make_kept_table(&mut self, block: Frame, place: Place);

    /// Moves everything that the root program keeps for the program at `from` to the empty place
    /// `to`: the table from [`make_kept_table`](Self::make_kept_table) with all that is in it. So
    /// `from` is empty afterwards.
    fn move_kept_table(&mut self, from: Place, to: Place);

    /// Makes a chunk that is not split the CapTable of a program.
    fn make_cap_table(&mut self, chunk: Chunk, place: Place);

    /// Makes a block of 8 KiB the AddressSpace of a program.
    fn make_address_space(&mut self, block: Frame, place: Place);

    /// Makes a block of 8 KiB a PageTable, and maps it for this address at the next free
    /// level of a program's AddressSpace.
    fn map_table(&mut self, block: Frame, place: Place, address: u64);

    /// Maps a Page of the program itself.
    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access);

    /// Makes room for the capabilities of a borrowed range, from a block of 8 KiB.
    /// `number` is from 0 to 2, and each one has room for 127 Pages.
    fn make_borrowed(&mut self, block: Frame, place: Place, range: u8, number: u8);

    /// Maps a Page of another program. It stays until the Page, or the block with the room
    /// for its capability, is cleared.
    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access);

    /// Splits an Untyped of device memory from which nothing is made into two halves of
    /// `size` bits: `Half(lower)`, and the one after it.
    fn split_device(&mut self, node: DeviceNode, size: u32, lower: u8);

    /// Takes back what was made from an Untyped of device memory: its Pages, which are mapped
    /// nowhere, or its two halves, from which nothing is made.
    fn clear_device(&mut self, node: DeviceNode);

    /// Turns a whole Untyped of device memory into `count` Pages. They get the slots from
    /// `first` on, which all belong to the same piece.
    fn make_device_pages(&mut self, node: DeviceNode, first: DevicePage, count: u16);

    /// Maps a Page of device memory for reading and writing.
    fn map_device(&mut self, page: DevicePage, place: Place, address: u64, access: DeviceAccess);

    /// Removes the mapping of a Page of device memory. The Page stays.
    fn unmap_device(&mut self, page: DevicePage);

    /// Returns whether the kernel can limit what devices reach, because it uses an IOMMU. This
    /// never changes. The actions below come only if it does.
    fn has_iommu(&self) -> bool;

    /// Returns whether the kernel can limit the device at this place. It refuses the places that
    /// it needs itself, and those behind an IOMMU that is not safe.
    fn can_limit(&self, device: pci::Place) -> bool;

    /// Makes a chunk that is not split the CapTable for the second capabilities of a driver's
    /// Pages.
    fn make_copy_table(&mut self, chunk: Chunk);

    /// Makes a block of 8 KiB a DeviceSpace: the addresses that a device can reach.
    fn make_device_space(&mut self, block: Frame);

    /// Makes a block of 8 KiB a PageTable, and maps it for this address at the next free level
    /// of a DeviceSpace.
    fn map_device_table(&mut self, block: Frame, space: Frame, address: u64);

    /// Lets a device reach what is mapped in a DeviceSpace, and nothing else.
    fn connect_device(&mut self, device: pci::Place, space: Frame);

    /// Ends this. From then on, the device reaches no RAM, and nothing is on its way there.
    fn disconnect_device(&mut self, device: pci::Place);

    /// Maps a Page for a device too, for reading and writing. It stays until the Page or the
    /// table with the copy is cleared. Then the device does not reach the Page any more.
    fn map_for_device(&mut self, page: Frame, copy: DeviceCopy, space: Frame, address: u64);
}
