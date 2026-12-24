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
//! most steps look at each of them once. To find a frame can take as many steps as [`index`]
//! says. Beyond that:
//!
//! | Request | At most |
//! |---|---|
//! | `map` | 256 frames and 6 PageTables |
//! | `fill` | 64 frames, 64 copies and 6 PageTables |
//! | `share`, `usage`, `describe` | Nothing |
//! | `map_shared` | 5 frames and 6 PageTables |
//! | `unmap` | The 256 Pages of the request. Up to 128 shares end, with 5 frames each. Up to 32 borrowed ranges disappear, with 5 frames, and 256 Pages if their shares have ended before |
//! | A page fault | 1 frame |
//!
//! A frame can hold up to 63 mappings, and the kernel removes each of them. So if several
//! programs have borrowed the same 256 Pages through 128 shares, one `unmap` removes about
//! 32,000 mappings.
//!
//! Only [`Memory::end`] and [`Memory::add_archive`] take time by the number of Pages of a
//! program, and only [`Memory::new`] by the size of the RAM.

#[cfg(feature = "fake")]
mod check;
mod index;
mod list;
mod program;
mod ranges;

use protocol::memory::{
    ARCHIVE_START, Access, Address, Answer, Limit, MAX_BORROWED, PAGE_SIZE, PROGRAM_PAGES, Pages,
    Place as Target, Range, Request, SHARED_PAGES_PER_PAGE, STACK_END, STACK_PAGES, STACK_START,
    SharedAccess, TABLE_PAGES, VERSION,
};
use protocol::programs::{FillRange, SourceAddress};
use protocol::{Argument, Error};

pub use self::index::{Bucket, FrameNote};
pub use self::program::Program;

use self::index::{Index, Key, Progress, table_number};
use self::program::{Borrow, Core, Share, ShareNumber};
use self::ranges::{ProgramRange, Span, allows};
use crate::frames::{ChunkNote, FRAMES_PER_CHUNK, Frames, Need};
use crate::machine::{Borrowed, Contents, Frame, Machine, PLACES, Parts, Place};

/// The Pages of the stack.
const STACK: Span = Span::between(STACK_START, STACK_END);

/// How many PageTables the stack needs. Nothing else is close enough to use them too.
const STACK_TABLES: u64 = 3;

/// How many Pages count for a program itself, apart from its stack.
const CORE_PAGES: u64 = PROGRAM_PAGES - STACK_PAGES - STACK_TABLES * TABLE_PAGES;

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
    /// For [`Storage::buckets`].
    pub buckets: usize,
    /// For [`Storage::programs`].
    pub programs: usize,
}

impl Sizes {
    /// Returns the sizes for this many chunks of RAM, or `None` if there can be no numbers
    /// for so many.
    #[must_use]
    pub fn new(chunks: usize) -> Option<Self> {
        // The same limit as in `Frames::new`.
        let frames = u32::try_from(chunks).ok()?.checked_mul(FRAMES_PER_CHUNK)?;
        let frames = usize::try_from(frames).ok()?;
        Some(Self {
            chunks,
            frames,
            buckets: frames,
            programs: PLACES,
        })
    }
}

/// The space in which [`Memory`] keeps its notes. What it holds at first does not matter:
/// each type has a value `EMPTY` to fill it with. [`Sizes`] says how much is needed.
///
/// # Examples
/// ```
/// use root::frames::ChunkNote;
/// use root::memory::{Bucket, FrameNote, Memory, Program, Sizes, Storage};
///
/// // 1 MiB of RAM.
/// let sizes = Sizes::new(64).unwrap();
/// let memory = Memory::new(Storage {
///     chunks: &mut vec![ChunkNote::EMPTY; sizes.chunks],
///     frames: &mut vec![FrameNote::EMPTY; sizes.frames],
///     buckets: &mut vec![Bucket::EMPTY; sizes.buckets],
///     programs: &mut vec![Program::EMPTY; sizes.programs],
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
    /// One for each frame too.
    pub buckets: &'a mut [Bucket],
    /// One for each place.
    pub programs: &'a mut [Program],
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
    /// Which frame belongs to which address.
    index: Index<'a>,
    /// What it knows about each program.
    programs: &'a mut [Program],
    /// How many shares there have been, + 1. So no share has a number below 128.
    next_share: u64,
}

/// Returns how many frames the capabilities for this many borrowed Pages need.
const fn rooms_for(pages: u64) -> u64 {
    pages.div_ceil(SHARED_PAGES_PER_PAGE)
}

