//! Protocol 1: the memory of this program.

use core::arch::asm;
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use core::sync::atomic::{Ordering, fence};

use protocol::memory::{
    Access, Address, Answer, DeviceAccess, DeviceAddress, DeviceRange, Limit, MAP_END, MAP_START,
    MAX_PAGES, PAGE_SIZE, Pages, Place, Range, Request, SharedAccess,
};
use protocol::{Argument, Error, Failure, ProgramNumber};

use super::{Root, pieces};
use crate::buffer::{Buffer, OutsideBuffer, Word};
use crate::calls::{ClientCalls, SystemCalls};

/// The calls with which a program asks the root program and uses the memory that it gets.
///
/// Only this crate can implement it: for the real kernel, and for the
/// [stand-in](crate::stand_in::root). [`Root`] relies on it that memory is there after
/// `map` has said so.
pub trait RootCalls: ClientCalls + Copy + sealed::Sealed {
    /// Returns where the memory is that this program has at `address`. In locOS, that is the
    /// address itself. The stand-in cannot put memory at any address, so it has it elsewhere.
    fn find(&self, address: Address) -> NonNull<u8>;

    /// Returns the address of `pages` for [`fill`](Root::fill). In locOS, that is where they
    /// are. The stand-in keeps a copy for the next request.
    fn source(&self, pages: &[u8]) -> u64;
}

/// Keeps others from implementing [`RootCalls`].
pub(crate) mod sealed {
    /// Has no functions.
    pub trait Sealed {}
}

impl sealed::Sealed for SystemCalls {}

impl RootCalls for SystemCalls {
    fn find(&self, address: Address) -> NonNull<u8> {
        let address = usize::try_from(address.get()).ok();
        // No `Address` is 0, so this never uses the default.
        address
            .and_then(NonZeroUsize::new)
            .map_or(NonNull::dangling(), NonNull::with_exposed_provenance)
    }

    fn source(&self, pages: &[u8]) -> u64 {
        in_64_bits(pages.as_ptr().expose_provenance())
    }
}

/// Converts an address or a size. Both have 64 bits already.
pub(super) fn in_64_bits(number: usize) -> u64 {
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// Memory that this program has got from the root program: Pages in a row, full of zeros at
/// first.
///
/// It can be shared with other programs. So the value gives out no reference, but copies in
/// and out like a [`Buffer`]. The memory stays until [`Root::unmap`], also if the value is
/// dropped.
#[derive(Debug)]
#[must_use = "without it, nobody can use the memory or give it back"]
pub struct Mapping {
    /// Where it starts in this program.
    address: Address,
    /// How many Pages it has.
    pages: u64,
    /// What this program may do with it.
    access: Access,
    /// Copies in and out.
    contents: Buffer,
}

impl Mapping {
    /// Returns the address of the first Page.
    #[must_use]
    pub const fn address(&self) -> Address {
        self.address
    }

    /// Returns how many Pages there are.
    #[must_use]
    pub const fn pages(&self) -> u64 {
        self.pages
    }

    /// Returns what this program may do with the Pages.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// Returns how many bytes there are.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.contents.size()
    }

    /// Returns a pointer to the first byte, for a program that uses the memory in its own way.
    #[must_use]
    pub const fn start(&self) -> NonNull<u8> {
        self.contents.start()
    }

    /// Fills `copy` with the bytes from `place` on.
    ///
    /// If another program has shared the memory and has ended since, this ends the program,
    /// as `docs/spec/protocol.md` explains.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. `copy` has not changed then.
    pub fn read(&self, place: u64, copy: &mut [u8]) -> Result<(), OutsideBuffer> {
        self.contents.read(place, copy)
    }

    /// Copies `bytes` to the bytes from `place` on.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist, or if this program may not write to
    /// the memory. Nothing has changed then.
    pub fn write(&self, place: u64, bytes: &[u8]) -> Result<(), OutsideBuffer> {
        match self.access {
            Access::ReadWrite => self.contents.write(place, bytes),
            Access::Read | Access::ReadExecute => Err(OutsideBuffer),
        }
    }
}

/// Memory of a device that this program has mapped, until [`Root::unmap_device`] or until it ends.
///
/// The device can change it at any time, so the value gives out no reference.
#[derive(Debug)]
#[must_use = "without it, nobody can use the memory or give it back"]
pub struct DeviceMapping {
    /// Where it starts in this program.
    address: Address,
    /// How many Pages it has.
    pages: u64,
    /// Copies in and out.
    contents: Buffer,
}

