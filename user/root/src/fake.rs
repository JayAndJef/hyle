//! A [`Machine`] on paper, for tests.
//!
//! [`Fake`] keeps what the kernel would know: which chunk is split, what each block has
//! become, and what is mapped where. It panics for everything that the kernel would
//! refuse, and for a block that is used again without having been cleared. Of each Page it
//! keeps the first 8 bytes, so that a test can write in one program and read in another.
//!
//! It is stricter than the kernel in one point. The kernel lets a PageTable or an
//! AddressSpace disappear while something is mapped in it. The root program never needs
//! that, so [`Fake`] panics.
//!
//! # Examples
//! ```
//! use protocol::memory::Access;
//! use root::fake::Fake;
//! use root::machine::{Chunk, Contents, Frame, Machine, Parts, Place};
//!
//! let place = Place::new(3).unwrap();
//! // Eight chunks of RAM, and no archive.
//! let mut fake = Fake::new(8, 0);
//! fake.split(Chunk(0), Parts::Quarters);
//! fake.split(Chunk(1), Parts::Halves);
//! fake.split(Chunk(2), Parts::Halves);
//! fake.make_address_space(Frame(4), place);
//! for table in [6, 8, 10] {
//!     fake.map_table(Frame(table), place, 0x1_0000);
//! }
//! fake.make_page(Frame(1), Contents::Empty);
//! fake.map_page(Frame(1), place, 0x1_0000, Access::ReadWrite);
//!
//! assert!(fake.write(place, 0x1_0000, 42));
//! assert_eq!(fake.read(place, 0x1_0000), Some(42));
//! assert_eq!(fake.read(place, 0x1_1000), None);
//! ```

extern crate std;

use std::collections::BTreeMap;
use std::format;
use std::vec;
use std::vec::Vec;

use abi::rights;
use protocol::memory::{Access, PAGE_SIZE, SHARED_PAGES_PER_PAGE};

use crate::machine::{Borrowed, Chunk, Contents, Frame, Machine, PLACES, Parts, Place};

/// The first address that the kernel refuses to map.
const ADDRESS_END: u64 = 0x7fff_ffff_f000;

/// What a chunk is at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkState {
    /// Nothing is made from it.
    Free,
    /// It is the CapTable of this program.
    CapTable(Place),
    /// It is split.
    Split(Parts),
}

/// What has been made from a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// A Page.
    Page,
    /// The AddressSpace of a program.
    AddressSpace(Place),
    /// A PageTable of a program.
    PageTable(Place),
    /// The room for capabilities of borrowed Pages.
    BorrowedRoom {
        /// The program that borrows them.
        place: Place,
        /// Which of its borrowed ranges they are in.
        range: u8,
        /// Which part of the range this is, from 0 on.
        number: u8,
    },
    /// Something that this module does not know, such as a Thread.
    Other,
}

/// With which capability a Page is mapped. The kernel allows one mapping for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capability {
    /// The first one, which belongs to the Page itself.
    First,
    /// A copy.
    Copy {
        /// Which borrowed range it is for.
        range: u8,
        /// Which Page of the range.
        page: u8,
    },
}

/// A Page at an address of a program.
#[derive(Clone, Copy, Debug)]
struct Mapping {
    /// The Page.
    frame: Frame,
    /// What the program may do.
    access: Access,
    /// The capability with which it is mapped.
    capability: Capability,
}

/// What the kernel knows about one program.
#[derive(Clone, Debug, Default)]
struct Space {
    /// The block with its AddressSpace.
    block: Option<Frame>,
    /// Whether it has a CapTable.
    cap_table: bool,
    /// Its PageTables by level and by the part of the address that leads to them.
    tables: BTreeMap<(u32, u64), Frame>,
    /// Its Pages by address.
    pages: BTreeMap<u64, Mapping>,
}

/// The kernel on paper.
#[derive(Clone, Debug)]
pub struct Fake {
    /// The state of each chunk.
    chunks: Vec<ChunkState>,
    /// What has been made from each block, by its first frame.
    objects: BTreeMap<Frame, Object>,
    /// The first 8 bytes of each Page.
    bytes: BTreeMap<Frame, u64>,
    /// What each program has.
    spaces: Vec<Space>,
    /// How many Pages the archive has.
    archive_pages: u32,
    /// How many actions there have been.
    actions: u64,
}

