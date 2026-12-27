//! The memory server: ranges, PageTables, shares, limits and page faults.
//!
//! `docs/spec/memory-server.md` specifies what programs see, and `docs/design/root.md`
//! explains how it works. [`Memory`] decides, and a [`Machine`] carries it out.
//!
//! **Every request first checks everything, and only then changes something.** The checks
//! are in the order in which the page lists the errors. After them, nothing can fail. The
//! code after them still returns errors instead of panicking.
//!
//! **How much work a request is.** Each program has at most 128 ranges and 128 shares, and
//! most steps look at each of them once. To find a frame takes at most 37 steps, as
//! [`index`] says. Nothing depends on how many other programs there are. Beyond that:
//!
//! | Request | At most |
//! |---|---|
//! | `map` | 256 frames and 6 PageTables |
//! | `fill` | 64 frames, 64 copies and 6 PageTables |
//! | [`Memory::copy`] | 256 Pages, in which PageTables count, and as many copies |
//! | `share`, `usage`, `describe` | Nothing |
//! | `map_device` | 256 Pages of a device and 6 PageTables. Up to 2 new pieces, for which 53 Untypeds are split and 512 Pages made |
//! | `map_shared` | 3 rooms and 6 PageTables |
//! | `device_pages` | 1 chunk with 4 Pages, twice 4 mappings, and 6 PageTables |
//! | [`Memory::give_device`] | A DeviceSpace with 3 PageTables, and 1 chunk |
//! | `unmap` | The 256 Pages of the request. Up to 128 shares end, with 3 rooms each. Up to 32 borrowed ranges disappear, with 3 rooms, and 256 Pages if their shares have ended before. Up to 64 ranges of device memory disappear, with 766 Pages and 63 pieces, and up to 63 with RAM for a device, with 4 Pages each |
//! | A page fault | 1 frame |
//! | One step of [`Memory::end`] | 256 Pages, or as many shares. Up to 2 pieces of device memory. The first step also takes the device away, with 252 mappings and 12 Pages |
//! | One step of [`Memory::strip`] | As for `end`, without a device |
//! | [`Memory::adopt`] | 80 Pages |
//! | [`Memory::device_is_off`] | 63 chunks |
//!
//! A **room** is a block of 8 KiB for the capabilities of borrowed Pages. It can hold up to
//! 127 mappings, and the kernel removes each of them. So if several programs have borrowed
//! the same 256 Pages through 128 shares, one `unmap` removes about 32,000 mappings.
//!
//! A **piece** is 1 MiB of device memory, as [`devices`] says. When it disappears, the kernel
//! deletes 256 capabilities, and up to 27 pairs of halves are joined.
//!
//! Only [`Memory::add_archive`] takes time by the number of Pages of a program, and only
//! [`Memory::new`] by the size of the RAM.

#[cfg(feature = "fake")]
mod check;
mod devices;
mod index;
mod lent;
mod list;
mod program;
mod ranges;

use abi::UntypedBlock;
use protocol::memory::{
    ARCHIVE_START, Access, Address, Answer, DeviceAccess, DeviceAddress, DeviceRange, Limit,
    MAX_BORROWED, MAX_DEVICE_PAGES, MAX_DEVICE_PAGES_RANGES, MAX_DEVICE_RANGES, MAX_PAGES,
    PAGE_SIZE, PIECE_PAGES, PROGRAM_PAGES, Pages, Place as Target, Range, Request,
    SHARED_PAGES_PER_TABLE, STACK_END, STACK_PAGES, STACK_START, SharedAccess, TABLE_PAGES,
    VERSION,
};
use protocol::programs::{DEVICE_COST, FillRange, MAX_COPY_PAGES, SourceAddress};
use protocol::{Argument, Error, ProgramNumber, pci};

pub use self::index::FrameNote;
pub use self::lent::DriverNote;
pub use self::program::Program;

use self::devices::Devices;
use self::index::{Index, Key, Progress, table_number};
use self::lent::{DEVICE_START, DEVICE_TABLES, Lent, Limits, Released};
use self::program::{Borrow, Core, Pot, SHARES, Share, ShareEntry, ShareNumber, share_of};
use self::ranges::{PackedFrame, ProgramRange, Source, Span, allows};
use crate::chain::{Linked, Links};
use crate::frames::{ChunkNote, FRAMES_PER_CHUNK, Frames, Need, chunk_of, frames_in};
use crate::machine::{Borrowed, Contents, Frame, Machine, PLACES, Parts, Place, places_for};

/// The Pages of the stack.
const STACK: Span = Span::between(STACK_START, STACK_END);

/// How many PageTables the stack needs. Nothing else is close enough to use them too.
const STACK_TABLES: u64 = 3;

/// How many Pages count for a program itself, apart from its stack.
const CORE_PAGES: u64 = PROGRAM_PAGES - STACK_PAGES - STACK_TABLES * TABLE_PAGES;

/// What `Memory::create` takes, besides the stack.
const CORE: Need = Need {
    // The CapTable of the program.
    chunks: 1,
    // Its AddressSpace, and the CapTable with what the root program keeps for it.
    halves: 2,
    // Its Thread and its objects.
    frames: 2,
};

/// The same with the stack.
const NEW: Need = Need {
    chunks: CORE.chunks,
    halves: CORE.halves + STACK_TABLES,
    frames: CORE.frames + STACK_PAGES,
};

const _: () = assert!(
    4 * CORE.chunks + 2 * CORE.halves + CORE.frames == CORE_PAGES,
    "a program has more or less than what counts for it"
);

/// What [`Memory::give_device`] takes if the kernel limits the device.
const FOR_DEVICE: Need = Need {
    // The table for the second capabilities of the Pages.
    chunks: 1,
    // The DeviceSpace, and its PageTables.
    halves: 1 + DEVICE_TABLES as u64,
    frames: 0,
};

const _: () = assert!(
    4 * FOR_DEVICE.chunks + 2 * FOR_DEVICE.halves + FOR_DEVICE.frames == DEVICE_COST,
    "a device has more or less than what counts for it"
);

/// How many Pages the PageTables have that can disappear with up to 256 Pages in a row: two of
/// each level.
const TABLES_OF_A_PART: u64 = 2 * STACK_TABLES * TABLE_PAGES;

/// How many Pages one step of [`Memory::end`] frees at most, with all PageTables and rooms.
pub const PAGES_PER_STEP: u64 = MAX_PAGES;

/// What is copied into a new program: the arguments of
/// [`Request::Fill`](protocol::programs::Request::Fill) without the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    /// The range in the new program.
    pub target: FillRange,
    /// Where the Pages start in the other program. There are as many as in the range.
    pub source: SourceAddress,
    /// What the new program may do with the range.
    pub access: Access,
}

/// What only the module for programs knows.
pub trait Others {
    /// Returns the place of the program with this number, if it runs and `caller` may share
    /// memory with it: if it is a client or a server of `caller`, or created by it.
    fn find(&self, caller: Place, program: u64) -> Option<Place>;

    /// Returns whether all of this device memory lies in one range that `init` has permitted
    /// `caller` to use. No two programs can use the same Page.
    fn may_use(&self, caller: Place, range: DeviceRange) -> bool;
}

/// What happens to a program after a page fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    /// It has got the Page and goes on.
    Continue,
    /// The access was forbidden, or there was no Page left to give. The program has
    /// crashed, and still has to be ended.
    Crashed,
}

/// The two frames of a program whose objects the module for programs makes. They belong
/// to the program from [`Memory::create`] to [`Memory::end`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectFrames {
    /// For its Thread, which has 2,048 or 4,096 bytes.
    pub thread: Frame,
    /// For its Endpoint, Notifications and Replies.
    pub objects: Frame,
}

/// How many entries each part of [`Storage`] must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    /// For [`Storage::chunks`].
    pub chunks: usize,
    /// For [`Storage::frames`].
    pub frames: usize,
    /// For [`Storage::programs`]: one for every 80 Pages in the chunks. Any other number from
    /// 1 to [`PLACES`] works too.
    pub programs: usize,
}

impl Sizes {
    /// Returns the sizes for this many chunks of RAM, or `None` if there can be no numbers
    /// for so many.
    #[must_use]
    pub fn new(chunks: usize) -> Option<Self> {
        let frames = frames_in(chunks)?;
        Some(Self {
            chunks,
            frames: usize::try_from(frames).ok()?,
            programs: places_for(frames.into()),
        })
    }
}