impl DeviceMapping {
    /// Returns how many bytes there are.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.contents.size()
    }

    /// Copies `bytes` to the bytes from `place` on. In which order and in which groups they
    /// arrive is not certain, so this is for the memory of a screen and not for registers.
    ///
    /// The processor can keep them back until [`finish`](Self::finish).
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. Nothing has changed then.
    pub fn write(&self, place: u64, bytes: &[u8]) -> Result<(), OutsideBuffer> {
        self.contents.write(place, bytes)
    }

    /// Reads a register in one step. Reading can change something in the device.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if it does not exist, or if `place` is not a multiple of its size.
    pub fn read_register<W: Word>(&self, place: u64) -> Result<W, OutsideBuffer> {
        self.contents.read_word(place)
    }

    /// Writes to a register in one step. If the memory was mapped as
    /// [`DeviceAccess::Registers`], the device gets everything in the order in which it was
    /// written.
    ///
    /// # Errors
    /// As for [`read_register`](Self::read_register). Nothing has changed then.
    pub fn write_register<W: Word>(&self, place: u64, word: W) -> Result<(), OutsideBuffer> {
        self.contents.write_word(place, word)
    }

    /// Sends everything to the device that the processor has collected.
    pub fn finish(&self) {
        // SAFETY: the instruction only waits. It changes no memory and no register.
        unsafe { asm!("sfence", options(nostack, preserves_flags)) };
    }
}

/// RAM that a device can read and write too, until [`Root::unmap_device_pages`] or until this
/// program ends.
///
/// The device can change it at any time, so the value gives out no reference.
#[derive(Debug)]
#[must_use = "without it, nobody can use the memory or give it back"]
pub struct DevicePages {
    /// Where it starts in this program.
    address: Address,
    /// Where it starts for the device.
    device: DeviceAddress,
    /// How many Pages it has.
    pages: Pages,
    /// Copies in and out.
    contents: Buffer,
}

impl DevicePages {
    /// Returns the address of the first Page for the device. It means nothing to this program.
    #[must_use]
    pub const fn device(&self) -> DeviceAddress {
        self.device
    }

    /// Returns how many bytes there are.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.contents.size()
    }

    /// Fills `copy` with the bytes from `place` on.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. `copy` has not changed then.
    pub fn read(&self, place: u64, copy: &mut [u8]) -> Result<(), OutsideBuffer> {
        self.contents.read(place, copy)
    }

    /// Copies `bytes` to the bytes from `place` on.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if one of them does not exist. Nothing has changed then.
    pub fn write(&self, place: u64, bytes: &[u8]) -> Result<(), OutsideBuffer> {
        self.contents.write(place, bytes)
    }

    /// Reads a number in one step, so that it is not half old and half new.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if it does not exist, or if `place` is not a multiple of its size.
    pub fn read_word<W: Word>(&self, place: u64) -> Result<W, OutsideBuffer> {
        self.contents.read_word(place)
    }

    /// Writes a number in one step.
    ///
    /// # Errors
    /// As for [`read_word`](Self::read_word). Nothing has changed then.
    pub fn write_word<W: Word>(&self, place: u64, word: W) -> Result<(), OutsideBuffer> {
        self.contents.write_word(place, word)
    }

    /// Keeps the order: the device sees everything that was written before this call no later
    /// than what is written after it, and what is read after it is not older than what was read
    /// before.
    pub fn keep_order(&self) {
        fence(Ordering::SeqCst);
    }
}

/// How much memory a program has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// How many Pages count now.
    pub used: u64,
    /// How many may count.
    pub limit: Limit,
    /// How many of those in `used` count for programs that this one has created.
    pub given: u64,
}

/// Why a part of a range could not be mapped.
struct Refused {
    /// What the root program has said.
    failure: Failure,
    /// Where the part should have started.
    address: u64,
}

/// The size of the largest piece in bytes.
const LARGEST: u64 = MAX_PAGES * PAGE_SIZE;

