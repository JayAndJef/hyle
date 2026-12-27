//! A [`Machine`] on paper, for tests.
//!
//! [`Fake`] keeps what the kernel would know: which chunk is split, what each block has
//! become, and what is mapped where. It panics for everything that the kernel would
//! refuse, and for a block that is used again without having been cleared. Of each Page it
//! keeps the first 8 bytes, so that a test can write in one program and read in another.
//!
//! It is stricter than the kernel in two points. The kernel lets a PageTable or an
//! AddressSpace disappear while something is mapped in it. The root program never needs
//! that, so [`Fake`] panics. The same goes for the CapTable in which the root program keeps
//! the capabilities for a program: they have to be gone first. And a Page of device memory
//! must be unmapped before it disappears.
//!
//! After [`Fake::add_iommu`], the kernel on paper limits what devices reach. This part is
//! stricter too: a DeviceSpace, its PageTables and the table with the copies disappear only
//! after the device has been disconnected.
//!
//! There is device memory only after [`Fake::add_devices`]. Its Pages have no contents here.
//! The functions about them have `device` in their names, and all others are about RAM only.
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
//! for chunk in 1..4 {
//!     fake.split(Chunk(chunk), Parts::Halves);
//! }
//! // The capability for the AddressSpace needs a slot.
//! fake.make_kept_table(Frame(4), place);
//! fake.make_address_space(Frame(6), place);
//! for table in [8, 10, 12] {
//!     fake.map_table(Frame(table), place, 0x1_0000);
//! }
//! fake.make_page(Frame(1), Contents::Empty);
//! fake.map_page(Frame(1), place, 0x1_0000, Access::ReadWrite);
//!
//! assert!(fake.write(place, 0x1_0000, 42));
//! assert_eq!(fake.read(place, 0x1_0000), Some(42));
//! assert_eq!(fake.read(place, 0x1_1000), None);
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::vec;
use std::vec::Vec;

use abi::{UntypedBlock, rights};
use protocol::memory::{
    Access, DEVICE_END, DeviceAccess, MAX_PIECES, PAGE_SIZE, PIECE_PAGES, SHARED_PAGES_PER_TABLE,
};
use protocol::pci;

use crate::machine::{
    Borrowed, Chunk, Contents, DeviceCopy, DeviceNode, DevicePage, Frame, Machine, Parts, Place,
};

/// The first address that the kernel refuses to map.
const ADDRESS_END: u64 = 0x7fff_ffff_f000;

/// The first address that the kernel refuses to map for a device.
const DEVICE_SPACE_END: u64 = 1 << 39;

/// The addresses to which devices write their interrupts. Nothing can be mapped there.
const MESSAGES: core::ops::Range<u64> = 0xfee0_0000..0xfef0_0000;

/// How many devices can be connected at once.
const MAX_CONNECTED: usize = 64;

/// The index behind the last slot that a CapTable of 16 KiB has for a copy.
const COPY_SLOTS: u8 = u8::MAX;

/// What a chunk is at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkState {
    /// Nothing is made from it.
    Free,
    /// It is the CapTable of this program.
    CapTable(Place),
    /// It is the table for the second capabilities of a driver's Pages.
    CopyTable,
    /// It is split.
    Split(Parts),
}

/// What has been made from a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// A Page.
    Page,
    /// The CapTable with what the root program keeps for a program.
    KeptTable(Place),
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
    /// The addresses that a device can reach.
    DeviceSpace,
    /// A PageTable of the DeviceSpace in this block.
    DeviceTable(Frame),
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
        /// The block with the CapTable in which it lies.
        room: Frame,
        /// Which slot there, from 0 on.
        slot: u64,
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

/// An Untyped of device memory.
#[derive(Clone, Copy, Debug)]
struct DeviceUntyped {
    /// Its physical address.
    start: u64,
    /// Its size, as a power of two.
    size: u32,
    /// What has been made from it.
    made: Made,
}

/// What has been made from an Untyped of device memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Made {
    /// Nothing.
    Nothing,
    /// Two halves. This is the number of the lower one.
    Halves(u8),
    /// Pages, with the slots from this one on.
    Pages(DevicePage),
}

/// A Page of device memory.
#[derive(Clone, Copy, Debug)]
struct DeviceSlot {
    /// Its physical address.
    device: u64,
    /// Where it is mapped, and how.
    mapped: Option<(Place, u64, DeviceAccess)>,
}