/// The space in which [`Memory`] keeps its notes. What it holds at first does not matter:
/// each type has a value `EMPTY` to fill it with. [`Sizes`] says how much is needed.
///
/// # Examples
/// ```
/// use root::frames::ChunkNote;
/// use protocol::programs::MAX_DEVICE_PROGRAMS;
/// use root::memory::{DriverNote, FrameNote, Memory, Program, Sizes, Storage};
///
/// // 1 MiB of RAM.
/// let sizes = Sizes::new(64).unwrap();
/// let memory = Memory::new(Storage {
///     chunks: &mut vec![ChunkNote::EMPTY; sizes.chunks],
///     frames: &mut vec![FrameNote::EMPTY; sizes.frames],
///     programs: &mut vec![Program::EMPTY; sizes.programs],
///     drivers: &mut [DriverNote::EMPTY; MAX_DEVICE_PROGRAMS],
/// })
/// .map(|memory| memory.free_pages());
/// assert_eq!(memory, Some(256));
/// ```
#[derive(Debug)]
pub struct Storage<'a> {
    /// One for each chunk of RAM.
    pub chunks: &'a mut [ChunkNote],
    /// One for each frame.
    pub frames: &'a mut [FrameNote],
    /// One for each place, so this decides how many programs there can be.
    pub programs: &'a mut [Program],
    /// One for each program that can have RAM for a device. There must be
    /// [`MAX_DEVICE_PROGRAMS`](protocol::programs::MAX_DEVICE_PROGRAMS).
    pub drivers: &'a mut [DriverNote],
}

/// Where a Page of a program is.
#[derive(Clone, Copy, Debug)]
enum Area {
    /// In a range.
    Range(ProgramRange),
    /// In the stack.
    Stack,
    /// In the archive, with this number there.
    Archive(u32),
}

/// Everything that the memory server knows.
#[derive(Debug)]
pub struct Memory<'a> {
    /// Which RAM is free.
    frames: Frames<'a>,
    /// Which frame belongs to which address. The trees are in the notes about the programs.
    index: Index<'a>,
    /// What it knows about each program.
    programs: &'a mut [Program],
    /// How many shares there have been, + 1. So no share has a number below 2^19.
    next_share: u64,
    /// Which device memory is mapped.
    devices: Devices,
    /// Which RAM devices can use.
    lent: Lent<'a>,
}

/// Returns how many blocks of 8 KiB the capabilities for this many borrowed Pages need.
const fn rooms_for(pages: u64) -> u64 {
    pages.div_ceil(SHARED_PAGES_PER_TABLE)
}

/// Returns how many Pages count for them.
const fn room_pages(pages: u64) -> u64 {
    rooms_for(pages) * TABLE_PAGES
}

/// The notes about all programs, as those about shares. The items are numbers of entries.
struct Shares<'t>(&'t mut [Program]);

impl Linked for Shares<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        let entry = ShareEntry::from_number(item)?;
        let program = self.0.get_mut(entry.owner.index())?;
        let share = program.shares.get_mut(entry.index)?.as_mut()?;
        Some(&mut share.links)
    }
}

impl<'a> Memory<'a> {
    /// Starts with all chunks free and no program. Returns `None` if the parts of the
    /// storage do not have the right [`Sizes`].
    #[must_use]
    pub fn new(storage: Storage<'a>) -> Option<Self> {
        let Storage {
            chunks,
            frames,
            programs,
            drivers,
        } = storage;
        let sizes = Sizes::new(chunks.len())?;
        if sizes.frames != frames.len() || !(1..=PLACES).contains(&programs.len()) {
            return None;
        }
        for program in programs.iter_mut() {
            program.reset();
        }
        Some(Self {
            frames: Frames::new(chunks)?,
            index: Index::new(frames),
            programs,
            next_share: 1,
            devices: Devices::new(),
            lent: Lent::new(drivers)?,
        })
    }

    /// Notes which device memory there is: the Untypeds from the boot information, in the same
    /// order. That is sorted by their addresses. This comes before the first program, and only
    /// once. Without it, there is none.
    pub fn add_devices(&mut self, devices: &[UntypedBlock]) {
        self.devices.add(devices);
    }

    /// Returns whether all of this is device memory that the kernel has given to the root
    /// program.
    #[must_use]
    pub fn has_device_memory(&self, range: DeviceRange) -> bool {
        self.devices.has(Span::of_device(range))
    }

    /// Makes the program at a place the driver of a PCI device, so that it can have RAM that the
    /// device can use too. Returns whether the device can reach only this RAM. That is so if the
    /// kernel uses an IOMMU.
    ///
    /// `is_ending` says of the number of a program whether something is left of it. The memory of
    /// a program can be gone before that.
    ///
    /// # Errors
    /// Those from number 4 on that `docs/spec/process-server.md` lists for `give_device`, and
    /// [`Error::Gone`] if there is no program at this place.
    pub fn give_device(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        number: ProgramNumber,
        device: pci::Place,
        is_ending: impl Fn(u64) -> bool,
    ) -> Result<bool, Error> {
        self.program(place).ok_or(Error::Gone)?;
        self.lent.check_new(place, device, is_ending)?;
        if !self.pot(place).ok_or(Error::Gone)?.has_left(DEVICE_COST) {
            return Err(Error::LimitReached);
        }
        let limits = if machine.has_iommu() {
            if !machine.can_limit(device) {
                return Err(Error::NotAllowed);
            }
            if !self.frames.fits(FOR_DEVICE) {
                return Err(Error::OutOfMemory);
            }
            Some(self.limit_device(machine, device)?)
        } else {
            None
        };
        let added = self.lent.add_driver(place, number, device, limits);
        added.ok_or(Error::LimitReached)?;
        self.count(place, |used| used.saturating_add(DEVICE_COST));
        Ok(limits.is_some())
    }

    /// Makes what the kernel needs to limit a device, and connects it. At first, the device
    /// reaches nothing. The caller has checked that there is enough RAM.
    fn limit_device(
        &mut self,
        machine: &mut impl Machine,
        device: pci::Place,
    ) -> Result<Limits, Error> {
        let copies = self.frames.take_chunk().ok_or(Error::OutOfMemory)?;
        machine.make_copy_table(copies);
        let space = self.take(machine, Parts::Halves)?;
        machine.make_device_space(space);
        let mut tables = [space; DEVICE_TABLES];
        for table in &mut tables {
            *table = self.take(machine, Parts::Halves)?;
            machine.map_device_table(*table, space, DEVICE_START);
        }
        machine.connect_device(device, space);
        Ok(Limits {
            space,
            tables,
            copies,
        })
    }

    /// Takes the device from a program that ends, before any of its RAM is free. Returns how much
    /// work that was, counted in Pages, or `None` if there is nothing to do.
    fn end_device(&mut self, machine: &mut impl Machine, place: Place) -> Option<u64> {
        let Released { device, limits } = self.lent.release(place)?;
        self.count(place, |used| used.saturating_sub(DEVICE_COST));
        let Limits {
            space,
            tables,
            copies,
        } = limits?;
        // The order matters: from here on, the device reaches nothing.
        machine.disconnect_device(device);
        // All mappings for the device disappear with the capabilities in there.
        self.frames.give_back_chunk(machine, copies);
        for block in tables.into_iter().rev().chain([space]) {
            machine.clear(block);
            self.frames.give_back(machine, block);
        }
        let mappings = MAX_DEVICE_PAGES_RANGES.saturating_mul(MAX_DEVICE_PAGES);
        Some(DEVICE_COST.saturating_add(mappings))
    }

    /// Returns the device of the program at a place, if it has one.
    #[must_use]
    pub fn device(&self, place: Place) -> Option<pci::Place> {
        self.lent.device(place)
    }

    /// Returns whether [`device_is_off`](Self::device_is_off) knows the program with this number.
    #[must_use]
    pub fn has_driver(&self, number: u64) -> bool {
        self.lent.has(number)
    }