impl<C: RootCalls> Root<C> {
    /// Gets `pages` Pages in a row, at an address that is free.
    ///
    /// More than 256 Pages take several requests. If one of them fails, those before it are
    /// undone. If something lies in the way, the next place is tried. So a large range does
    /// not always get the lowest address where it would fit.
    ///
    /// # Errors
    /// - [`Error::InvalidArgument`] with [`Argument::Word2`] if `pages` is 0, or more than
    ///   any program can have addresses for.
    /// - [`Error::LimitReached`] if this program would have more than its limit, or more
    ///   than 128 ranges.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::Access;
    /// use runtime::root::Root;
    ///
    /// // 4 MiB, which takes four requests.
    /// let memory = Root::new().map(1024, Access::ReadWrite)?;
    /// assert_eq!(memory.size(), 4 << 20);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn map(&self, pages: u64, access: Access) -> Result<Mapping, Failure> {
        if pages == 0 || pages > (MAP_END - MAP_START) / PAGE_SIZE {
            return Err(Error::InvalidArgument(Argument::Word2).into());
        }
        let mut start = None;
        loop {
            match self.map_pieces(start, pages, access) {
                Ok(address) => return Ok(self.mapping(address, pages, access)),
                Err(Refused {
                    failure: Failure::Error(Error::AlreadyExists),
                    address,
                }) => {
                    let next = Address::new(address.saturating_add(LARGEST));
                    // The same error as if a small range had found no place.
                    start = Some(next.ok_or(Error::OutOfMemory)?);
                }
                Err(Refused { failure, .. }) => return Err(failure),
            }
        }
    }

    /// Does the same at a certain address.
    ///
    /// # Errors
    /// Those of [`map`](Self::map), and in addition:
    /// - [`Error::InvalidArgument`] with [`Argument::Word1`] if the range would end too high.
    /// - [`Error::AlreadyExists`] if something in the range is in use.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::{Access, Address};
    /// use runtime::root::Root;
    ///
    /// let address = Address::new(0x5000_0000).unwrap();
    /// let memory = Root::new().map_at(address, 1, Access::Read)?;
    /// assert_eq!(memory.address(), address);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn map_at(&self, address: Address, pages: u64, access: Access) -> Result<Mapping, Failure> {
        let size = pages.checked_mul(PAGE_SIZE).filter(|size| *size != 0);
        let size = size.ok_or(Error::InvalidArgument(Argument::Word2))?;
        let end = address.get().checked_add(size);
        if end.is_none_or(|end| end > MAP_END) {
            return Err(Error::InvalidArgument(Argument::Word1).into());
        }
        self.map_pieces(Some(address), pages, access)
            .map_err(|refused| refused.failure)?;
        Ok(self.mapping(address, pages, access))
    }

    /// Maps a range piece by piece. Without a `start`, the root program chooses the address
    /// of the first one, and the others follow it. If a piece is refused, those before it are
    /// gone again.
    fn map_pieces(
        &self,
        mut start: Option<Address>,
        pages: u64,
        access: Access,
    ) -> Result<Address, Refused> {
        for (first, count) in pieces(pages, MAX_PAGES) {
            // The piece can end too high only if the root program has chosen the start.
            let too_high = Failure::Error(Error::AlreadyExists);
            let address = start.map_or(0, |start| start.get().saturating_add(first * PAGE_SIZE));
            let place = Pages::new(count).and_then(|count| match start {
                None => Some(Place::Any(count)),
                Some(_) => Range::new(Address::new(address)?, count).map(Place::At),
            });
            let result = match place {
                Some(place) => self.connection.ask(&Request::Map { place, access }),
                None => Err(too_high),
            };
            match result {
                Ok(Answer::Map { address }) => start = start.or(Some(address)),
                result => {
                    // In reverse order, each step leads back to a state that has been allowed
                    // before. So none of them can exceed the limit of 128 ranges.
                    if let Some(start) = start {
                        for (first, count) in pieces(first, MAX_PAGES).rev() {
                            let _ = self.unmap_piece(start, first, count);
                        }
                    }
                    let failure = result.err().unwrap_or(Failure::Malformed);
                    return Err(Refused { failure, address });
                }
            }
        }
        start.ok_or(Refused {
            failure: Error::InvalidArgument(Argument::Word2).into(),
            address: 0,
        })
    }

    /// Describes a range that this program has got.
    fn mapping(&self, address: Address, pages: u64, access: Access) -> Mapping {
        let start = self.calls.find(address);
        let count = usize::try_from(pages).unwrap_or(usize::MAX);
        // SAFETY: the root program has mapped so many Pages there for this program, and
        // nothing was there before. They stay until `unmap`, which takes the value and with
        // it the buffer. `Mapping::write` checks that writing is allowed. Nobody else has
        // the address, unless they ask for it and answer for what they do with it.
        let contents = unsafe { Buffer::new(start, count) };
        Mapping {
            address,
            pages,
            access,
            contents,
        }
    }

    /// Gives memory back. What it held is lost, and all [shares](Self::share) of it end.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if a range with the same access lies directly before and
    /// after it, and this program would then have more than 128 ranges. Nothing has changed
    /// then, but nobody has the [`Mapping`] any more, so the memory is of no use.
    ///
    /// # Examples
    /// See [`Root`].
    pub fn unmap(&self, mapping: Mapping) -> Result<(), Failure> {
        // From the first Page on. Only the first piece can lie between two others, so only
        // that one can be refused. All others lie next to what is free already.
        for (first, count) in pieces(mapping.pages, MAX_PAGES) {
            self.unmap_piece(mapping.address, first, count)?;
        }
        Ok(())
    }

    /// Gives `count` Pages back, from Page number `first` after `start` on.
    fn unmap_piece(&self, start: Address, first: u64, count: u64) -> Result<(), Failure> {
        let address = Address::new(start.get().saturating_add(first * PAGE_SIZE));
        let range = address.and_then(|address| Range::new(address, Pages::new(count)?));
        // All of it has been mapped before, so it is a valid range.
        let range = range.ok_or(Error::InvalidArgument(Argument::Word1))?;
        self.connection.ask(&Request::Unmap { range }).map(drop)
    }

    /// Allows another program to map the same memory, and returns the number for its
    /// [`map_shared`](Self::map_shared). The share ends with one of the two programs, or
    /// when the memory is unmapped.
    ///
    /// It is one request, because each one has a number of its own. So the memory can have
    /// at most 256 Pages.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] with [`Argument::Word2`] if there are more Pages.
    /// - [`Error::NotFound`] if the memory belongs to another program.
    /// - [`Error::NotAllowed`] if this program may not write to it, but `access` says so.
    /// - [`Error::NotFound`] if the other program does not run, or is neither a client nor a
    ///   server of this one, nor created by it.
    /// - [`Error::LimitReached`] if this program shares 128 ranges already.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::ProgramNumber;
    /// use protocol::memory::{Access, SharedAccess};
    /// use runtime::root::Root;
    ///
    /// let root = Root::new();
    /// let client = ProgramNumber::new(12).unwrap();
    /// let memory = root.map(1, Access::ReadWrite)?;
    /// let share = root.share(&memory, SharedAccess::ReadWrite, client)?;
    /// // Program 12 can now use `map_shared(share, None)`.
    /// # let _ = share;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn share(
        &self,
        mapping: &Mapping,
        access: SharedAccess,
        program: ProgramNumber,
    ) -> Result<u64, Failure> {
        let range = Pages::new(mapping.pages).and_then(|pages| Range::new(mapping.address, pages));
        let request = Request::Share {
            range: range.ok_or(Error::InvalidArgument(Argument::Word2))?,
            access,
            program: program.get(),
        };
        match self.connection.ask(&request)? {
            Answer::Share { share } => Ok(share),
            _ => Err(Failure::Malformed),
        }
    }

    /// Maps what another program shares with this one, at `address` or at one that is free.
    ///
    /// If the other program ends, reading the memory ends this program too. Writing gives it
    /// an empty Page, as `docs/spec/memory-server.md` explains.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if nobody shares this with this program.
    /// - [`Error::InvalidArgument`] with [`Argument::Word2`] if the range would end too high.
    /// - [`Error::AlreadyExists`] if this program has mapped it already, or uses something in
    ///   the range.
    /// - [`Error::LimitReached`] if this program would have more than its limit, more than
    ///   128 ranges, or more than 32 of others.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    ///
    /// # Examples
    /// ```no_run
    /// use runtime::root::Root;
    ///
    /// let root = Root::new();
    /// // The other program has sent this number.
    /// let share = 31;
    /// let memory = root.map_shared(share, None)?;
    /// let mut first = [0; 8];
    /// assert_eq!(memory.read(0, &mut first), Ok(()));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn map_shared(&self, share: u64, address: Option<Address>) -> Result<Mapping, Failure> {
        let request = Request::MapShared { share, address };
        match self.connection.ask(&request)? {
            Answer::MapShared { range, access } => {
                Ok(self.mapping(range.address(), range.pages().get(), access.into()))
            }
            _ => Err(Failure::Malformed),
        }
    }

    /// Maps the memory of a device that `init` has [permitted](Self::give_memory) this program
    /// to use, at an address that is free.
    ///
    /// More than 256 Pages take several requests. The first one gets the lowest address that is
    /// free, and the others follow it. If one of them fails, those before it are undone. So a
    /// program with many gaps between its ranges can fail here although there is room elsewhere.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if not all of the range lies in one that this program may use.
    /// - [`Error::AlreadyExists`] if this program has mapped a part of it already, or uses
    ///   something behind the address of the first request.
    /// - [`Error::LimitReached`] if this program would have more than its limit, more than 128
    ///   ranges or more than 64 of devices, or if the root program can keep no more of it.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM for PageTables.
    pub fn map_device(
        &self,
        range: DeviceRange,
        access: DeviceAccess,
    ) -> Result<DeviceMapping, Failure> {
        let mut start = None;
        for (first, count) in pieces(range.pages(), MAX_PAGES) {
            let offset = first.saturating_mul(PAGE_SIZE);
            let device = DeviceAddress::new(range.address().get().saturating_add(offset));
            let place = Pages::new(count).and_then(|count| match start {
                None => Some(Place::Any(count)),
                Some(start) => {
                    let start: Address = start;
                    let address = Address::new(start.get().saturating_add(offset))?;
                    Range::new(address, count).map(Place::At)
                }
            });
            let result = match (device, place) {
                (Some(device), Some(place)) => self.connection.ask(&Request::MapDevice {
                    device,
                    access,
                    place,
                }),
                // Behind the last address that a program can have.
                _ => Err(Error::AlreadyExists.into()),
            };
            match result {
                Ok(Answer::MapDevice { address }) => start = start.or(Some(address)),
                result => {
                    if let Some(start) = start {
                        for (first, count) in pieces(first, MAX_PAGES) {
                            let _ = self.unmap_piece(start, first, count);
                        }
                    }
                    return Err(result.err().unwrap_or(Failure::Malformed));
                }
            }
        }
        // A range has at least one Page, so there is a start.
        let start = start.ok_or(Failure::Malformed)?;
        let pages = usize::try_from(range.pages()).unwrap_or(usize::MAX);
        // SAFETY: as in `mapping`. Only `unmap_device` gives back the memory of a device, and it
        // takes the value.
        let contents = unsafe { Buffer::new(self.calls.find(start), pages) };
        Ok(DeviceMapping {
            address: start,
            pages: range.pages(),
            contents,
        })
    }

    /// Gives back the memory of a device. This program can map it again.
    ///
    /// # Errors
    /// Only those that every function has.
    pub fn unmap_device(&self, memory: DeviceMapping) -> Result<(), Failure> {
        // Each piece is a range of its own, so none is split in two.
        for (first, count) in pieces(memory.pages, MAX_PAGES) {
            self.unmap_piece(memory.address, first, count)?;
        }
        Ok(())
    }

    /// Gets RAM that a device can use too, at an address that is free. It lies in one piece for
    /// the device, is full of zeros, and counts towards the limit.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] with [`Argument::Word1`] if there are more than 4 Pages.
    /// - [`Error::NotAllowed`] if this program may not have such RAM.
    /// - [`Error::LimitReached`] if this program would have more than its limit, more than 128
    ///   ranges, or more than 64 of this kind, together with those that it has given back.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM in one piece.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::Pages;
    /// use runtime::root::Root;
    ///
    /// let memory = Root::new().device_pages(Pages::new(1).unwrap())?;
    /// assert_eq!(memory.write(0, b"a command"), Ok(()));
    /// // The driver tells the device to read the command from here.
    /// let place = memory.device().get();
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn device_pages(&self, pages: Pages) -> Result<DevicePages, Failure> {
        let place = Place::Any(pages);
        let answer = self.connection.ask(&Request::DevicePages { place })?;
        let Answer::DevicePages { address, device } = answer else {
            return Err(Failure::Malformed);
        };
        let count = usize::try_from(pages.get()).unwrap_or(usize::MAX);
        // SAFETY: as in `mapping`. The device can change the memory at any time, which a
        // `Buffer` allows.
        let contents = unsafe { Buffer::new(self.calls.find(address), count) };
        Ok(DevicePages {
            address,
            device,
            pages,
            contents,
        })
    }

    /// Gives RAM for a device back. Nobody else gets it before `init` has said that
    /// [the device is off](Self::device_is_off).
    ///
    /// # Errors
    /// Only those that every function has.
    pub fn unmap_device_pages(&self, memory: DevicePages) -> Result<(), Failure> {
        let DevicePages { address, pages, .. } = memory;
        self.unmap_piece(address, 0, pages.get())
    }

    /// Returns how much memory this program has, and how much it may have.
    ///
    /// # Errors
    /// Only those that every function has.
    ///
    /// # Examples
    /// ```no_run
    /// use runtime::root::Root;
    ///
    /// let usage = Root::new().usage()?;
    /// // Every program needs 80 Pages for itself.
    /// assert!(80 <= usage.used && usage.used <= usage.limit.get());
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn usage(&self) -> Result<Usage, Failure> {
        match self.connection.ask(&Request::Usage)? {
            Answer::Usage { used, limit, given } => Ok(Usage { used, limit, given }),
            _ => Err(Failure::Malformed),
        }
    }
}