/// What the kernel knows about one program.
#[derive(Clone, Debug, Default)]
struct Space {
    /// The block with the CapTable in which the root program keeps its capabilities.
    kept_table: Option<Frame>,
    /// The block with its AddressSpace.
    block: Option<Frame>,
    /// Whether it has a CapTable.
    cap_table: bool,
    /// Its PageTables.
    tables: Tables,
    /// Its Pages by address.
    pages: BTreeMap<u64, Mapping>,
    /// Its Pages of device memory by address.
    devices: BTreeMap<u64, DevicePage>,
}

/// A Page at an address of a device.
#[derive(Clone, Copy, Debug)]
struct DeviceMapping {
    /// The Page.
    frame: Frame,
    /// The slot with the capability.
    copy: DeviceCopy,
}

/// What is in a DeviceSpace.
#[derive(Clone, Debug, Default)]
struct DeviceSpace {
    /// Its PageTables by level and by the part of the address that leads to them.
    tables: Tables,
    /// Its Pages by address.
    pages: BTreeMap<u64, DeviceMapping>,
}

/// What the kernel knows about devices, if it uses an IOMMU.
#[derive(Clone, Debug)]
struct Iommu {
    /// The devices that it refuses to limit.
    refused: BTreeSet<pci::Place>,
    /// The DeviceSpaces by their blocks.
    spaces: BTreeMap<Frame, DeviceSpace>,
    /// The devices that are connected, with the block of the DeviceSpace.
    connected: BTreeMap<pci::Place, Frame>,
}

/// The PageTables of one space, by level and by the part of the address that leads to them.
type Tables = BTreeMap<(u32, u64), Frame>;

/// The kernel on paper.
#[derive(Clone, Debug)]
pub struct Fake {
    /// The state of each chunk.
    chunks: Vec<ChunkState>,
    /// What has been made from each block, by its first frame.
    objects: BTreeMap<Frame, Object>,
    /// The first 8 bytes of each Page.
    bytes: BTreeMap<Frame, u64>,
    /// What each program has. There is nothing about one that has never had anything.
    spaces: BTreeMap<Place, Space>,
    /// The Untypeds of device memory.
    device_nodes: BTreeMap<DeviceNode, DeviceUntyped>,
    /// The Pages of device memory.
    device_pages: BTreeMap<DevicePage, DeviceSlot>,
    /// What it knows about devices that it limits.
    iommu: Option<Iommu>,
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

/// What is known about a program that has never had anything.
static NOTHING: Space = Space {
    kept_table: None,
    block: None,
    cap_table: false,
    tables: BTreeMap::new(),
    pages: BTreeMap::new(),
    devices: BTreeMap::new(),
};

/// Returns which room of a borrowed range has the place for a Page, and which one there, as
/// the kernel's CapTables of 8 KiB have 127 places.
fn room_of(page: u8) -> (u64, u64) {
    let page = u64::from(page);
    (page / SHARED_PAGES_PER_TABLE, page % SHARED_PAGES_PER_TABLE)
}

/// Returns `count` slots for Pages of device memory in a row.
fn slots_from(first: DevicePage, count: u16) -> impl Iterator<Item = DevicePage> {
    let end = u64::from(first.index) + u64::from(count);
    assert!(
        u64::from(first.piece) < MAX_PIECES && end <= PIECE_PAGES,
        "there are no {count} slots from {first:?} on"
    );
    (first.index..=u8::MAX)
        .take(usize::from(count))
        .map(move |index| DevicePage { index, ..first })
}

impl Fake {
    /// Makes a computer with this much free RAM, and an archive of this many Pages.
    #[must_use]
    pub fn new(chunks: usize, archive_pages: u32) -> Self {
        Self {
            chunks: vec![ChunkState::Free; chunks],
            objects: BTreeMap::new(),
            bytes: BTreeMap::new(),
            spaces: BTreeMap::new(),
            device_nodes: BTreeMap::new(),
            device_pages: BTreeMap::new(),
            iommu: None,
            archive_pages,
            actions: 0,
        }
    }

    /// Returns the physical address of a frame. All RAM lies in one piece here, from 1 MiB on.
    #[must_use]
    pub const fn address_of(frame: Frame) -> u64 {
        0x10_0000 + frame.0 as u64 * 4096
    }