    /// Frees all RAM that the device of a program could use. The caller promises that the device
    /// writes to no RAM any more. Returns how many Pages the program had asked for. If the device
    /// was limited, they are free already, and the answer is 0.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if the program had no device, or if this was called before.
    /// - [`Error::NotAllowed`] if something is left of the program itself.
    pub fn device_is_off(&mut self, machine: &mut impl Machine, number: u64) -> Result<u64, Error> {
        let (chunks, pages) = self.lent.forget(number)?;
        for chunk in chunks.into_iter().flatten() {
            for frame in chunk.frames() {
                self.frames.give_back(machine, frame);
            }
        }
        Ok(pages)
    }

    /// Returns how many Pages count for the program at a place, without others in its pot. It is
    /// 0 if there is none.
    #[must_use]
    pub fn used_pages(&self, place: Place) -> u64 {
        self.program(place).map_or(0, |program| program.used)
    }

    /// Returns how many Pages of RAM belong to nobody.
    #[must_use]
    pub fn free_pages(&self) -> u64 {
        self.frames.free_frames()
    }

    /// Makes the memory of a new program: AddressSpace, CapTable, stack, the CapTable with
    /// what the root program keeps for it, and the frames for its Thread and objects.
    ///
    /// Its whole limit counts for `creator` from now on, until
    /// [`count_less`](Self::count_less). `init` has no creator.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if there is a program at this place.
    /// - [`Error::Gone`] if there is none at the place of the creator, or no such place.
    /// - [`Error::LimitReached`] if the creator has less left of its own limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    pub fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
        creator: Option<Place>,
    ) -> Result<(), Error> {
        if self.program(place).is_some() {
            return Err(Error::AlreadyExists);
        }
        self.programs.get(place.index()).ok_or(Error::Gone)?;
        if let Some(creator) = creator
            && !self.pot(creator).ok_or(Error::Gone)?.has_left(limit.get())
        {
            return Err(Error::LimitReached);
        }
        if !self.frames.fits(NEW) {
            return Err(Error::OutOfMemory);
        }
        if let Some(creator) = creator {
            self.count_given(creator, |given| given.saturating_add(limit.get()));
        }
        let pot = Pot {
            limit: limit.get(),
            used: PROGRAM_PAGES,
            ..Pot::EMPTY
        };
        self.make_program(machine, place, place, pot)
    }

    /// Makes the memory of a new program, as [`create`](Self::create), but in the pot of the
    /// program at `member`.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if there is a program at this place.
    /// - [`Error::Gone`] if there is none at `member`, or no such place.
    /// - [`Error::OutOfMemory`] if the pot has less than 80 Pages left, or if there is not enough
    ///   free RAM.
    pub fn create_here(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        member: Place,
    ) -> Result<(), Error> {
        if self.program(place).is_some() {
            return Err(Error::AlreadyExists);
        }
        self.programs.get(place.index()).ok_or(Error::Gone)?;
        let first = self.program(member).ok_or(Error::Gone)?.first;
        let has_left = self.pot(member).ok_or(Error::Gone)?.has_left(PROGRAM_PAGES);
        if !has_left || !self.frames.fits(NEW) {
            return Err(Error::OutOfMemory);
        }
        if let Some(first) = self.program_mut(first) {
            first.pot.used = first.pot.used.saturating_add(PROGRAM_PAGES);
        }
        self.make_program(machine, place, first, Pot::EMPTY)
    }

    /// Makes what every new program has. The caller has checked that there is enough RAM, and
    /// has counted it for the pot. If the program begins a pot, `pot` is that one, and otherwise
    /// empty.
    fn make_program(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        first: Place,
        pot: Pot,
    ) -> Result<(), Error> {
        let core = Core {
            kept_table: self.take(machine, Parts::Halves)?,
            address_space: self.take(machine, Parts::Halves)?,
            cap_table: self.frames.take_chunk().ok_or(Error::OutOfMemory)?,
            objects: ObjectFrames {
                thread: self.take(machine, Parts::Quarters)?,
                objects: self.take(machine, Parts::Quarters)?,
            },
        };
        machine.make_kept_table(core.kept_table, place);
        machine.make_address_space(core.address_space, place);
        machine.make_cap_table(core.cap_table, place);
        let program = self.programs.get_mut(place.index()).ok_or(Error::Gone)?;
        program.reset();
        program.core = Some(core);
        program.first = first;
        program.pot = pot;
        program.used = CORE_PAGES;
        self.enter_tables(machine, place, STACK)?;
        self.promise(machine, place, STACK)
    }

    /// Returns how many places there are.
    #[must_use]
    pub const fn places(&self) -> usize {
        self.programs.len()
    }

    /// Counts this many Pages less for the programs that `creator` has created. The module
    /// for programs calls this when a program is gone with its family, and when its result
    /// has been asked for.
    pub fn count_less(&mut self, creator: Place, pages: u64) {
        debug_assert!(
            self.program(creator).is_none_or(|own| own.given >= pages),
            "{creator:?} has not given so much"
        );
        self.count_given(creator, |given| given.saturating_sub(pages));
    }

    /// Says that a program of a pot does not count any more. Its memory is gone already, and now
    /// its result is too. The program at `first` is the first one of the pot, and not the one that
    /// is gone.
    pub fn leave_pot(&mut self, first: Place) {
        if let Some(first) = self.program_mut(first) {
            debug_assert!(first.pot.gone > 0, "nobody has gone");
            first.pot.gone = first.pot.gone.saturating_sub(1);
            first.pot.used = first.pot.used.saturating_sub(PROGRAM_PAGES);
        }
    }

    /// Gives a program the archive, which has this many Pages. Only `init` gets it, right
    /// after [`create`](Self::create). The Pages and their PageTables count.
    ///
    /// # Errors
    /// - [`Error::Gone`] if there is no program at this place.
    /// - [`Error::AlreadyExists`] if it has the archive already.
    /// - [`Error::LimitReached`] if the program would exceed its limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    pub fn add_archive(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        pages: u32,
    ) -> Result<(), Error> {
        let span = Span {
            first: ARCHIVE_START / PAGE_SIZE,
            count: u64::from(pages),
        };
        if self.program(place).ok_or(Error::Gone)?.archive_pages > 0 {
            return Err(Error::AlreadyExists);
        }
        self.check_room(place, span, span.count, 0)?;
        self.enter_tables(machine, place, span)?;
        self.promise(machine, place, span)?;
        self.program_mut(place).ok_or(Error::Gone)?.archive_pages = span.count;
        Ok(())
    }

    /// Returns the frames for the Thread and the objects of a program, or `None` if there is
    /// no program at this place.
    #[must_use]
    pub fn object_frames(&self, place: Place) -> Option<ObjectFrames> {
        Some(self.program(place)?.core?.objects)
    }

    /// Makes a range in `target` and copies Pages of `source` into it. The caller has
    /// checked that `target` is a new program and was created by `source`.
    ///
    /// # Errors
    /// Those from number 5 on that `docs/spec/process-server.md` lists for `fill`, and
    /// [`Error::Gone`] if there is no program at one of the places.
    pub fn fill(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        fill: Fill,
    ) -> Result<(), Error> {
        let span = Span::of(fill.target.get());
        let first = fill.source.get() / PAGE_SIZE;
        // Both numbers are below 2^52, so the sum is right for every address.
        let pages = first..first.saturating_add(span.count);
        for page in pages.clone() {
            self.contents(source, page)?;
        }
        let new = ProgramRange {
            span,
            access: fill.access,
            source: Source::Own,
        };
        self.add_own(machine, target, new)?;
        for (from, to) in pages.zip(span.first..span.end()) {
            // An empty Page stays a promise until its first use.
            let contents = self.contents(source, from)?;
            if contents != Contents::Empty {
                self.make(machine, target, to, contents);
            }
        }
        Ok(())
    }

    /// Copies the next Pages of `source` into `target`: its own ranges and its stack, from the
    /// Page with the number `start` on. Returns the number of the Page from which to go on, or
    /// `None` if nothing is left. The caller has checked that `target` is a new program in the same
    /// pot that has got nothing but copies of what comes before.
    ///
    /// One call copies at most [`MAX_COPY_PAGES`], in which the PageTables count. If there is no
    /// room for the next part, it stops there.
    ///
    /// # Errors
    /// Only if it has copied nothing:
    /// - [`Error::Gone`] if there is no program at one of the places.
    /// - [`Error::LimitReached`] if `target` would have too many ranges.
    /// - [`Error::OutOfMemory`] if the pot or the free RAM has no room for the next part.
    pub fn copy(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        start: u64,
    ) -> Result<Option<u64>, Error> {
        self.program(target).ok_or(Error::Gone)?;
        self.program(source).ok_or(Error::Gone)?;
        let (mut next, mut left) = (start, MAX_COPY_PAGES);
        while let Some((span, access)) = self.next_part(source, next) {
            let part = Span {
                first: span.first,
                count: span.count.min(left.saturating_sub(TABLES_OF_A_PART)),
            };
            if part.count == 0 {
                return Ok(Some(next));
            }
            let used = self.used_pages(target);
            if let Some(access) = access {
                let new = ProgramRange {
                    span: part,
                    access,
                    source: Source::Own,
                };
                match self.add_own(machine, target, new) {
                    Ok(()) => {}
                    Err(_) if next > start => return Ok(Some(next)),
                    // The two are the same for the pot, as the page says.
                    Err(Error::LimitReached) if self.has_range_for(target, &new) => {
                        return Err(Error::OutOfMemory);
                    }
                    Err(error) => return Err(error),
                }
            }
            for page in part.first..part.end() {
                // An empty Page stays a promise until its first use.
                if let Ok(contents) = self.contents(source, page)
                    && contents != Contents::Empty
                {
                    self.make(machine, target, page, contents);
                }
            }
            let new = self.used_pages(target).saturating_sub(used);
            left = left.saturating_sub(new.max(part.count));
            next = part.end();
        }
        Ok(None)
    }

    /// Returns the number of the first Page that [`copy`](Self::copy) copies. Every program has at
    /// least a stack.
    #[must_use]
    pub fn first_to_copy(&self, place: Place) -> Option<u64> {
        self.next_part(place, 0).map(|(span, _)| span.first)
    }

    /// Returns the first Pages from this one on that a copy of a program gets, all with the same
    /// access. For the stack, there is none, because every program has one.
    fn next_part(&self, place: Place, start: u64) -> Option<(Span, Option<Access>)> {
        let rest = Span::from_page(start);
        let ranges = self.program(place)?.ranges.as_slice().iter();
        let own = ranges.filter(|range| range.is_own());
        let own = own.filter_map(|range| Some((range.span.common(rest)?, Some(range.access))));
        let stack = STACK.common(rest).map(|span| (span, None));
        own.chain(stack).min_by_key(|(span, _)| span.first)
    }

    /// Returns whether a program can have this range besides its others.
    fn has_range_for(&self, place: Place, new: &ProgramRange) -> bool {
        self.program(place)
            .is_some_and(|own| own.ranges.has_room(new))
    }

    /// Does the next step of emptying a program whose Thread has been destroyed: ends some of its
    /// shares, or frees some of its ranges. Returns whether nothing is left but what every program
    /// has, and what others share with it. Until then, the caller has to call it again.
    ///
    /// The program has no device and not the archive. One step is as large as one of
    /// [`end`](Self::end).
    pub fn strip(&mut self, machine: &mut impl Machine, place: Place) -> bool {
        !matches!(self.end_contents(machine, place), Err(Some(())))
    }

    /// Puts the memory and the objects of the new program at `from` in the place of those of the
    /// program at `place`. Nothing is left at `from`, and it does not count any more.
    ///
    /// Both are in the same pot. [`strip`](Self::strip) has returned `true` for `place`, and its
    /// Thread and its objects have been destroyed. What it has given to others still counts for it,
    /// and what others share with it stays.
    pub fn adopt(&mut self, machine: &mut impl Machine, place: Place, from: Place) -> Option<()> {
        self.free_pages_in(machine, place, STACK);
        self.leave_tables(machine, place, STACK);
        let first = self.program(place)?.first;
        let theirs = self.program(from)?;
        debug_assert_eq!(theirs.first, first, "{from:?} is in another pot");
        debug_assert!(theirs.offered.is_empty() && theirs.given == 0, "{from:?}");
        let core = self.program_mut(place)?.core.take()?;
        self.free_core(machine, core);
        machine.move_kept_table(from, place);

        let indices = [place.index(), from.index()];
        let [own, theirs] = self.programs.get_disjoint_mut(indices).ok()?;
        let before = share_of(own.used).saturating_add(share_of(theirs.used));
        own.core = theirs.core.take();
        own.tree = theirs.tree;
        core::mem::swap(&mut own.ranges, &mut theirs.ranges);
        own.used = theirs.used.saturating_add(own.given);
        let after = share_of(own.used);
        theirs.reset();
        let pot = &mut self.program_mut(first)?.pot;
        pot.used = pot.used.saturating_sub(before).saturating_add(after);
        Some(())
    }

    /// Carries out a request of protocol 1 from the program at `place`.
    ///
    /// # Errors
    /// Those that `docs/spec/memory-server.md` lists for the operation, and [`Error::Gone`]
    /// if there is no program at this place.
    pub fn request(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        request: Request,
        others: &impl Others,
    ) -> Result<Answer, Error> {
        let pot = *self.pot(place).ok_or(Error::Gone)?;
        match request {
            Request::Describe => Ok(Answer::Describe { version: VERSION }),
            Request::Map {
                place: target,
                access,
            } => self.map(machine, place, target, access),
            Request::Unmap { range } => {
                self.unmap(machine, place, Span::of(range))?;
                Ok(Answer::Unmap)
            }
            Request::Share {
                range,
                access,
                program,
            } => {
                let borrower = others.find(place, program);
                self.share(place, Span::of(range), access, borrower)
            }
            Request::MapShared { share, address } => {
                self.map_shared(machine, place, ShareNumber(share), address)
            }
            Request::Usage => Ok(Answer::Usage {
                used: pot.used,
                limit: Limit::new(pot.limit).ok_or(Error::Gone)?,
                given: pot.given,
            }),
            Request::MapDevice {
                device,
                access,
                place: target,
            } => self.map_device(machine, place, (device, access), target, others),
            Request::DevicePages { place: target } => self.device_pages(machine, place, target),
        }
    }

    /// Supplies the Page that a program has tried to use, or says that it may not.
    ///
    /// `address` can be any number. `access` is [`Access::Read`] for a read,
    /// [`Access::ReadWrite`] for a write, and [`Access::ReadExecute`] for an instruction.
    pub fn fault(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        address: u64,
        access: Access,
    ) -> Outcome {
        match self.supply(machine, place, address / PAGE_SIZE, access) {
            Some(()) => Outcome::Continue,
            None => Outcome::Crashed,
        }
    }

    /// Does the next step of ending a program: ends some of its shares, or frees some of its
    /// memory. Returns whether nothing is left of it, which is also so if there is no program
    /// at this place. Until then, the caller has to call it again.
    ///
    /// Before the first step, the caller has destroyed the Thread and the objects with
    /// [`Machine::clear`] on both [`object_frames`](Self::object_frames). This function only
    /// frees those two. Between two steps, other programs can go on as usual.
    ///
    /// One step is at most [`PAGES_PER_STEP`] Pages, or as many shares.
    pub fn end(&mut self, machine: &mut impl Machine, place: Place) -> bool {
        self.end_some(machine, place) != Some(())
    }

    /// Does one step of [`end`](Self::end). Returns `None` if nothing is left.
    ///
    /// Whatever is freed can go only if everything before it in this order is gone: nobody
    /// has mapped a Page that disappears, and no share leads to nothing.
    fn end_some(&mut self, machine: &mut impl Machine, place: Place) -> Option<()> {
        let mut left = match self.end_contents(machine, place) {
            Ok(left) => left,
            Err(result) => return result,
        };
        // 4. What others share with it. It has mapped none of that any more.
        while let Some(entry) = self.program(place)?.offered.first() {
            let Some(rest) = left.checked_sub(1) else {
                return Some(());
            };
            left = rest;
            self.end_share(machine, ShareEntry::from_number(entry)?);
        }
        // 5. The archive, also from its end.
        let pages = self.program(place)?.archive_pages;
        if pages > 0 {
            let count = pages.min(left.saturating_sub(TABLES_OF_A_PART));
            if count == 0 {
                return Some(());
            }
            let rest = pages.saturating_sub(count);
            let part = Span {
                first: (ARCHIVE_START / PAGE_SIZE).saturating_add(rest),
                count,
            };
            let before = self.free_pages();
            self.free_pages_in(machine, place, part);
            self.leave_tables(machine, place, part);
            self.program_mut(place)?.archive_pages = rest;
            left = left.saturating_sub(self.free_pages().saturating_sub(before));
            if rest > 0 {
                return Some(());
            }
        }
        // 6. The rest, all at once.
        if left < PROGRAM_PAGES {
            return Some(());
        }
        self.free_pages_in(machine, place, STACK);
        self.leave_tables(machine, place, STACK);
        let program = self.program_mut(place)?;
        let rest = (program.used, program.given);
        debug_assert_eq!(rest, (CORE_PAGES, 0), "{place:?} still has something");
        let (core, first) = (program.core.take(), program.first);
        program.reset();
        self.lent.end(place);
        // Its result still counts for the pot. If it was the first one, the pot is gone too.
        if let Some(first) = self.program_mut(first) {
            first.pot.gone = first.pot.gone.saturating_add(1);
        }
        self.free_core(machine, core?);
        None
    }

    /// Frees the blocks that every program has. Nothing is mapped in the AddressSpace, and the
    /// Thread and the objects have been destroyed.
    fn free_core(&mut self, machine: &mut impl Machine, core: Core) {
        machine.clear(core.address_space);
        self.frames.give_back(machine, core.address_space);
        self.frames.give_back_chunk(machine, core.cap_table);
        // It holds the capabilities for all others, so it is the last one.
        machine.clear(core.kept_table);
        self.frames.give_back(machine, core.kept_table);
        self.frames.give_back(machine, core.objects.thread);
        self.frames.give_back(machine, core.objects.objects);
    }

    /// Does the first three parts of [`end_some`](Self::end_some): the device, what the program
    /// shares with others, and its ranges.
    ///
    /// Returns how many Pages the same step may still free.
    ///
    /// # Errors
    /// What `end_some` returns if the step ends here.
    fn end_contents(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
    ) -> Result<u64, Option<()>> {
        let mut left = PAGES_PER_STEP;
        // 1. Its device.
        if let Some(work) = self.end_device(machine, place) {
            left = left.saturating_sub(work);
        }
        // 2. What it shares with others.
        for index in 0..SHARES {
            let entry = ShareEntry {
                owner: place,
                index,
            };
            let Some(share) = self.share_at(entry) else {
                continue;
            };
            let mappings = share.mapped.map_or(1, |_| share.span.count);
            // The rooms of the other program disappear with the mappings.
            let cost = mappings.max(room_pages(share.span.count));
            let Some(rest) = left.checked_sub(cost) else {
                return Err(Some(()));
            };
            left = rest;
            self.end_share(machine, entry);
        }
        // 3. Its ranges, from the last Page to the first.
        while let Some(range) = self
            .program(place)
            .and_then(|p| p.ranges.as_slice().last().copied())
        {
            let Some(room) = left.checked_sub(TABLES_OF_A_PART) else {
                return Err(Some(()));
            };
            let before = self.free_pages();
            let count = match range.source {
                Source::Own | Source::Device { .. } => range.span.count.min(room),
                // The whole chunk can become free.
                Source::Lent { .. } if room < u64::from(FRAMES_PER_CHUNK) => return Err(Some(())),
                Source::Lent { .. } => range.span.count,
                // A borrowed range disappears as a whole. So its new Pages, which can be as
                // many as one step may free, go before the PageTables.
                Source::Borrowed(_) if range.span.count > left => return Err(Some(())),
                Source::Borrowed(number) => {
                    let borrow = self.program(place).and_then(|own| own.borrow(number));
                    let is_mapped = borrow.is_some_and(|borrow| borrow.share.is_some());
                    self.free_pages_in(machine, place, range.span);
                    let pages = self.free_pages().saturating_sub(before);
                    let more = pages.saturating_add(room_pages(range.span.count));
                    if more > room {
                        return Err(Some(()));
                    }
                    // All mappings disappear with the rooms, which is work too.
                    left = left.saturating_sub(if is_mapped { range.span.count } else { 0 });
                    range.span.count
                }
            };
            if count == 0 {
                return Err(Some(()));
            }
            let part = Span {
                first: range.span.end().saturating_sub(count),
                count,
            };
            let Some(pieces) = self.remove(machine, place, range, part) else {
                debug_assert!(false, "{range:?} could not be removed");
                return Err(None);
            };
            if range.is_device() {
                // None of these Pages becomes free RAM, but all of them are work.
                let work = pieces.saturating_mul(PIECE_PAGES).saturating_add(count);
                left = left.saturating_sub(work);
            }
            if range.is_lent() {
                left = left.saturating_sub(count);
            }
            left = left.saturating_sub(self.free_pages().saturating_sub(before));
        }
        Ok(left)
    }

    /// Returns what is known about the program at this place, if there is one.
    fn program(&self, place: Place) -> Option<&Program> {
        let program = self.programs.get(place.index())?;
        program.core.is_some().then_some(program)
    }

    /// The same as [`program`](Self::program), to change it.
    fn program_mut(&mut self, place: Place) -> Option<&mut Program> {
        let program = self.programs.get_mut(place.index())?;
        program.core.is_some().then_some(program)
    }

    /// Returns the frame that a program has for a Page or a PageTable.
    fn find(&self, place: Place, key: Key) -> Option<Frame> {
        self.index.find(self.program(place)?.tree, key)
    }

    /// Notes a frame of a program for a Page or a PageTable that has none.
    fn enter(&mut self, place: Place, key: Key, frame: Frame) -> Option<()> {
        let program = self.programs.get_mut(place.index())?;
        self.index.insert(&mut program.tree, key, frame)
    }

    /// Forgets the frame for a Page or a PageTable, and returns it with its last note.
    fn take_out(&mut self, place: Place, key: Key) -> Option<(Frame, FrameNote)> {
        let program = self.programs.get_mut(place.index())?;
        self.index.remove(&mut program.tree, key)
    }

    /// Returns the share at an entry, if there is one.
    fn share_at(&self, entry: ShareEntry) -> Option<Share> {
        *self.program(entry.owner)?.shares.get(entry.index)?
    }

    /// Returns what the pot of a program has.
    fn pot(&self, place: Place) -> Option<&Pot> {
        Some(&self.program(self.program(place)?.first)?.pot)
    }

    /// Changes how many Pages count for a program, and with it for its pot.
    fn count(&mut self, place: Place, change: impl FnOnce(u64) -> u64) {
        let Some(program) = self.program_mut(place) else {
            return;
        };
        let before = share_of(program.used);
        program.used = change(program.used);
        let (after, first) = (share_of(program.used), program.first);
        if let Some(first) = self.program_mut(first) {
            first.pot.used = first.pot.used.saturating_sub(before).saturating_add(after);
        }
    }

    /// Changes how many of the Pages that count for a program do so for others that it has
    /// created, with pots of their own.
    fn count_given(&mut self, place: Place, change: impl FnOnce(u64) -> u64) {
        let Some(program) = self.program_mut(place) else {
            return;
        };
        let before = program.given;
        let after = change(before);
        program.given = after;
        let first = program.first;
        let new = |old: u64| old.saturating_sub(before).saturating_add(after);
        self.count(place, new);
        if let Some(first) = self.program_mut(first) {
            first.pot.given = new(first.pot.given);
        }
    }

    /// Carries out `map`.
    fn map(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        target: Target,
        access: Access,
    ) -> Result<Answer, Error> {
        let range = match target {
            Target::At(range) => range,
            Target::Any(pages) => self.choose(place, pages)?,
        };
        let new = ProgramRange {
            span: Span::of(range),
            access,
            source: Source::Own,
        };
        self.add_own(machine, place, new)?;
        Ok(Answer::Map {
            address: range.address(),
        })
    }

    /// Returns the lowest place for a new range in the part where the server chooses.
    fn choose(&self, place: Place, pages: Pages) -> Result<Range, Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        let span = program.ranges.choose(pages.get());
        span.and_then(|span| Address::new(span.first.saturating_mul(PAGE_SIZE)))
            .and_then(|address| Range::new(address, pages))
            .ok_or(Error::OutOfMemory)
    }

    /// Makes a range of the program's own, for `map` and `fill`.
    fn add_own(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        new: ProgramRange,
    ) -> Result<(), Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        if program.ranges.first_in(new.span).is_some() {
            return Err(Error::AlreadyExists);
        }
        if !program.ranges.has_room(&new) {
            return Err(Error::LimitReached);
        }
        self.check_room(place, new.span, new.span.count, 0)?;
        self.enter_tables(machine, place, new.span)?;
        self.promise(machine, place, new.span)?;
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)
    }

    /// Checks whether a program may have these Pages, and whether there is RAM for them:
    /// for `frames` frames, `rooms` blocks for the capabilities of borrowed Pages, and the
    /// PageTables that are still missing.
    fn check_room(&self, place: Place, span: Span, frames: u64, rooms: u64) -> Result<(), Error> {
        let pot = self.pot(place).ok_or(Error::Gone)?;
        let halves = self.missing_tables(place, span).saturating_add(rooms);
        // A room has the size of a PageTable, and counts like one.
        let more = halves.saturating_mul(TABLE_PAGES).saturating_add(frames);
        if !pot.has_left(more) {
            return Err(Error::LimitReached);
        }
        let need = Need {
            chunks: 0,
            halves,
            frames,
        };
        if self.frames.fits(need) {
            Ok(())
        } else {
            Err(Error::OutOfMemory)
        }
    }

    /// Carries out `unmap`.
    ///
    /// Each turn of the loops looks at one share, or takes away what one range has in common
    /// with the request. So there are at most 128 turns each.
    fn unmap(&mut self, machine: &mut impl Machine, place: Place, span: Span) -> Result<(), Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        if program.ranges.cannot_split(span) {
            return Err(Error::LimitReached);
        }
        for index in 0..SHARES {
            let entry = ShareEntry {
                owner: place,
                index,
            };
            let share = self.share_at(entry);
            if share.is_some_and(|share| share.span.common(span).is_some()) {
                self.end_share(machine, entry);
            }
        }
        while let Some(range) = self.program(place).and_then(|p| p.ranges.first_in(span)) {
            // Nobody can give back only a part of what belongs to somebody else.
            let part = if range.is_own() {
                range.span.common(span)
            } else {
                Some(range.span)
            };
            let removed = part.and_then(|part| self.remove(machine, place, range, part));
            if removed.is_none() {
                debug_assert!(false, "{range:?} could not be removed");
                break;
            }
        }
        Ok(())
    }

    /// Takes away a part of a range with everything in it, and returns how many pieces of
    /// device memory have disappeared. If the range is borrowed, `part` is all of it. If it is
    /// the program's own, the shares of this part have ended before.
    fn remove(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        range: ProgramRange,
        part: Span,
    ) -> Option<u64> {
        let mut pieces = 0;
        match range.source {
            Source::Own => {}
            Source::Borrowed(number) => {
                debug_assert_eq!(part, range.span, "a part of a borrowed range");
                self.give_back_share(machine, place, number);
                self.count(place, |used| {
                    used.saturating_sub(room_pages(range.span.count))
                });
            }
            Source::Device { first, .. } => {
                let offset = part.first.checked_sub(range.span.first)?;
                let pages = Span {
                    first: self.devices.number_of(first)?.checked_add(offset)?,
                    count: part.count,
                };
                pieces = self.devices.unmap(machine, pages);
            }
            Source::Lent { first } => {
                debug_assert_eq!(part, range.span, "a part of a range for a device");
                let chunk = chunk_of(first.get());
                for (frame, _) in chunk.frames().zip(0..part.count) {
                    // If the device is limited, it cannot reach them any more either.
                    machine.clear(frame);
                }
                // Otherwise it can still write to them, and `lent` keeps them.
                if self.lent.remove(place, chunk) {
                    for frame in chunk.frames() {
                        self.frames.give_back(machine, frame);
                    }
                }
                self.count(place, |used| used.saturating_sub(part.count));
            }
        }
        // These Pages are not in the tree if they belong to a device or are lent to one, so this
        // does nothing for them.
        self.free_pages_in(machine, place, part);
        self.leave_tables(machine, place, part);
        self.program_mut(place)?.ranges.remove(part)?;
        Some(pieces)
    }

    /// Carries out `map_device`. `device` is the physical address, and what is there.
    fn map_device(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        (device, access): (DeviceAddress, DeviceAccess),
        target: Target,
        others: &impl Others,
    ) -> Result<Answer, Error> {
        let count = match target {
            Target::At(range) => range.pages(),
            Target::Any(count) => count,
        };
        // No permission reaches beyond the last address that a computer can have.
        let device = DeviceRange::new(device, count.get()).ok_or(Error::NotAllowed)?;
        let pages = Span::of_device(device);
        if !others.may_use(place, device) || !self.devices.has(pages) {
            return Err(Error::NotAllowed);
        }
        // Nobody else may use them, so this program has mapped them.
        if self.devices.is_mapped(pages) {
            return Err(Error::AlreadyExists);
        }
        let range = match target {
            Target::At(range) => range,
            Target::Any(count) => self.choose(place, count)?,
        };
        let span = Span::of(range);
        let ranges = &self.program(place).ok_or(Error::Gone)?.ranges;
        if ranges.first_in(span).is_some() {
            return Err(Error::AlreadyExists);
        }
        let of_devices = ranges.as_slice().iter().filter(|range| range.is_device());
        let has_most = u64::try_from(of_devices.count()).is_ok_and(|n| n >= MAX_DEVICE_RANGES);
        if ranges.is_full() || has_most || !self.devices.has_room(pages) {
            return Err(Error::LimitReached);
        }
        self.check_room(place, span, 0, 0)?;

        self.enter_tables(machine, place, span)?;
        let first = self.devices.map(machine, pages, place, span.first, access);
        let new = ProgramRange {
            span,
            access: Access::ReadWrite,
            source: Source::Device {
                first: first.ok_or(Error::LimitReached)?,
                access,
            },
        };
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)?;
        Ok(Answer::MapDevice {
            address: range.address(),
        })
    }

    /// Carries out `device_pages`. Each range gets a chunk of its own, so that its Pages lie next
    /// to each other. What it does not need of the chunk stays empty.
    fn device_pages(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        target: Target,
    ) -> Result<Answer, Error> {
        let has_most = match self.lent.check(place) {
            Ok(()) => false,
            Err(Error::LimitReached) => true,
            Err(error) => return Err(error),
        };
        let range = match target {
            Target::At(range) => range,
            Target::Any(count) => self.choose(place, count)?,
        };
        let span = Span::of(range);
        let program = self.program(place).ok_or(Error::Gone)?;
        if program.ranges.first_in(span).is_some() {
            return Err(Error::AlreadyExists);
        }
        let tables = self.missing_tables(place, span);
        let more = tables
            .saturating_mul(TABLE_PAGES)
            .saturating_add(span.count);
        let has_left = self.pot(place).is_some_and(|pot| pot.has_left(more));
        if has_most || program.ranges.is_full() || !has_left {
            return Err(Error::LimitReached);
        }
        let need = Need {
            chunks: 1,
            halves: tables,
            frames: 0,
        };
        if !self.frames.fits(need) || span.count > u64::from(FRAMES_PER_CHUNK) {
            return Err(Error::OutOfMemory);
        }

        let chunk = self.frames.take_quarters(machine);
        let chunk = chunk.ok_or(Error::OutOfMemory)?;
        let number = self.lent.add(place, chunk, span.count);
        let number = number.ok_or(Error::LimitReached)?;
        let limits = self.lent.limits(place);
        self.enter_tables(machine, place, span)?;
        for ((frame, page), index) in chunk.frames().zip(span.first..span.end()).zip(0..) {
            machine.make_page(frame, Contents::Empty);
            let address = page.saturating_mul(PAGE_SIZE);
            machine.map_page(frame, place, address, Access::ReadWrite);
            if let Some(limits) = limits {
                let there = limits.place(number, index).ok_or(Error::LimitReached)?;
                machine.map_for_device(frame, there.copy, limits.space, there.address);
            }
        }
        self.count(place, |used| used.saturating_add(span.count));
        let first = chunk.first_frame();
        let device = match limits {
            Some(limits) => limits.place(number, 0).map(|there| there.address),
            None => Some(machine.device_address(first)),
        };
        let new = ProgramRange {
            span,
            access: Access::ReadWrite,
            source: Source::Lent {
                first: PackedFrame::new(first),
            },
        };
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)?;
        Ok(Answer::DevicePages {
            address: range.address(),
            device: device
                .and_then(DeviceAddress::new)
                .ok_or(Error::OutOfMemory)?,
        })
    }

    /// Carries out `share`. `borrower` is the other program, if the caller may share with it.
    fn share(
        &mut self,
        place: Place,
        span: Span,
        access: SharedAccess,
        borrower: Option<Place>,
    ) -> Result<Answer, Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        // Several ranges next to each other can hold the Pages. Each turn moves on by one.
        let mut is_allowed = true;
        let mut page = span.first;
        while page < span.end() {
            let range = program.ranges.find(page).ok_or(Error::NotFound)?;
            if !range.is_own() {
                return Err(Error::NotFound);
            }
            is_allowed &= allows(range.access, access.into());
            page = range.span.end();
        }
        if !is_allowed {
            return Err(Error::NotAllowed);
        }
        // A program is neither a client nor a server of itself.
        let borrower = borrower
            .filter(|&borrower| borrower != place && self.program(borrower).is_some())
            .ok_or(Error::NotFound)?;
        let index = program.shares.iter().position(Option::is_none);
        let index = index.ok_or(Error::LimitReached)?;
        let entry = ShareEntry {
            owner: place,
            index,
        };
        let number = ShareNumber::new(entry, self.next_share).ok_or(Error::LimitReached)?;
        let item = entry.number().ok_or(Error::LimitReached)?;
        self.next_share = self.next_share.saturating_add(1);
        let share = Share {
            number,
            span,
            access,
            borrower,
            mapped: None,
            links: Links::NONE,
        };
        let mut offered = self.program(borrower).ok_or(Error::NotFound)?.offered;
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        *program.shares.get_mut(index).ok_or(Error::LimitReached)? = Some(share);
        offered.push(&mut Shares(self.programs), item);
        self.program_mut(borrower).ok_or(Error::NotFound)?.offered = offered;
        Ok(Answer::Share { share: number.0 })
    }

    /// Carries out `map_shared`.
    fn map_shared(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        number: ShareNumber,
        address: Option<Address>,
    ) -> Result<Answer, Error> {
        let entry = number.entry().ok_or(Error::NotFound)?;
        let share = self
            .share_at(entry)
            .filter(|share| share.number == number && share.borrower == place)
            .ok_or(Error::NotFound)?;
        let count = share.span.count;
        let pages = Pages::new(count).ok_or(Error::NotFound)?;
        let too_high = Error::InvalidArgument(Argument::Word2);
        let wanted = match address {
            Some(address) => Some(Range::new(address, pages).ok_or(too_high)?),
            None => None,
        };
        if share.mapped.is_some() {
            return Err(Error::AlreadyExists);
        }
        let range = match wanted {
            Some(range) => range,
            None => self.choose(place, pages)?,
        };
        let span = Span::of(range);
        let program = self.program(place).ok_or(Error::Gone)?;
        if program.ranges.first_in(span).is_some() {
            return Err(Error::AlreadyExists);
        }
        // Without a free entry, the program has borrowed 32 ranges.
        let free = program.borrowed.iter().position(Option::is_none);
        let index = free
            .and_then(|index| u8::try_from(index).ok())
            .filter(|&index| u64::from(index) < MAX_BORROWED)
            .ok_or(Error::LimitReached)?;
        let new = ProgramRange {
            span,
            access: share.access.into(),
            source: Source::Borrowed(index),
        };
        if !program.ranges.has_room(&new) {
            return Err(Error::LimitReached);
        }
        self.check_room(place, span, 0, rooms_for(count))?;

        let mut borrow = Borrow::new(number);
        for (number, room) in (0..rooms_for(count)).zip(&mut borrow.rooms) {
            let block = self.take(machine, Parts::Halves)?;
            let number = u8::try_from(number).map_err(|_| Error::OutOfMemory)?;
            machine.make_borrowed(block, place, index, number);
            *room = Some(block);
        }
        self.enter_tables(machine, place, span)?;
        self.count(place, |used| used.saturating_add(room_pages(count)));
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)?;
        if let Some(entry) = program.borrowed.get_mut(usize::from(index)) {
            *entry = Some(borrow);
        }
        let owner = self.program_mut(entry.owner).ok_or(Error::NotFound)?;
        let noted = owner.share_mut(entry.index, number);
        noted.ok_or(Error::NotFound)?.mapped = Some(index);
        Ok(Answer::MapShared {
            range,
            access: share.access,
        })
    }

    /// Ends the share at an entry. The other program keeps its range, but the Pages are gone
    /// from it. Destroys at most 3 rooms.
    fn end_share(&mut self, machine: &mut impl Machine, entry: ShareEntry) {
        let Some((share, item)) = self.share_at(entry).zip(entry.number()) else {
            return;
        };
        if let Some(borrower) = self.programs.get(share.borrower.index()) {
            let mut offered = borrower.offered;
            offered.remove(&mut Shares(self.programs), item);
            if let Some(borrower) = self.program_mut(share.borrower) {
                borrower.offered = offered;
            }
        }
        let owner = self.program_mut(entry.owner);
        if let Some(old) = owner.and_then(|owner| owner.shares.get_mut(entry.index)) {
            *old = None;
        }
        if let Some(number) = share.mapped {
            self.free_rooms(machine, share.borrower, number);
        }
    }

    /// Takes away the capabilities of a borrowed range, and with them every mapping of a
    /// Page of the other program. What is left is a range whose share has ended.
    fn free_rooms(&mut self, machine: &mut impl Machine, place: Place, number: u8) {
        let Some(borrow) = self
            .program_mut(place)
            .and_then(|program| program.borrow_mut(number))
        else {
            debug_assert!(false, "{place:?} has not borrowed {number}");
            return;
        };
        borrow.share = None;
        let rooms = core::mem::take(&mut borrow.rooms);
        for room in rooms.into_iter().flatten() {
            machine.clear(room);
            self.frames.give_back(machine, room);
        }
    }

    /// Forgets a borrowed range. If its share still exists, it can be mapped again.
    fn give_back_share(&mut self, machine: &mut impl Machine, place: Place, number: u8) {
        let share = self
            .program(place)
            .and_then(|program| program.borrow(number)?.share);
        if let Some(share) = share {
            self.free_rooms(machine, place, number);
            if let Some(entry) = share.entry()
                && let Some(owner) = self.program_mut(entry.owner)
                && let Some(share) = owner.share_mut(entry.index, share)
            {
                share.mapped = None;
            }
        }
        let program = self.program_mut(place);
        if let Some(entry) =
            program.and_then(|program| program.borrowed.get_mut(usize::from(number)))
        {
            *entry = None;
        }
    }

    /// Returns where a Page of a program is, or `None` if the program has none there.
    fn area(&self, place: Place, page: u64) -> Option<Area> {
        let program = self.program(place)?;
        let archive = Span {
            first: ARCHIVE_START / PAGE_SIZE,
            count: program.archive_pages,
        };
        if STACK.contains(page) {
            Some(Area::Stack)
        } else if archive.contains(page) {
            let number = page.checked_sub(archive.first)?;
            Some(Area::Archive(u32::try_from(number).ok()?))
        } else {
            program.ranges.find(page).map(Area::Range)
        }
    }

    /// Returns with what a Page must be filled to be a copy of this one.
    ///
    /// Fails with [`Error::NotFound`] if the program has no such Page, if another one shares or
    /// has shared it, or if it belongs to a device or is lent to one.
    fn contents(&self, place: Place, page: u64) -> Result<Contents, Error> {
        let area = self.area(place, page).ok_or(Error::NotFound)?;
        // What the Page holds if it has never been used.
        let unused = match area {
            Area::Range(range) if !range.is_own() => return Err(Error::NotFound),
            Area::Range(_) | Area::Stack => Contents::Empty,
            Area::Archive(number) => Contents::Archive(number),
        };
        let frame = self.find(place, Key::new(0, page));
        let frame = frame.ok_or(Error::NotFound)?;
        let note = self.index.note(frame).ok_or(Error::NotFound)?;
        Ok(match note.progress {
            Progress::Promised => unused,
            Progress::Made | Progress::Mapped => Contents::CopyOf(frame),
        })
    }

    /// Returns the frame of the Page at an address of a program, if there is a Page already.
    /// Borrowed ones do not count.
    #[must_use]
    pub fn page(&self, place: Place, address: u64) -> Option<Frame> {
        match self.contents(place, address / PAGE_SIZE) {
            Ok(Contents::CopyOf(frame)) => Some(frame),
            _ => None,
        }
    }

    /// Lets a program use a Page. Returns `None` if it may not.
    fn supply(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        page: u64,
        wanted: Access,
    ) -> Option<()> {
        let area = self.area(place, page)?;
        let is_there = matches!(area, Area::Range(range) if range.is_device() || range.is_lent());
        let (access, contents, borrowed) = match area {
            Area::Stack => (Access::ReadWrite, Contents::Empty, None),
            Area::Archive(number) => (Access::Read, Contents::Archive(number), None),
            Area::Range(range) => {
                let borrowed = range.borrowed().map(|number| (range.span, number));
                (range.access, Contents::Empty, borrowed)
            }
        };
        if !allows(access, wanted) {
            return None;
        }
        if is_there {
            // It has been mapped with its range, so there is nothing to do.
            return Some(());
        }
        if let Some((span, number)) = borrowed {
            let offset = page.checked_sub(span.first)?;
            let borrow = self.program(place)?.borrow(number)?;
            if let Some(share) = borrow.share {
                let offset = u8::try_from(offset).ok()?;
                let to = Borrowed {
                    place,
                    room: borrow.room(offset)?,
                    range: number,
                    page: offset,
                };
                return self.supply_borrowed(machine, share, to, page, access);
            }
            if self.find(place, Key::new(0, page)).is_none() {
                self.replace(machine, place, page, wanted)?;
            }
        }
        let frame = self.make(machine, place, page, contents)?;
        let note = self.index.note_mut(frame)?;
        // If the program has it already, there is nothing to do.
        if note.progress != Progress::Mapped {
            note.progress = Progress::Mapped;
            machine.map_page(frame, place, page.saturating_mul(PAGE_SIZE), access);
        }
        Some(())
    }

    /// Lets a program use a Page that another one shares with it. `page` is where the
    /// program wants it.
    fn supply_borrowed(
        &mut self,
        machine: &mut impl Machine,
        share: ShareNumber,
        to: Borrowed,
        page: u64,
        access: Access,
    ) -> Option<()> {
        if self.program(to.place)?.borrow(to.range)?.is_mapped(to.page) {
            return Some(());
        }
        let entry = share.entry()?;
        let share = self.program(entry.owner)?.share(entry.index, share)?;
        let theirs = share.span.first.checked_add(u64::from(to.page))?;
        let frame = self.make(machine, entry.owner, theirs, Contents::Empty)?;
        machine.map_borrowed(frame, to, page.saturating_mul(PAGE_SIZE), access);
        let borrow = self.program_mut(to.place)?.borrow_mut(to.range)?;
        borrow.set_mapped(to.page);
        Some(())
    }

    /// Promises a new Page in place of one whose share has ended. Returns `None` if this is
    /// no write, or if the limit or the free RAM does not allow another Page.
    fn replace(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        page: u64,
        wanted: Access,
    ) -> Option<()> {
        if wanted != Access::ReadWrite || !self.pot(place)?.has_left(1) {
            return None;
        }
        let span = Span {
            first: page,
            count: 1,
        };
        self.promise(machine, place, span).ok()
    }

    /// Returns the frame of a Page that belongs to the program itself, and makes it a Page
    /// if it is only a promise.
    fn make(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        page: u64,
        contents: Contents,
    ) -> Option<Frame> {
        let frame = self.find(place, Key::new(0, page))?;
        let note = self.index.note_mut(frame)?;
        if note.progress == Progress::Promised {
            note.progress = Progress::Made;
            machine.make_page(frame, contents);
        }
        Some(frame)
    }

    /// Takes a block that [`Frames::fits`] has found before.
    fn take(&mut self, machine: &mut impl Machine, parts: Parts) -> Result<Frame, Error> {
        self.frames.take(machine, parts).ok_or(Error::OutOfMemory)
    }

    /// Sets a frame aside for each of these Pages, and counts them.
    fn promise(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        span: Span,
    ) -> Result<(), Error> {
        for page in span.first..span.end() {
            let frame = self.take(machine, Parts::Quarters)?;
            let key = Key::new(0, page);
            self.enter(place, key, frame).ok_or(Error::OutOfMemory)?;
            self.count(place, |used| used.saturating_add(1));
        }
        Ok(())
    }

    /// Frees the frames of these Pages, and counts them no more. A borrowed range has them
    /// only for Pages that have been [replaced](Self::replace).
    fn free_pages_in(&mut self, machine: &mut impl Machine, place: Place, span: Span) {
        for page in span.first..span.end() {
            let Some((frame, note)) = self.take_out(place, Key::new(0, page)) else {
                continue;
            };
            if note.progress != Progress::Promised {
                machine.clear(frame);
            }
            self.frames.give_back(machine, frame);
            self.count(place, |used| used.saturating_sub(1));
        }
    }

    /// Returns how many PageTables these Pages need that the program does not have.
    fn missing_tables(&self, place: Place, span: Span) -> u64 {
        let mut missing = 0;
        for level in 1..=3 {
            for table in tables_of(span, level) {
                let key = Key::new(level, table.first);
                if self.find(place, key).is_none() {
                    missing += 1;
                }
            }
        }
        missing
    }

    /// Notes in the PageTables that these Pages are there, and makes and counts those that
    /// are missing.
    fn enter_tables(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        span: Span,
    ) -> Result<(), Error> {
        for part in tables_of(span, 1) {
            // The kernel fills the highest level first. A new PageTable is one more thing in
            // the one above it.
            for level in [3, 2, 1] {
                let key = Key::new(level, part.first);
                if self.find(place, key).is_some() {
                    continue;
                }
                let table = self.take(machine, Parts::Halves)?;
                let address = part.first.saturating_mul(PAGE_SIZE);
                machine.map_table(table, place, address);
                self.enter(place, key, table).ok_or(Error::OutOfMemory)?;
                self.count(place, |used| used.saturating_add(TABLE_PAGES));
                if level < 3 {
                    let above = Key::new(level + 1, part.first);
                    self.change_contents(place, above, |n| n.saturating_add(1));
                }
            }
            let count = u16::try_from(part.count).map_err(|_| Error::OutOfMemory)?;
            self.change_contents(place, Key::new(1, part.first), |n| n.saturating_add(count));
        }
        Ok(())
    }

    /// Notes in the PageTables that these Pages are gone, and takes away those that are
    /// empty now. Nothing is mapped at these Pages any more.
    fn leave_tables(&mut self, machine: &mut impl Machine, place: Place, span: Span) {
        for part in tables_of(span, 1) {
            let mut gone = u16::try_from(part.count).unwrap_or(u16::MAX);
            for level in [1, 2, 3] {
                let key = Key::new(level, part.first);
                let left = self.change_contents(place, key, |n| n.saturating_sub(gone));
                if left != Some(0) {
                    break;
                }
                if let Some((table, _)) = self.take_out(place, key) {
                    machine.clear(table);
                    self.frames.give_back(machine, table);
                    self.count(place, |used| used.saturating_sub(TABLE_PAGES));
                }
                gone = 1;
            }
        }
    }

    /// Changes how much is in a PageTable, and returns the new number. Returns `None` if
    /// there is no such PageTable.
    fn change_contents(
        &mut self,
        place: Place,
        key: Key,
        change: impl FnOnce(u16) -> u16,
    ) -> Option<u16> {
        let frame = self.find(place, key)?;
        let note = self.index.note_mut(frame)?;
        note.contents = change(note.contents);
        Some(note.contents)
    }
}

/// Splits Pages into parts, one for each PageTable of this level that they need.
fn tables_of(span: Span, level: u32) -> impl Iterator<Item = Span> {
    let last = span.end().saturating_sub(1);
    let numbers = if span.count == 0 {
        0..0
    } else {
        table_number(level, span.first)..table_number(level, last).saturating_add(1)
    };
    let size = 1 << (9 * level);
    numbers.filter_map(move |number| {
        let table = Span {
            first: number * size,
            count: size,
        };
        table.common(span)
    })
}