/// Stops the test, because the kernel would have refused an action.
#[expect(
    clippy::panic,
    reason = "a test must fail when the library does something forbidden"
)]
fn refuse(why: &str) -> ! {
    panic!("the kernel would refuse this: {why}")
}

/// Returns the part of `address` that leads to a PageTable of this level, from 1 to 3.
fn table_index(level: u32, address: u64) -> u64 {
    address >> (12 + 9 * level)
}

/// Returns which room of a borrowed range has the place for a Page, as the kernel's
/// CapTables of 4 KiB have 63 places.
fn room_of(page: u8) -> u64 {
    u64::from(page) / SHARED_PAGES_PER_PAGE
}

impl Fake {
    /// Makes a computer with this much free RAM, and an archive of this many Pages.
    #[must_use]
    pub fn new(chunks: usize, archive_pages: u32) -> Self {
        Self {
            chunks: vec![ChunkState::Free; chunks],
            objects: BTreeMap::new(),
            bytes: BTreeMap::new(),
            spaces: vec![Space::default(); PLACES],
            archive_pages,
            actions: 0,
        }
    }

    /// Returns the first 8 bytes of a Page of the archive. They are never 0.
    #[must_use]
    pub fn archive_bytes(page: u32) -> u64 {
        0xa5c_0000_0000 + u64::from(page)
    }

    /// Returns how many actions the library has carried out so far. A request that fails
    /// must not add any.
    #[must_use]
    pub fn actions(&self) -> u64 {
        self.actions
    }

    /// Returns the state of every chunk.
    #[must_use]
    pub fn chunks(&self) -> &[ChunkState] {
        &self.chunks
    }

    /// Returns what has been made from the block that starts with this frame.
    #[must_use]
    pub fn object(&self, block: Frame) -> Option<Object> {
        self.objects.get(&block).copied()
    }