    /// Adds the device memory of the computer: Untypeds as in the boot information. Their
    /// order is the one in which the kernel puts them into slots.
    ///
    /// # Panics
    /// If the kernel would never give such Untypeds: they are not sorted, overlap, are smaller
    /// than a Page or do not start at a multiple of their size.
    pub fn add_devices(&mut self, devices: &[UntypedBlock]) {
        assert!(self.device_nodes.is_empty(), "there are devices already");
        let mut end = 0;
        for (block, index) in devices.iter().zip(0..) {
            let size = u32::try_from(block.size).unwrap_or(u32::MAX);
            let is_right = (12..=47).contains(&size)
                && block.start >= end
                && block.start.is_multiple_of(1 << size)
                && block.start < DEVICE_END;
            assert!(is_right, "the kernel gives no such Untyped: {block:?}");
            end = block.start + (1 << size);
            let node = DeviceUntyped {
                start: block.start,
                size,
                made: Made::Nothing,
            };
            self.device_nodes.insert(DeviceNode::Boot(index), node);
        }
    }

    /// Adds an IOMMU, which cannot limit these devices.
    ///
    /// # Panics
    /// If there is one already.
    pub fn add_iommu(&mut self, refused: &[pci::Place]) {
        assert!(self.iommu.is_none(), "there is an IOMMU already");
        self.iommu = Some(Iommu {
            refused: refused.iter().copied().collect(),
            spaces: BTreeMap::new(),
            connected: BTreeMap::new(),
        });
    }

    /// Returns all devices that are connected with a DeviceSpace.
    pub fn connected(&self) -> impl Iterator<Item = pci::Place> + '_ {
        let connected = self.iommu.iter().flat_map(|iommu| iommu.connected.keys());
        connected.copied()
    }