impl<'a> Memory<'a> {
    /// Starts with all chunks free and no program. Returns `None` if the parts of the
    /// storage do not have the right [`Sizes`].
    #[must_use]
    pub fn new(storage: Storage<'a>) -> Option<Self> {
        let Storage {
            chunks,
            frames,
            buckets,
            programs,
        } = storage;
        let sizes = Sizes {
            chunks: chunks.len(),
            frames: frames.len(),
            buckets: buckets.len(),
            programs: programs.len(),
        };
        if Sizes::new(chunks.len()) != Some(sizes) {
            return None;
        }
        for program in programs.iter_mut() {
            program.reset();
        }
        Some(Self {
            frames: Frames::new(chunks)?,
            index: Index::new(frames, buckets),
            programs,
            next_share: 1,
        })
    }

    /// Returns how many Pages of RAM belong to nobody.
    #[must_use]
    pub fn free_pages(&self) -> u64 {
        self.frames.free_frames()
    }

    /// Makes the memory of a new program: AddressSpace, CapTable, stack, and the frames for
    /// its Thread and objects.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if there is a program at this place.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    pub fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
    ) -> Result<(), Error> {
        if self.program(place).is_some() {
            return Err(Error::AlreadyExists);
        }
        let need = Need {
            chunks: 1,
            halves: STACK_TABLES + 1,
            frames: STACK_PAGES + 2,
        };
        if !self.frames.fits(need) {
            return Err(Error::OutOfMemory);
        }
        let core = Core {
            address_space: self.take(machine, Parts::Halves)?,
            cap_table: self.frames.take_chunk().ok_or(Error::OutOfMemory)?,
            objects: ObjectFrames {
                thread: self.take(machine, Parts::Quarters)?,
                objects: self.take(machine, Parts::Quarters)?,
            },
        };
        machine.make_address_space(core.address_space, place);
        machine.make_cap_table(core.cap_table, place);
        let program = self.programs.get_mut(place.index()).ok_or(Error::Gone)?;
        program.reset();
        program.core = Some(core);
        program.limit = limit.get();
        program.used = CORE_PAGES;
        self.enter_tables(machine, place, STACK)?;
        self.promise(machine, place, STACK)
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
        self.check_room(place, span, span.count)?;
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
            borrowed: None,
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
        let program = self.program(place).ok_or(Error::Gone)?;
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
                used: program.used,
                limit: Limit::new(program.limit).ok_or(Error::Gone)?,
            }),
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

    /// Ends the shares of a program and frees all its memory. Does nothing if there is no
    /// program at this place.
    ///
    /// Before this, the caller has destroyed the Thread and the objects with
    /// [`Machine::clear`] on both [`object_frames`](Self::object_frames). This function only
    /// frees those two.
    ///
    /// It takes time by the number of Pages of the program. It also looks at all shares of
    /// all programs, at most 16,384.
    pub fn end(&mut self, machine: &mut impl Machine, place: Place) {
        let Some(program) = self.program(place) else {
            return;
        };
        let archive = Span {
            first: ARCHIVE_START / PAGE_SIZE,
            count: program.archive_pages,
        };
        // The ranges that it has borrowed go too, so nobody has mapped its shares after this.
        self.end_shares(machine, place, |_| true);
        while let Some(range) = self
            .program(place)
            .and_then(|program| program.ranges.as_slice().last().copied())
        {
            if self.remove(machine, place, range, range.span).is_none() {
                debug_assert!(false, "{range:?} could not be removed");
                break;
            }
        }
        for owner in (0..PLACES).filter_map(Place::new) {
            self.end_shares(machine, owner, |share| share.borrower == place);
        }
        for span in [archive, STACK] {
            self.free_pages_in(machine, place, span);
            self.leave_tables(machine, place, span);
        }
        let Some(program) = self.program_mut(place) else {
            return;
        };
        debug_assert_eq!(program.used, CORE_PAGES, "{place:?} still has something");
        let core = program.core.take();
        program.reset();
        if let Some(core) = core {
            machine.clear(core.address_space);
            self.frames.give_back(machine, core.address_space);
            self.frames.give_back_chunk(machine, core.cap_table);
            self.frames.give_back(machine, core.objects.thread);
            self.frames.give_back(machine, core.objects.objects);
        }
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

    /// Changes how many Pages count for a program.
    fn count(&mut self, place: Place, change: impl FnOnce(u64) -> u64) {
        if let Some(program) = self.program_mut(place) {
            program.used = change(program.used);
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
            borrowed: None,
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
        self.check_room(place, new.span, new.span.count)?;
        self.enter_tables(machine, place, new.span)?;
        self.promise(machine, place, new.span)?;
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)
    }

    /// Checks whether a program may have these Pages, and whether there is RAM for them:
    /// for `frames` frames and the PageTables that are still missing.
    fn check_room(&self, place: Place, span: Span, frames: u64) -> Result<(), Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        let tables = self.missing_tables(place, span);
        let more = tables.saturating_mul(TABLE_PAGES).saturating_add(frames);
        if program.used.saturating_add(more) > program.limit {
            return Err(Error::LimitReached);
        }
        let need = Need {
            chunks: 0,
            halves: tables,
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
    /// Each turn of the loops ends a share, or takes away what one range has in common with
    /// the request. So there are at most 128 turns each.
    fn unmap(&mut self, machine: &mut impl Machine, place: Place, span: Span) -> Result<(), Error> {
        let program = self.program(place).ok_or(Error::Gone)?;
        if program.ranges.cannot_split(span) {
            return Err(Error::LimitReached);
        }
        self.end_shares(machine, place, |share| share.span.common(span).is_some());
        while let Some(range) = self.program(place).and_then(|p| p.ranges.first_in(span)) {
            let removed = range
                .span
                .common(span)
                .and_then(|part| self.remove(machine, place, range, part));
            if removed.is_none() {
                debug_assert!(false, "{range:?} could not be removed");
                break;
            }
        }
        Ok(())
    }

    /// Takes away a part of a range with everything in it. If the range is borrowed, all of
    /// it goes. If it is not, the shares of this part have ended before.
    fn remove(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        range: ProgramRange,
        part: Span,
    ) -> Option<()> {
        let part = match range.borrowed {
            Some(number) => {
                self.give_back_share(machine, place, number);
                self.count(place, |used| {
                    used.saturating_sub(rooms_for(range.span.count))
                });
                range.span
            }
            None => part,
        };
        self.free_pages_in(machine, place, part);
        self.leave_tables(machine, place, part);
        self.program_mut(place)?.ranges.remove(part)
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
            if range.borrowed.is_some() {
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
        if program.shares.is_full() {
            return Err(Error::LimitReached);
        }
        let number = ShareNumber::new(place, self.next_share).ok_or(Error::LimitReached)?;
        self.next_share = self.next_share.saturating_add(1);
        let share = Share {
            number,
            span,
            access,
            borrower,
            mapped: None,
        };
        let shares = &mut self.program_mut(place).ok_or(Error::Gone)?.shares;
        let end = shares.as_slice().len();
        shares.insert(end, share).ok_or(Error::LimitReached)?;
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
        let owner = number.owner().ok_or(Error::NotFound)?;
        let share = self
            .program(owner)
            .and_then(|program| program.share(number))
            .filter(|share| share.borrower == place)
            .copied()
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
            borrowed: Some(index),
        };
        if !program.ranges.has_room(&new) {
            return Err(Error::LimitReached);
        }
        self.check_room(place, span, rooms_for(count))?;

        let mut borrow = Borrow::new(number);
        for (number, room) in (0..rooms_for(count)).zip(&mut borrow.rooms) {
            let frame = self.take(machine, Parts::Quarters)?;
            let number = u8::try_from(number).map_err(|_| Error::OutOfMemory)?;
            machine.make_borrowed(frame, place, index, number);
            *room = Some(frame);
        }
        self.enter_tables(machine, place, span)?;
        self.count(place, |used| used.saturating_add(rooms_for(count)));
        let program = self.program_mut(place).ok_or(Error::Gone)?;
        program.ranges.insert(new).ok_or(Error::LimitReached)?;
        if let Some(entry) = program.borrowed.get_mut(usize::from(index)) {
            *entry = Some(borrow);
        }
        let owner = self.program_mut(owner).ok_or(Error::NotFound)?;
        owner.share_mut(number).ok_or(Error::NotFound)?.mapped = Some(index);
        Ok(Answer::MapShared {
            range,
            access: share.access,
        })
    }

    /// Ends all shares of `owner` that `ends` picks out. The other programs keep their
    /// ranges, but the Pages are gone from them.
    ///
    /// Looks at each share once, and destroys at most 5 frames for each one that ends.
    fn end_shares(
        &mut self,
        machine: &mut impl Machine,
        owner: Place,
        ends: impl Fn(&Share) -> bool,
    ) {
        let count = match self.program(owner) {
            Some(program) => program.shares.as_slice().len(),
            None => return,
        };
        // From the end, so that those not looked at yet keep their index.
        for index in (0..count).rev() {
            let Some(program) = self.program_mut(owner) else {
                return;
            };
            if !program.shares.as_slice().get(index).is_some_and(&ends) {
                continue;
            }
            let Some(share) = program.shares.remove(index) else {
                return;
            };
            if let Some(number) = share.mapped {
                self.free_rooms(machine, share.borrower, number);
            }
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
            let owner = share.owner().and_then(|owner| self.program_mut(owner));
            if let Some(share) = owner.and_then(|owner| owner.share_mut(share)) {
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
    /// Fails with [`Error::NotFound`] if the program has no such Page, or if another one
    /// shares or has shared it.
    fn contents(&self, place: Place, page: u64) -> Result<Contents, Error> {
        let area = self.area(place, page).ok_or(Error::NotFound)?;
        // What the Page holds if it has never been used.
        let unused = match area {
            Area::Range(range) if range.borrowed.is_some() => return Err(Error::NotFound),
            Area::Range(_) | Area::Stack => Contents::Empty,
            Area::Archive(number) => Contents::Archive(number),
        };
        let frame = self.index.find(Key::new(place, 0, page));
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
        let (access, contents, borrowed) = match self.area(place, page)? {
            Area::Stack => (Access::ReadWrite, Contents::Empty, None),
            Area::Archive(number) => (Access::Read, Contents::Archive(number), None),
            Area::Range(range) => {
                let borrowed = range.borrowed.map(|number| (range.span, number));
                (range.access, Contents::Empty, borrowed)
            }
        };
        if !allows(access, wanted) {
            return None;
        }
        if let Some((span, number)) = borrowed {
            let offset = page.checked_sub(span.first)?;
            if let Some(share) = self.program(place)?.borrow(number)?.share {
                let to = Borrowed {
                    place,
                    range: number,
                    page: u8::try_from(offset).ok()?,
                };
                return self.supply_borrowed(machine, share, to, page, access);
            }
            if self.index.find(Key::new(place, 0, page)).is_none() {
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
        let owner = share.owner()?;
        let first = self.program(owner)?.share(share)?.span.first;
        let theirs = first.checked_add(u64::from(to.page))?;
        let frame = self.make(machine, owner, theirs, Contents::Empty)?;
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
        let program = self.program(place)?;
        if wanted != Access::ReadWrite || program.used >= program.limit {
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
        let frame = self.index.find(Key::new(place, 0, page))?;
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
            let key = Key::new(place, 0, page);
            self.index.insert(key, frame).ok_or(Error::OutOfMemory)?;
            self.count(place, |used| used.saturating_add(1));
        }
        Ok(())
    }

    /// Frees the frames of these Pages, and counts them no more. A borrowed range has them
    /// only for Pages that have been [replaced](Self::replace).
    fn free_pages_in(&mut self, machine: &mut impl Machine, place: Place, span: Span) {
        for page in span.first..span.end() {
            let Some((frame, note)) = self.index.remove(Key::new(place, 0, page)) else {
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
                let key = Key::new(place, level, table.first);
                if self.index.find(key).is_none() {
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
                let key = Key::new(place, level, part.first);
                if self.index.find(key).is_some() {
                    continue;
                }
                let table = self.take(machine, Parts::Halves)?;
                let address = part.first.saturating_mul(PAGE_SIZE);
                machine.map_table(table, place, address);
                self.index.insert(key, table).ok_or(Error::OutOfMemory)?;
                self.count(place, |used| used.saturating_add(TABLE_PAGES));
                if level < 3 {
                    let above = Key::new(place, level + 1, part.first);
                    self.change_contents(above, |n| n.saturating_add(1));
                }
            }
            let count = u16::try_from(part.count).map_err(|_| Error::OutOfMemory)?;
            self.change_contents(Key::new(place, 1, part.first), |n| n.saturating_add(count));
        }
        Ok(())
    }

    /// Notes in the PageTables that these Pages are gone, and takes away those that are
    /// empty now. Nothing is mapped at these Pages any more.
    fn leave_tables(&mut self, machine: &mut impl Machine, place: Place, span: Span) {
        for part in tables_of(span, 1) {
            let mut gone = u16::try_from(part.count).unwrap_or(u16::MAX);
            for level in [1, 2, 3] {
                let key = Key::new(place, level, part.first);
                let left = self.change_contents(key, |n| n.saturating_sub(gone));
                if left != Some(0) {
                    break;
                }
                if let Some((table, _)) = self.index.remove(key) {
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
    fn change_contents(&mut self, key: Key, change: impl FnOnce(u16) -> u16) -> Option<u16> {
        let frame = self.index.find(key)?;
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