    /// Returns every block from which something has been made, with what it is.
    pub fn objects(&self) -> impl Iterator<Item = (Frame, Object)> + '_ {
        self.objects.iter().map(|(&block, &object)| (block, object))
    }

    /// Returns how many PageTables a program has.
    #[must_use]
    pub fn table_count(&self, place: Place) -> usize {
        self.space(place).tables.len()
    }

    /// Returns every Page that a program can use now, with its address and access.
    pub fn mapped(&self, place: Place) -> impl Iterator<Item = (u64, Frame, Access)> + '_ {
        let pages = &self.space(place).pages;
        pages
            .iter()
            .map(|(&at, page)| (at, page.frame, page.access))
    }

    /// Returns whether nothing is left of a program: no CapTable, AddressSpace, PageTable or
    /// mapping.
    #[must_use]
    pub fn is_empty(&self, place: Place) -> bool {
        let space = self.space(place);
        let no_map = space.tables.is_empty() && space.pages.is_empty();
        no_map && space.block.is_none() && !space.cap_table
    }

    /// Reads what a program finds at the start of the Page with this address. `None` means
    /// a page fault.
    #[must_use]
    pub fn read(&self, place: Place, address: u64) -> Option<u64> {
        let frame = self.reach(place, address, Access::Read)?;
        self.bytes.get(&frame).copied()
    }

    /// Writes to the start of the Page with this address, as a program. Returns `false` for
    /// a page fault.
    #[must_use]
    pub fn write(&mut self, place: Place, address: u64, value: u64) -> bool {
        match self.reach(place, address, Access::ReadWrite) {
            Some(frame) => {
                self.bytes.insert(frame, value);
                true
            }
            None => false,
        }
    }

    /// Returns the Page that a program reaches at this address with this kind of access.
    /// `None` means a page fault.
    #[must_use]
    pub fn reach(&self, place: Place, address: u64, access: Access) -> Option<Frame> {
        let start = address - address % PAGE_SIZE;
        let mapping = self.space(place).pages.get(&start)?;
        let allowed = access.bits() & !mapping.access.bits() == 0;
        allowed.then_some(mapping.frame)
    }

    /// Notes that something was made from a frame for which [`Machine`] has no action, such
    /// as a Thread. [`Machine::clear`] destroys it.
    ///
    /// # Panics
    /// If the frame belongs to no chunk in quarters, or is in use.
    pub fn make_other(&mut self, frame: Frame) {
        self.make(frame, Parts::Quarters, Object::Other);
    }

    /// Returns what the kernel knows about a program.
    fn space(&self, place: Place) -> &Space {
        match self.spaces.get(place.index()) {
            Some(space) => space,
            None => refuse("no such place"),
        }
    }

    /// The same as [`space`](Self::space), to change it.
    fn space_mut(&mut self, place: Place) -> &mut Space {
        match self.spaces.get_mut(place.index()) {
            Some(space) => space,
            None => refuse("no such place"),
        }
    }

    /// Returns the state of a chunk, to change it.
    fn chunk(&mut self, chunk: Chunk) -> &mut ChunkState {
        let index = usize::try_from(chunk.0).unwrap_or(usize::MAX);
        match self.chunks.get_mut(index) {
            Some(state) => state,
            None => refuse("no such chunk"),
        }
    }

    /// Returns how the chunk of a block is split, if a block starts at this frame.
    fn parts_at(&mut self, block: Frame) -> Parts {
        match *self.chunk(Chunk(block.0 / 4)) {
            ChunkState::Split(Parts::Halves) if block.0.is_multiple_of(2) => Parts::Halves,
            ChunkState::Split(Parts::Quarters) => Parts::Quarters,
            _ => refuse("no block starts at this frame"),
        }
    }

    /// Notes that an object was made from a block of this size.
    fn make(&mut self, block: Frame, parts: Parts, object: Object) {
        let found = self.parts_at(block);
        assert_eq!(found, parts, "wrong size: {block:?} for {object:?}");
        if let Some(old) = self.objects.insert(block, object) {
            refuse(&format!("{block:?} for {object:?} is still {old:?}"));
        }
        self.actions += 1;
    }

    /// Maps a Page with one of its capabilities.
    fn map(&mut self, place: Place, address: u64, mapping: Mapping) {
        let Mapping {
            frame, capability, ..
        } = mapping;
        if self.object(frame) != Some(Object::Page) {
            refuse(&format!("{frame:?} is no Page"));
        }
        if address >= ADDRESS_END || !address.is_multiple_of(PAGE_SIZE) {
            refuse(&format!("InvalidAddress: {address:#x}"));
        }
        let is_mapped = match capability {
            Capability::First => {
                let mut pages = self.spaces.iter().flat_map(|space| space.pages.values());
                pages.any(|found| found.frame == frame && found.capability == capability)
            }
            // Its slot depends only on the program and on this capability.
            Capability::Copy { .. } => {
                let mut pages = self.space(place).pages.values();
                pages.any(|found| found.capability == capability)
            }
        };
        if is_mapped {
            refuse(&format!("AlreadyMapped: {frame:?} with {capability:?}"));
        }
        let space = self.space_mut(place);
        let has = |level| {
            let key = (level, table_index(level, address));
            space.tables.contains_key(&key)
        };
        if !(1..=3).all(has) {
            refuse(&format!("NoPageTable: {address:#x}"));
        }
        if space.pages.insert(address, mapping).is_some() {
            refuse(&format!("AddressInUse: {address:#x}"));
        }
        self.actions += 1;
    }

    /// Takes a PageTable out of the AddressSpace where it is mapped.
    fn remove_table(&mut self, block: Frame, place: Place) {
        let space = self.space_mut(place);
        let found = space.tables.iter().find(|(_, table)| **table == block);
        let Some((&(level, index), _)) = found else {
            refuse("a PageTable that is mapped nowhere");
        };
        let is_used = if level == 1 {
            let mut pages = space.pages.keys();
            pages.any(|&address| table_index(1, address) == index)
        } else {
            let mut tables = space.tables.keys();
            tables.any(|&(lower, below)| lower + 1 == level && below >> 9 == index)
        };
        assert!(
            !is_used,
            "something is still mapped in the PageTable {block:?} of level {level}"
        );
        space.tables.remove(&(level, index));
    }
}

impl Machine for Fake {
    fn split(&mut self, chunk: Chunk, parts: Parts) {
        let state = self.chunk(chunk);
        if *state != ChunkState::Free {
            refuse(&format!("{chunk:?} is {state:?}"));
        }
        *state = ChunkState::Split(parts);
        self.actions += 1;
    }

    fn join(&mut self, chunk: Chunk) {
        let old = std::mem::replace(self.chunk(chunk), ChunkState::Free);
        match old {
            ChunkState::Free => refuse(&format!("{chunk:?} is free already")),
            ChunkState::CapTable(place) => self.space_mut(place).cap_table = false,
            ChunkState::Split(_) => {
                let used = self.objects.keys().find(|block| block.0 / 4 == chunk.0);
                assert_eq!(used, None, "a block of {chunk:?} is still in use");
            }
        }
        self.actions += 1;
    }