    /// Returns every Page that a device reaches, with the address there. Without an IOMMU it
    /// reaches all RAM, and this knows nothing about that.
    pub fn reached(&self, device: pci::Place) -> impl Iterator<Item = (u64, Frame)> + '_ {
        let space = self.iommu.as_ref().and_then(|iommu| {
            let block = iommu.connected.get(&device)?;
            iommu.spaces.get(block)
        });
        let pages = space.into_iter().flat_map(|space| &space.pages);
        pages.map(|(&address, mapping)| (address, mapping.frame))
    }

    /// Returns which Page of a device a program has at this address, by the physical address of
    /// its start, and how it is mapped. `None` means a page fault, or a Page of RAM.
    #[must_use]
    pub fn device_page(&self, place: Place, address: u64) -> Option<(u64, DeviceAccess)> {
        let start = address - address % PAGE_SIZE;
        let page = self.space(place).devices.get(&start)?;
        let slot = self.device_pages.get(page)?;
        Some((slot.device, slot.mapped?.2))
    }

    /// Returns every mapping of device memory: the program, the address there, the physical
    /// address, and how it is mapped. They are sorted by the program and then by the address.
    pub fn device_mappings(&self) -> impl Iterator<Item = (Place, u64, u64, DeviceAccess)> + '_ {
        self.spaces.iter().flat_map(move |(&place, space)| {
            space.devices.keys().filter_map(move |&address| {
                let (device, access) = self.device_page(place, address)?;
                Some((place, address, device, access))
            })
        })
    }

    /// Returns how many pieces of 1 MiB of device memory hold Pages now.
    #[must_use]
    pub fn device_pieces(&self) -> usize {
        let mut pieces: Vec<u8> = self.device_pages.keys().map(|page| page.piece).collect();
        pieces.dedup();
        pieces.len()
    }

    /// Returns how many halves of Untypeds of device memory there are now.
    #[must_use]
    pub fn device_halves(&self) -> usize {
        let nodes = self.device_nodes.keys();
        nodes
            .filter(|node| matches!(node, DeviceNode::Half(_)))
            .count()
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

    /// Returns the places of all programs that can use this Page, with the address and the
    /// access of each mapping.
    pub fn users(&self, frame: Frame) -> impl Iterator<Item = (Place, u64, Access)> + '_ {
        self.spaces.iter().flat_map(move |(&place, space)| {
            let pages = space.pages.iter();
            let pages = pages.filter(move |(_, mapping)| mapping.frame == frame);
            pages.map(move |(&address, mapping)| (place, address, mapping.access))
        })
    }

    /// Returns whether nothing is left of a program: no CapTable, AddressSpace, PageTable or
    /// mapping.
    #[must_use]
    pub fn is_empty(&self, place: Place) -> bool {
        let space = self.space(place);
        let no_map = space.tables.is_empty() && space.pages.is_empty();
        let no_block = space.block.is_none() && space.kept_table.is_none();
        no_map && no_block && !space.cap_table
    }

    /// Returns the places of all programs of which something is left.
    pub fn places(&self) -> impl Iterator<Item = Place> + '_ {
        let places = self.spaces.keys().copied();
        places.filter(|&place| !self.is_empty(place))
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
        self.spaces.get(&place).unwrap_or(&NOTHING)
    }

    /// The same as [`space`](Self::space), to change it.
    fn space_mut(&mut self, place: Place) -> &mut Space {
        self.spaces.entry(place).or_default()
    }

    /// Makes sure that there is a slot for a capability that the root program keeps for this
    /// program.
    fn needs_kept_table(&self, place: Place) {
        if self.space(place).kept_table.is_none() {
            refuse(&format!("EmptySlot: nothing can be kept for {place:?}"));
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
        let is_mapped = match capability {
            Capability::First => {
                let mut pages = self.spaces.values().flat_map(|space| space.pages.values());
                pages.any(|found| found.frame == frame && found.capability == capability)
            }
            // No two of them have the same slot.
            Capability::Copy { .. } => {
                let mut pages = self.spaces.values().flat_map(|space| space.pages.values());
                pages.any(|found| found.capability == capability)
            }
        };
        if is_mapped {
            refuse(&format!("AlreadyMapped: {frame:?} with {capability:?}"));
        }
        self.needs_free_address(place, address);
        self.space_mut(place).pages.insert(address, mapping);
        self.actions += 1;
    }

    /// Makes sure that a Page can be mapped at this address.
    fn needs_free_address(&self, place: Place, address: u64) {
        if address >= ADDRESS_END || !address.is_multiple_of(PAGE_SIZE) {
            refuse(&format!("InvalidAddress: {address:#x}"));
        }
        let space = self.space(place);
        if !has_tables(&space.tables, address) {
            refuse(&format!("NoPageTable: {address:#x}"));
        }
        if space.pages.contains_key(&address) || space.devices.contains_key(&address) {
            refuse(&format!("AddressInUse: {address:#x}"));
        }
    }

    /// Returns an Untyped of device memory from which nothing is made.
    fn free_node(&mut self, node: DeviceNode) -> &mut DeviceUntyped {
        match self.device_nodes.get_mut(&node) {
            None => refuse(&format!("EmptySlot: {node:?}")),
            Some(found) if found.made != Made::Nothing => {
                refuse(&format!("NotEnoughRam: {node:?} is {:?}", found.made))
            }
            Some(found) => found,
        }
    }

    /// Returns what the kernel knows about devices.
    fn iommu(&mut self) -> &mut Iommu {
        match &mut self.iommu {
            Some(iommu) => iommu,
            None => refuse("NoIommu"),
        }
    }

    /// Returns a DeviceSpace, to change it.
    fn device_space(&mut self, block: Frame) -> &mut DeviceSpace {
        match self.iommu().spaces.get_mut(&block) {
            Some(space) => space,
            None => refuse(&format!("WrongKind: {block:?} is no DeviceSpace")),
        }
    }

    /// Makes sure that no device can reach anything through a DeviceSpace.
    fn needs_no_device(&mut self, space: Frame) {
        let mut connected = self.iommu().connected.iter();
        let user = connected.find(|(_, block)| **block == space);
        assert!(
            user.is_none(),
            "{user:?} still reaches what is mapped there"
        );
    }
}

/// Puts a PageTable at the next free level for an address.
fn add_table(tables: &mut Tables, block: Frame, address: u64) {
    let key = |level| (level, table_index(level, address));
    let mut levels = [3, 2, 1].into_iter();
    match levels.find(|&level| !tables.contains_key(&key(level))) {
        Some(level) => tables.insert(key(level), block),
        None => refuse("AddressInUse: all three PageTables exist"),
    };
}