    fn clear(&mut self, block: Frame) {
        self.parts_at(block);
        match self.objects.remove(&block) {
            None | Some(Object::Other) => {}
            Some(Object::Page) => {
                self.bytes.remove(&block);
                // All copies disappear too, also those of borrowers.
                for space in &mut self.spaces {
                    space.pages.retain(|_, page| page.frame != block);
                }
            }
            Some(Object::AddressSpace(place)) => {
                let space = self.space_mut(place);
                space.block = None;
                assert!(
                    space.tables.is_empty(),
                    "something is still mapped in the AddressSpace of {place:?}"
                );
            }
            Some(Object::PageTable(place)) => self.remove_table(block, place),
            Some(Object::BorrowedRoom {
                place,
                range,
                number,
            }) => {
                let pages = &mut self.space_mut(place).pages;
                pages.retain(|_, mapping| match mapping.capability {
                    Capability::First => true,
                    Capability::Copy { range: of, page } => {
                        of != range || room_of(page) != u64::from(number)
                    }
                });
            }
        }
        self.actions += 1;
    }

    fn make_page(&mut self, frame: Frame, contents: Contents) {
        let bytes = match contents {
            Contents::Empty => 0,
            Contents::Archive(page) => {
                assert!(page < self.archive_pages, "the archive ends before {page}");
                Self::archive_bytes(page)
            }
            Contents::CopyOf(source) => match self.bytes.get(&source) {
                Some(&bytes) => bytes,
                None => refuse(&format!("{source:?} is no Page")),
            },
        };
        self.make(frame, Parts::Quarters, Object::Page);
        self.bytes.insert(frame, bytes);
    }

    fn make_cap_table(&mut self, chunk: Chunk, place: Place) {
        let state = self.chunk(chunk);
        if *state != ChunkState::Free {
            refuse(&format!("{chunk:?} is {state:?}"));
        }
        *state = ChunkState::CapTable(place);
        if std::mem::replace(&mut self.space_mut(place).cap_table, true) {
            refuse(&format!("{place:?} has a CapTable already"));
        }
        self.actions += 1;
    }

    fn make_address_space(&mut self, block: Frame, place: Place) {
        self.make(block, Parts::Halves, Object::AddressSpace(place));
        if self.space_mut(place).block.replace(block).is_some() {
            refuse(&format!("{place:?} has an AddressSpace already"));
        }
    }

    fn map_table(&mut self, block: Frame, place: Place, address: u64) {
        self.make(block, Parts::Halves, Object::PageTable(place));
        if address >= ADDRESS_END {
            refuse(&format!("InvalidAddress: {address:#x}"));
        }
        let space = self.space_mut(place);
        if space.block.is_none() {
            refuse(&format!("{place:?} has no AddressSpace"));
        }
        let key = |level| (level, table_index(level, address));
        let mut levels = [3, 2, 1].into_iter();
        match levels.find(|&level| !space.tables.contains_key(&key(level))) {
            Some(level) => space.tables.insert(key(level), block),
            None => refuse("AddressInUse: all three PageTables exist"),
        };
    }

    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access) {
        let mapping = Mapping {
            frame: page,
            access,
            capability: Capability::First,
        };
        self.map(place, address, mapping);
    }

    fn make_borrowed(&mut self, frame: Frame, place: Place, range: u8, number: u8) {
        assert!(range < 32 && number < 5, "no slot for {range}, {number}");
        let room = Object::BorrowedRoom {
            place,
            range,
            number,
        };
        if self.objects.values().any(|&object| object == room) {
            refuse(&format!("SlotInUse: {room:?}"));
        }
        self.make(frame, Parts::Quarters, room);
    }

    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access) {
        let executes = access.bits() & rights::EXTRA != 0;
        assert!(!executes, "programs do not share code");
        let has_room = self.objects.values().any(|&object| match object {
            Object::BorrowedRoom {
                place,
                range,
                number,
            } => (place, range, u64::from(number)) == (to.place, to.range, room_of(to.page)),
            _ => false,
        });
        assert!(has_room, "no room for the capability of {to:?}");
        let mapping = Mapping {
            frame: page,
            access,
            capability: Capability::Copy {
                range: to.range,
                page: to.page,
            },
        };
        self.map(to.place, address, mapping);
    }
}