/// Returns whether all three PageTables for an address are there.
fn has_tables(tables: &Tables, address: u64) -> bool {
    let has = |level| tables.contains_key(&(level, table_index(level, address)));
    (1..=3).all(has)
}

/// Takes out a PageTable. `pages` are the addresses where something is mapped.
fn remove_table<'p>(tables: &mut Tables, block: Frame, mut pages: impl Iterator<Item = &'p u64>) {
    let found = tables.iter().find(|(_, table)| **table == block);
    let Some((&(level, index), _)) = found else {
        refuse("a PageTable that is mapped nowhere");
    };
    let is_used = if level == 1 {
        pages.any(|&address| table_index(1, address) == index)
    } else {
        let mut tables = tables.keys();
        tables.any(|&(lower, below)| lower + 1 == level && below >> 9 == index)
    };
    assert!(
        !is_used,
        "something is still mapped in the PageTable {block:?} of level {level}"
    );
    tables.remove(&(level, index));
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
            ChunkState::CopyTable => {
                let spaces = self.iommu().spaces.iter();
                let has_copy = |space: &DeviceSpace| {
                    let mut pages = space.pages.values();
                    pages.any(|mapping| mapping.copy.table == chunk)
                };
                let used = spaces.filter(|(_, space)| has_copy(space));
                let used: Vec<Frame> = used.map(|(block, _)| *block).collect();
                for block in used {
                    self.needs_no_device(block);
                    let pages = &mut self.device_space(block).pages;
                    pages.retain(|_, mapping| mapping.copy.table != chunk);
                }
            }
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
                for space in self.spaces.values_mut() {
                    space.pages.retain(|_, page| page.frame != block);
                }
                let iommu = self.iommu.iter_mut();
                for space in iommu.flat_map(|iommu| iommu.spaces.values_mut()) {
                    space.pages.retain(|_, page| page.frame != block);
                }
            }
            Some(Object::DeviceSpace) => {
                self.needs_no_device(block);
                let space = self.iommu().spaces.remove(&block).unwrap_or_default();
                assert!(
                    space.tables.is_empty(),
                    "something is still mapped in the DeviceSpace {block:?}"
                );
            }
            Some(Object::DeviceTable(space)) => {
                self.needs_no_device(space);
                let space = self.device_space(space);
                remove_table(&mut space.tables, block, space.pages.keys());
            }
            Some(Object::AddressSpace(place)) => {
                let space = self.space_mut(place);
                space.block = None;
                assert!(
                    space.tables.is_empty(),
                    "something is still mapped in the AddressSpace of {place:?}"
                );
            }
            Some(Object::PageTable(place)) => {
                let space = self.space_mut(place);
                let pages = space.pages.keys().chain(space.devices.keys());
                remove_table(&mut space.tables, block, pages);
            }
            Some(Object::KeptTable(place)) => {
                let space = self.space_mut(place);
                space.kept_table = None;
                assert!(
                    space.block.is_none() && !space.cap_table,
                    "the capabilities that are kept for {place:?} are still there"
                );
            }
            Some(Object::BorrowedRoom { place, .. }) => {
                let pages = &mut self.space_mut(place).pages;
                pages.retain(|_, mapping| match mapping.capability {
                    Capability::First => true,
                    Capability::Copy { room, .. } => room != block,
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

    fn device_address(&self, frame: Frame) -> u64 {
        Self::address_of(frame)
    }

    fn make_kept_table(&mut self, block: Frame, place: Place) {
        self.make(block, Parts::Halves, Object::KeptTable(place));
        if self.space_mut(place).kept_table.replace(block).is_some() {
            refuse(&format!("{place:?} has a table for this already"));
        }
    }

    fn move_kept_table(&mut self, from: Place, to: Place) {
        if !self.is_empty(to) {
            refuse(&format!("something is left at {to:?}"));
        }
        self.needs_kept_table(from);
        let space = std::mem::take(self.space_mut(from));
        *self.space_mut(to) = space;
        for object in self.objects.values_mut() {
            match object {
                Object::KeptTable(place)
                | Object::AddressSpace(place)
                | Object::PageTable(place)
                | Object::BorrowedRoom { place, .. }
                    if *place == from =>
                {
                    *place = to;
                }
                _ => {}
            }
        }
        for chunk in &mut self.chunks {
            if *chunk == ChunkState::CapTable(from) {
                *chunk = ChunkState::CapTable(to);
            }
        }
        for slot in self.device_pages.values_mut() {
            if let Some((place, ..)) = &mut slot.mapped
                && *place == from
            {
                *place = to;
            }
        }
        self.actions += 1;
    }

    fn make_cap_table(&mut self, chunk: Chunk, place: Place) {
        self.needs_kept_table(place);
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
        self.needs_kept_table(place);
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
        add_table(&mut space.tables, block, address);
    }

    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access) {
        let mapping = Mapping {
            frame: page,
            access,
            capability: Capability::First,
        };
        self.map(place, address, mapping);
    }

    fn make_borrowed(&mut self, block: Frame, place: Place, range: u8, number: u8) {
        assert!(
            range < 32 && number < 3,
            "no room {number} for range {range}"
        );
        let room = Object::BorrowedRoom {
            place,
            range,
            number,
        };
        if self.objects.values().any(|&object| object == room) {
            refuse(&format!("{room:?} exists already"));
        }
        self.make(block, Parts::Halves, room);
    }

    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access) {
        let executes = access.bits() & rights::EXTRA != 0;
        assert!(!executes, "programs do not share code");
        let (number, slot) = room_of(to.page);
        let has_room = match self.object(to.room) {
            Some(Object::BorrowedRoom {
                place,
                range,
                number: found,
            }) => (place, range, u64::from(found)) == (to.place, to.range, number),
            _ => false,
        };
        assert!(has_room, "no room for the capability of {to:?}");
        let mapping = Mapping {
            frame: page,
            access,
            capability: Capability::Copy {
                room: to.room,
                slot,
            },
        };
        self.map(to.place, address, mapping);
    }

    fn split_device(&mut self, node: DeviceNode, size: u32, lower: u8) {
        assert!(
            lower.is_multiple_of(2) && lower <= 252,
            "there is no slot for half {lower}"
        );
        let old = self.free_node(node);
        assert_eq!(old.size, size + 1, "two halves of {size} bits: {old:?}");
        assert!(size >= 12, "smaller than a Page: {old:?}");
        old.made = Made::Halves(lower);
        let start = old.start;
        for (half, start) in [(lower, start), (lower + 1, start + (1 << size))] {
            let new = DeviceUntyped {
                start,
                size,
                made: Made::Nothing,
            };
            let old = self.device_nodes.insert(DeviceNode::Half(half), new);
            if old.is_some() {
                refuse(&format!("SlotInUse: half {half}"));
            }
        }
        self.actions += 1;
    }

    fn clear_device(&mut self, node: DeviceNode) {
        let Some(found) = self.device_nodes.get_mut(&node) else {
            refuse(&format!("EmptySlot: {node:?}"))
        };
        let size = found.size;
        match std::mem::replace(&mut found.made, Made::Nothing) {
            Made::Nothing => {}
            Made::Halves(lower) => {
                for half in [lower, lower + 1] {
                    let old = self.device_nodes.remove(&DeviceNode::Half(half));
                    let is_unused = old.is_some_and(|old| old.made == Made::Nothing);
                    assert!(is_unused, "half {half} of {node:?} is still in use");
                }
            }
            Made::Pages(first) => {
                let count = u16::try_from((1_u64 << size) / PAGE_SIZE).unwrap_or(u16::MAX);
                for page in slots_from(first, count) {
                    let old = self.device_pages.remove(&page);
                    let is_unused = old.is_some_and(|old| old.mapped.is_none());
                    assert!(is_unused, "{page:?} is still mapped");
                }
            }
        }
        self.actions += 1;
    }

    fn make_device_pages(&mut self, node: DeviceNode, first: DevicePage, count: u16) {
        let found = self.free_node(node);
        let all = (1_u64 << found.size) / PAGE_SIZE;
        assert_eq!(u64::from(count), all, "not all Pages of {found:?}");
        found.made = Made::Pages(first);
        let start = found.start;
        for (page, offset) in slots_from(first, count).zip(0..) {
            let slot = DeviceSlot {
                device: start + offset * PAGE_SIZE,
                mapped: None,
            };
            if self.device_pages.insert(page, slot).is_some() {
                refuse(&format!("SlotInUse: {page:?}"));
            }
        }
        self.actions += 1;
    }

    fn map_device(&mut self, page: DevicePage, place: Place, address: u64, access: DeviceAccess) {
        self.needs_free_address(place, address);
        match self.device_pages.get_mut(&page) {
            None => refuse(&format!("EmptySlot: {page:?}")),
            Some(slot) => {
                if let Some(old) = slot.mapped.replace((place, address, access)) {
                    refuse(&format!("AlreadyMapped: {page:?} is at {old:?}"));
                }
            }
        }
        self.space_mut(place).devices.insert(address, page);
        self.actions += 1;
    }

    fn unmap_device(&mut self, page: DevicePage) {
        let Some(slot) = self.device_pages.get_mut(&page) else {
            refuse(&format!("EmptySlot: {page:?}"))
        };
        // The kernel would do nothing. But the notes are wrong then.
        let Some((place, address, _)) = slot.mapped.take() else {
            refuse(&format!("{page:?} is mapped nowhere"))
        };
        self.space_mut(place).devices.remove(&address);
        self.actions += 1;
    }

    fn has_iommu(&self) -> bool {
        self.iommu.is_some()
    }

    fn can_limit(&self, device: pci::Place) -> bool {
        match &self.iommu {
            Some(iommu) => !iommu.refused.contains(&device),
            None => refuse("NoIommu"),
        }
    }

    fn make_copy_table(&mut self, chunk: Chunk) {
        self.iommu();
        let state = self.chunk(chunk);
        if *state != ChunkState::Free {
            refuse(&format!("{chunk:?} is {state:?}"));
        }
        *state = ChunkState::CopyTable;
        self.actions += 1;
    }

    fn make_device_space(&mut self, block: Frame) {
        self.make(block, Parts::Halves, Object::DeviceSpace);
        self.iommu().spaces.insert(block, DeviceSpace::default());
    }

    fn map_device_table(&mut self, block: Frame, space: Frame, address: u64) {
        self.make(block, Parts::Halves, Object::DeviceTable(space));
        if address >= DEVICE_SPACE_END {
            refuse(&format!("InvalidAddress: {address:#x}"));
        }
        add_table(&mut self.device_space(space).tables, block, address);
    }

    fn connect_device(&mut self, device: pci::Place, space: Frame) {
        self.device_space(space);
        let iommu = self.iommu();
        if iommu.refused.contains(&device) {
            refuse(&format!("InvalidDevice: {device:?}"));
        }
        // The kernel would replace it. But the notes are wrong then.
        let old = iommu.connected.insert(device, space);
        assert_eq!(old, None, "{device:?} is connected already");
        if iommu.connected.len() > MAX_CONNECTED {
            refuse("TooManyDevices");
        }
        self.actions += 1;
    }

    fn disconnect_device(&mut self, device: pci::Place) {
        // The kernel would do nothing. But the notes are wrong then.
        let old = self.iommu().connected.remove(&device);
        assert!(old.is_some(), "{device:?} is not connected");
        self.actions += 1;
    }

    fn map_for_device(&mut self, page: Frame, copy: DeviceCopy, space: Frame, address: u64) {
        if self.object(page) != Some(Object::Page) {
            refuse(&format!("{page:?} is no Page"));
        }
        if *self.chunk(copy.table) != ChunkState::CopyTable || copy.index == COPY_SLOTS {
            refuse(&format!("EmptySlot: there is no slot for {copy:?}"));
        }
        let mut spaces = self.iommu().spaces.values();
        let is_used = |space: &DeviceSpace| space.pages.values().any(|old| old.copy == copy);
        if spaces.any(is_used) {
            refuse(&format!("SlotInUse: {copy:?}"));
        }
        let is_valid = address.is_multiple_of(PAGE_SIZE) && address < DEVICE_SPACE_END;
        if !is_valid || MESSAGES.contains(&address) {
            refuse(&format!("InvalidAddress: {address:#x}"));
        }
        let space = self.device_space(space);
        if !has_tables(&space.tables, address) {
            refuse(&format!("NoPageTable: {address:#x}"));
        }
        let mapping = DeviceMapping { frame: page, copy };
        if space.pages.insert(address, mapping).is_some() {
            refuse(&format!("AddressInUse: {address:#x}"));
        }
        self.actions += 1;
    }
}
