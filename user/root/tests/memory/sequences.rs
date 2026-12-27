//! Random sequences of requests, page faults, new programs, copies, `become` and ends, compared
//! with a model.
//!
//! The model is a map from the addresses of each program to what lies there, and knows
//! nothing of frames, chunks or PageTables. It counts everything again for each question,
//! by the rules of `docs/spec/memory-server.md`. So it is slow and simple.
//!
//! An [`Op`] is a few random numbers. What they mean depends on the state: most addresses
//! are in or next to a range that exists. So most requests succeed, and a sequence stays
//! meaningful when proptest shortens it.
//!
//! **After each step,** the harness checks:
//!
//! - The answer is the one of the model. `OutOfMemory` comes exactly if the RAM that is
//!   left does not suffice.
//! - `usage` is what the model counts for the pot of each program, and `used_pages` what it
//!   counts for the program alone. No pot exceeds its limit.
//! - A copy gets Pages only for those that the original has used, at most 256 for each request.
//!   How far one request gets is taken from its answer. An error is one only if the rest of the
//!   copy does not fit.
//! - Every Page that a program can use is one that the model gives it, with the right access
//!   and contents. Two addresses lead to the same Page only if the model says so.
//! - Each program has as many PageTables as the model says.
//! - The Pages of devices are mapped where the model says and nowhere else, and as many
//!   pieces of device memory are in use as they need.
//! - The RAM for devices is mapped where the model says. Until its device is off, no other
//!   program can use it, and it is not free.
//! - With an IOMMU, each device reaches exactly this RAM, at the addresses that follow from the
//!   numbers of the ranges. After `unmap` and after the end of the program, it reaches nothing of
//!   it, and the RAM is free.
//! - `Memory::check` finds nothing wrong: each block has one owner, and the notes agree
//!   with the kernel on paper.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use protocol::Error;
use protocol::memory::{
    ARCHIVE_START, Access, CHOICE_START, DEVICE_END, DeviceAccess, MAP_END, MAP_START,
    MAX_BORROWED, MAX_DEVICE_PAGES, MAX_DEVICE_PAGES_RANGES, MAX_DEVICE_RANGES, MAX_PIECES,
    MAX_RANGES, MAX_SHARES, PAGE_SIZE, PIECE_PAGES, STACK_START,
};
use protocol::programs::MAX_DEVICE_PROGRAMS;
use root::fake::{ChunkState, Fake};
use root::machine::{Frame, Parts};

use crate::world::*;

/// The places that programs use. The first and the last one that exist are among them.
const PLACES: [usize; 4] = [0, 1, 64, 127];

/// The places for programs that others make. They use those above too, if they are free.
const MORE_PLACES: [usize; 3] = [2, 3, 65];

/// The limits of programs that another one creates.
const CHILD_LIMITS: [u64; 4] = [80, 120, 300, 3000];

/// How many Pages of the archive program 0 gets.
const ARCHIVE_PAGES: u32 = 3;

/// The PCI place of the device that the IOMMU cannot limit.
const REFUSED: u16 = 7;

/// The number of the first Page of the stack.
const STACK: u64 = STACK_START / PAGE_SIZE;

/// The number of the first Page of the archive.
const ARCHIVE: u64 = ARCHIVE_START / PAGE_SIZE;

/// Which Page something is: its owner, a number that is never used again, and the address
/// at the owner.
type Identity = (usize, u64);

/// The device memory: small Untypeds and holes in the first MiB, a large one, and one at the
/// end of all addresses.
const DEVICES: [(u64, u64); 9] = [
    (0xa_0000, 17),
    (0xc_0000, 12),
    (0xc_2000, 13),
    (0xe_0000, 17),
    (0x10_0000, 20),
    (0x20_0000, 21),
    (0x8000_0000, 28),
    (1 << 40, 40),
    (DEVICE_END - (1 << 30), 30),
];

/// Which device memory which place may use: the number of the first Page, and how many. Some
/// lie in the same piece, or next to each other, or in several Untypeds.
const GRANTS: [(usize, u64, u64); 10] = [
    (0, 0xa0, 33),
    (1, 0xc2, 2),
    (64, 0xe0, 32 + 256 + 100),
    (0, 0x264, 100),
    (0, 0x8_0000, 1000),
    (0, 0x8_0000 + 1000, 7),
    (1, 0x8_0000 + 1007, 700),
    (127, 0x8_1000, 63 * 256),
    (64, 1 << 28, 64 * 256),
    (1, (1 << 35) - 600, 600),
];

/// Returns the PCI place of the device that a program mostly gets.
fn own_device(who: usize) -> u16 {
    0x100 + u16::try_from(who).unwrap()
}

/// What a program may do at an address, and which Page is there.
struct Found {
    /// What the range allows.
    access: Access,
    /// The Page, or `None` if its share has ended.
    page: Option<Identity>,
}

/// Memory that another program shares, or has shared.
#[derive(Clone, Debug)]
struct Borrowed {
    /// The first Page.
    first: u64,
    /// How many there are.
    count: u64,
    /// What the program may do.
    access: Access,
    /// The number of the share, or `None` if it has ended.
    share: Option<u64>,
    /// The Pages that the program has got instead.
    replaced: BTreeSet<u64>,
}

/// Memory that a program shares.
#[derive(Clone, Debug)]
struct Share {
    /// Its number.
    number: u64,
    /// Who shares it.
    owner: usize,
    /// For whom it is.
    borrower: usize,
    /// The first Page at the owner.
    first: u64,
    /// How many there are.
    count: u64,
    /// What the borrower may do.
    access: Access,
}

/// Memory of a device that a program has mapped.
#[derive(Clone, Copy, Debug)]
struct Device {
    /// The first Page.
    first: u64,
    /// How many there are.
    count: u64,
    /// The number of the first physical Page.
    physical: u64,
    /// How it is mapped.
    kind: DeviceAccess,
}

/// RAM for a device that a program has now.
#[derive(Clone, Copy, Debug)]
struct Lent {
    /// The first Page.
    first: u64,
    /// How many there are.
    count: u64,
    /// The first frame.
    frame: Frame,
    /// Its number among the ranges of the program, if the device is limited.
    number: u64,
}

/// A program that has or had a device, until that is off.
#[derive(Clone, Debug)]
struct Driver {
    /// Its place, as long as it is there.
    place: Option<usize>,
    /// The PCI place of the device.
    device: u16,
    /// All ranges that the device could still use: the first frame, and how many Pages. If it is
    /// not limited, these are all that the program has ever had.
    ranges: Vec<(Frame, u64)>,
}

/// A program that has ended and still counts.
#[derive(Clone, Copy, Debug)]
struct Ended {
    /// Its place, which no other program gets until then.
    place: usize,
    /// The first program of its pot.
    pot: usize,
    /// Who has made it, and can ask for its result.
    creator: usize,
}

/// One program.
#[derive(Clone, Debug, Default)]
struct Program {
    /// How many Pages its pot may have, if it is the first one of it.
    limit: u64,
    /// The first program of its pot.
    pot: usize,
    /// Who has made it, and with whose family it ends.
    creator: Option<usize>,
    /// What counts for the programs that it has started with `create`.
    given: u64,
    /// The original, and the Page from which to go on, while it is an incomplete copy.
    copying: Option<(usize, u64)>,
    /// The Pages of its own ranges, with their access.
    own: BTreeMap<u64, Access>,
    /// Its other ranges.
    borrowed: Vec<Borrowed>,
    /// Its ranges of device memory.
    devices: Vec<Device>,
    /// Its ranges of RAM for a device.
    lent: Vec<Lent>,
    /// How many Pages count for its device.
    device: u64,
    /// How many Pages of the archive it has.
    archive: u64,
}

/// Returns whether two ranges have a Page in common.
fn overlap((a, a_count): (u64, u64), (b, b_count): (u64, u64)) -> bool {
    a < b + b_count && b < a + a_count
}

/// Returns all PageTables that lead to these Pages, by level and number.
fn tables(pages: impl Iterator<Item = u64>) -> BTreeSet<(u32, u64)> {
    pages
        .flat_map(|page| (1..=3).map(move |level| (level, page >> (9 * level))))
        .collect()
}

impl Program {
    /// Returns every Page of its memory, used or not.
    fn pages(&self) -> impl Iterator<Item = u64> + '_ {
        let borrowed = self.borrowed.iter();
        let borrowed = borrowed.flat_map(|range| range.first..range.first + range.count);
        let archive = ARCHIVE..ARCHIVE + self.archive;
        let own = self.own.keys().copied();
        let devices = self.devices.iter();
        let devices = devices.flat_map(|range| range.first..range.first + range.count);
        let lent = self.lent.iter();
        let lent = lent.flat_map(|range| range.first..range.first + range.count);
        let own = own.chain(devices).chain(lent);
        own.chain(borrowed).chain(archive).chain(STACK..STACK + 64)
    }

    /// Returns how many frames it has, without those for its Thread, its objects and a device.
    fn frames(&self) -> u64 {
        let replaced = self
            .borrowed
            .iter()
            .map(|range| range.replaced.len() as u64);
        64 + self.own.len() as u64 + self.archive + replaced.sum::<u64>()
    }

    /// Returns how many blocks it has for the capabilities of borrowed Pages.
    fn rooms(&self) -> u64 {
        let mapped = self.borrowed.iter().filter(|range| range.share.is_some());
        mapped.map(|range| range.count.div_ceil(127)).sum()
    }

    /// Returns how many Pages count.
    fn used(&self) -> u64 {
        let borrowed = self.borrowed.iter();
        let borrowed = borrowed.map(|b| 2 * b.count.div_ceil(127) + b.replaced.len() as u64);
        let more_tables = tables(self.pages()).len() as u64 - 3;
        let lent: u64 = self.lent.iter().map(|range| range.count).sum();
        let own = self.own.len() as u64 + self.archive + lent;
        80 + self.device + self.given + own + borrowed.sum::<u64>() + 2 * more_tables
    }

    /// Returns whether it can be copied or replaced, or join others to its pot. Program 0 is
    /// `init`.
    fn is_fixed(&self) -> bool {
        self.device > 0 || !self.devices.is_empty() || !self.lent.is_empty()
    }

    /// Returns how many ranges it has.
    fn ranges(&self) -> u64 {
        let starts = self.own.iter().filter(|(page, access)| {
            let before = page.checked_sub(1).and_then(|before| self.own.get(&before));
            before != Some(access)
        });
        (starts.count() + self.borrowed.len() + self.devices.len() + self.lent.len()) as u64
    }

    /// Returns the first Page and the size of each range.
    fn spans(&self) -> Vec<(u64, u64)> {
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for (&page, access) in &self.own {
            match spans.last_mut() {
                Some((first, count))
                    if *first + *count == page && self.own.get(&(page - 1)) == Some(access) =>
                {
                    *count += 1;
                }
                _ => spans.push((page, 1)),
            }
        }
        // Several times, because there are few of them and most is about them.
        for _ in 0..3 {
            spans.extend(self.borrowed.iter().map(|range| (range.first, range.count)));
            spans.extend(self.devices.iter().map(|range| (range.first, range.count)));
            spans.extend(self.lent.iter().map(|range| (range.first, range.count)));
        }
        spans
    }

    /// Returns the borrowed range with this Page.
    fn borrowed_at(&self, page: u64) -> Option<usize> {
        let mut ranges = self.borrowed.iter();
        ranges.position(|range| (range.first..range.first + range.count).contains(&page))
    }

    /// Returns the device range with this Page.
    fn device_at(&self, page: u64) -> Option<&Device> {
        let mut ranges = self.devices.iter();
        ranges.find(|range| overlap((range.first, range.count), (page, 1)))
    }

    /// Returns the range of RAM for a device with this Page.
    fn lent_at(&self, page: u64) -> Option<&Lent> {
        let mut ranges = self.lent.iter();
        ranges.find(|range| overlap((range.first, range.count), (page, 1)))
    }

    /// Returns whether nothing is at these Pages.
    fn is_free(&self, first: u64, count: u64) -> bool {
        let is_free = |page| {
            let is_own = self.own.contains_key(&page) || self.device_at(page).is_some();
            !is_own && self.borrowed_at(page).is_none() && self.lent_at(page).is_none()
        };
        (first..first + count).all(is_free)
    }

    /// Returns the first of `count` free Pages, from the lowest one that the server chooses.
    fn choose(&self, count: u64) -> u64 {
        let mut first = CHOICE_START / PAGE_SIZE;
        while let Some(used) = (first..first + count).rev().find(|&p| !self.is_free(p, 1)) {
            first = used + 1;
        }
        first
    }
}

/// Everything that the programs could know.
#[derive(Clone, Debug, Default)]
struct Model {
    /// The programs by place.
    programs: BTreeMap<usize, Program>,
    /// All shares that exist.
    shares: Vec<Share>,
    /// What each Page holds. Those that are missing are empty.
    contents: BTreeMap<Identity, u64>,
    /// The highest number of a share so far, for each owner.
    seen: BTreeSet<u64>,
    /// The programs with RAM for a device that is not off, by their numbers.
    drivers: BTreeMap<u64, Driver>,
    /// The numbers for which a device is off already.
    off: Vec<u64>,
    /// Whether the computer has an IOMMU.
    has_iommu: bool,
    /// The programs of a pot that have ended, and are not out of it yet.
    ended: Vec<Ended>,
    /// The creators that can still ask for the result of a program from `create`. 80 Pages
    /// count for each.
    waiting: Vec<usize>,
}

/// How many blocks of each size are free.
#[derive(Clone, Copy)]
struct Room {
    /// Blocks of 16 KiB.
    chunks: u64,
    /// Blocks of 8 KiB in chunks that are split.
    halves: u64,
    /// Blocks of 4 KiB in chunks that are split.
    quarters: u64,
}

impl Room {
    /// Returns whether so much fits.
    fn fits(self, chunks: u64, halves: u64, quarters: u64) -> bool {
        let halves = halves.saturating_sub(self.halves).div_ceil(2);
        let quarters = quarters.saturating_sub(self.quarters).div_ceil(4);
        chunks + halves + quarters <= self.chunks
    }
}

impl Model {
    /// Returns how much is free. The model knows how many blocks are in use, and the kernel
    /// how the chunks are split. A chunk with RAM for a device holds nothing else, so all of it is
    /// in use.
    fn room(&self, fake: &Fake) -> Room {
        let drivers = self.drivers.values();
        let ranges = drivers.flat_map(|driver| &driver.ranges);
        let lent: BTreeSet<u32> = ranges.map(|(frame, _)| frame.0 / 4).collect();
        let count = |state| {
            let chunks = fake.chunks().iter().zip(0..);
            let chunks = chunks.filter(|(_, number)| !lent.contains(number));
            chunks.filter(|&(&chunk, _)| chunk == state).count() as u64
        };
        let programs = || self.programs.values();
        // The other two are the AddressSpace and the CapTable for what is kept.
        let tables = programs().map(|p| tables(p.pages()).len() as u64 + 2 + p.rooms());
        // The DeviceSpace of a limited device, and its PageTables.
        let limited = programs().filter(|program| self.has_iommu && program.device > 0);
        let tables = tables.sum::<u64>() + 4 * limited.count() as u64;
        let frames: u64 = programs().map(|program| program.frames() + 2).sum();
        Room {
            chunks: count(ChunkState::Free),
            halves: 2 * count(ChunkState::Split(Parts::Halves)) - tables,
            quarters: 4 * count(ChunkState::Split(Parts::Quarters)) - frames,
        }
    }

    /// Returns what a program finds at a Page.
    fn find(&self, who: usize, page: u64) -> Option<Found> {
        let program = self.programs.get(&who)?;
        let found = |access| Found {
            access,
            page: Some((who, page)),
        };
        if (STACK..STACK + 64).contains(&page) {
            return Some(found(RW));
        }
        if (ARCHIVE..ARCHIVE + program.archive).contains(&page) {
            return Some(found(R));
        }
        if let Some(&access) = program.own.get(&page) {
            return Some(found(access));
        }
        if program.lent_at(page).is_some() {
            return Some(found(RW));
        }
        let range = &program.borrowed[program.borrowed_at(page)?];
        let identity = match range.share {
            Some(number) => {
                let mut shares = self.shares.iter();
                let share = shares.find(|share| share.number == number).unwrap();
                Some((share.owner, share.first + (page - range.first)))
            }
            None => range.replaced.contains(&page).then_some((who, page)),
        };
        Some(Found {
            access: range.access,
            page: identity,
        })
    }

    /// Checks the limits and the RAM for new Pages that need `frames` frames.
    fn check(&self, fake: &Fake, who: usize, changed: &Program, frames: u64) -> Result<(), Error> {
        self.check_all(fake, who, changed, frames, 0)
    }

    /// The same, if it also needs `rooms` blocks for the capabilities of borrowed Pages.
    fn check_all(
        &self,
        fake: &Fake,
        who: usize,
        changed: &Program,
        frames: u64,
        rooms: u64,
    ) -> Result<(), Error> {
        let borrowed = changed.borrowed.len() as u64;
        if !self.fits_pot(who, changed)
            || changed.ranges() > MAX_RANGES
            || borrowed > MAX_BORROWED
            || changed.devices.len() as u64 > MAX_DEVICE_RANGES
        {
            return Err(Error::LimitReached);
        }
        let old = tables(self.programs[&who].pages()).len();
        let more = (tables(changed.pages()).len() - old) as u64;
        if self.room(fake).fits(0, more + rooms, frames) {
            Ok(())
        } else {
            Err(Error::OutOfMemory)
        }
    }

    /// Returns what counts for a pot.
    fn pot_used(&self, pot: usize) -> u64 {
        let members = self.programs.values().filter(|p| p.pot == pot);
        let ended = self.ended.iter().filter(|ended| ended.pot == pot);
        members.map(Program::used).sum::<u64>() + 80 * ended.count() as u64
    }

    /// Returns how many Pages are left in a pot.
    fn pot_left(&self, pot: usize) -> u64 {
        self.programs[&pot].limit - self.pot_used(pot)
    }

    /// Returns whether the pot has room if a program becomes like this.
    fn fits_pot(&self, who: usize, changed: &Program) -> bool {
        let program = &self.programs[&who];
        changed.used() <= program.used() + self.pot_left(program.pot)
    }

    /// Returns whether a program is the only one in its pot.
    fn is_alone(&self, who: usize) -> bool {
        let members = self.programs.values().filter(|p| p.pot == who);
        self.programs[&who].pot == who
            && members.count() == 1
            && self.ended.iter().all(|ended| ended.pot != who)
    }

    /// Returns whether a program can be copied or replaced, or join others to its pot.
    fn is_free_to_copy(&self, who: usize) -> bool {
        let program = &self.programs[&who];
        who != 0
            && !program.is_fixed()
            && program.copying.is_none()
            && self.driver_at(who).is_none()
    }

    /// Returns whether the program at `from` can be what another one of its pot becomes: a new
    /// program, which nobody shares with and which has made no programs.
    fn is_new(&self, from: usize) -> bool {
        let program = &self.programs[&from];
        let has_made = self.programs.values().any(|p| p.creator == Some(from))
            || self.ended.iter().any(|ended| ended.creator == from)
            || self.waiting.contains(&from);
        let mut shares = self.shares.iter();
        let has_shares = shares.any(|s| s.owner == from || s.borrower == from);
        program.pot != from && program.borrowed.is_empty() && !has_made && !has_shares
    }

    /// Returns a place for a new program, chosen by a number.
    fn free_place(&self, choice: u16) -> Option<usize> {
        let all = PLACES.into_iter().chain(MORE_PLACES);
        let free: Vec<_> = all
            .filter(|place| !self.programs.contains_key(place))
            .filter(|place| self.ended.iter().all(|ended| ended.place != *place))
            .filter(|place| self.driver_at(*place).is_none())
            .collect();
        Some(free[usize::from(choice).checked_rem(free.len())?])
    }

    /// Makes a range of a program's own. `first` is `None` if the server chooses.
    fn map(
        &mut self,
        fake: &Fake,
        who: usize,
        first: Option<u64>,
        count: u64,
        access: Access,
    ) -> Result<u64, Error> {
        let program = &self.programs[&who];
        let first = first.unwrap_or_else(|| program.choose(count));
        if !program.is_free(first, count) {
            return Err(Error::AlreadyExists);
        }
        let mut changed = program.clone();
        changed
            .own
            .extend((first..first + count).map(|page| (page, access)));
        self.check(fake, who, &changed, count)?;
        self.programs.insert(who, changed);
        Ok(first)
    }

    /// Returns the pieces of device memory in which these Pages lie, and all that are in use.
    fn pieces(&self, more: Option<&Device>) -> BTreeSet<u64> {
        let devices = self.programs.values().flat_map(|p| &p.devices);
        let pages = |range: &Device| range.physical..range.physical + range.count;
        devices
            .chain(more)
            .flat_map(pages)
            .map(|page| page / PIECE_PAGES)
            .collect()
    }

    /// Makes a range of device memory. `first` is `None` if the server chooses. Also returns
    /// whether `LimitReached` would be right too, because the pieces lie far apart.
    fn map_device(
        &self,
        fake: &Fake,
        who: usize,
        first: Option<u64>,
        (physical, count, kind): (u64, u64, DeviceAccess),
    ) -> (Result<Device, Error>, bool) {
        let program = &self.programs[&who];
        let is_permitted = GRANTS.iter().any(|&(place, start, pages)| {
            place == who && start <= physical && physical + count <= start + pages
        });
        if !is_permitted {
            return (Err(Error::NotAllowed), false);
        }
        let new = Device {
            first: first.unwrap_or_else(|| program.choose(count)),
            count,
            physical,
            kind,
        };
        let mut old = program.devices.iter();
        let is_mapped = old.any(|old| overlap((old.physical, old.count), (physical, count)));
        if is_mapped || !program.is_free(new.first, count) {
            return (Err(Error::AlreadyExists), false);
        }
        let mut changed = program.clone();
        changed.devices.push(new);
        let checked = self.check(fake, who, &changed, 0);
        if checked == Err(Error::LimitReached) {
            return (Err(Error::LimitReached), false);
        }
        let pieces = self.pieces(Some(&new));
        if pieces.len() as u64 > MAX_PIECES {
            return (Err(Error::LimitReached), false);
        }
        // Those next to each other are always possible, also if some between them are missing.
        let extent = pieces.last().unwrap() - pieces.first().unwrap() + 1;
        (checked.map(|()| new), extent > MAX_PIECES)
    }

    /// Returns the number of a program with a device.
    fn driver_at(&self, who: usize) -> Option<u64> {
        let mut drivers = self.drivers.iter();
        let found = drivers.find(|(_, driver)| driver.place == Some(who));
        found.map(|(number, _)| *number)
    }

    /// Notes that a program has a device now.
    fn add_driver(&mut self, who: usize, number: u64, device: u16) {
        let driver = Driver {
            place: Some(who),
            device,
            ranges: Vec::new(),
        };
        self.drivers.insert(number, driver);
        self.programs.get_mut(&who).unwrap().device = DEVICE;
    }

    /// Returns whether `give_device` can succeed.
    fn give_device(&self, fake: &Fake, who: usize, device: u16) -> Result<(), Error> {
        let mut drivers = self.drivers.values();
        let is_taken = drivers.any(|driver| driver.device == device && driver.place.is_some());
        if self.driver_at(who).is_some() || is_taken {
            return Err(Error::AlreadyExists);
        }
        let mut changed = self.programs[&who].clone();
        changed.device = DEVICE;
        if self.drivers.len() == MAX_DEVICE_PROGRAMS || !self.fits_pot(who, &changed) {
            return Err(Error::LimitReached);
        }
        if self.has_iommu && device == REFUSED {
            return Err(Error::NotAllowed);
        }
        // A DeviceSpace with three PageTables, and a table with slots.
        if self.has_iommu && !self.room(fake).fits(1, 4, 0) {
            return Err(Error::OutOfMemory);
        }
        Ok(())
    }

    /// Forgets the ranges that a program does not have any more, if its device is limited. All
    /// others stay in use until the device is off.
    fn end_lent(&mut self, who: usize) {
        if !self.has_iommu {
            return;
        }
        if let Some(number) = self.driver_at(who) {
            let program = self.programs.get(&who);
            let lent = program.map_or(&[][..], |program| &program.lent);
            let ranges = lent.iter().map(|range| (range.frame, range.count));
            self.drivers.get_mut(&number).unwrap().ranges = ranges.collect();
        }
    }

    /// Checks a request for RAM for a device, and returns the first Page and the changed program.
    /// `first` is `None` if the server chooses. Also returns whether `OutOfMemory` would be right
    /// too: the page promises nothing if a part of a chunk is free, but no whole one.
    fn lend(
        &self,
        fake: &Fake,
        who: usize,
        first: Option<u64>,
        count: u64,
    ) -> (Result<(u64, Program), Error>, bool) {
        let program = &self.programs[&who];
        let Some(number) = self.driver_at(who) else {
            return (Err(Error::NotAllowed), false);
        };
        let first = first.unwrap_or_else(|| program.choose(count));
        if !program.is_free(first, count) {
            return (Err(Error::AlreadyExists), false);
        }
        let mut changed = program.clone();
        let is_used = |number: &u64| program.lent.iter().any(|range| range.number == *number);
        changed.lent.push(Lent {
            first,
            count,
            frame: Frame(0),
            number: (0..).find(|number| !is_used(number)).unwrap(),
        });
        // Those that it has given back count for this limit too, unless the device is limited.
        if self.drivers[&number].ranges.len() as u64 == MAX_DEVICE_PAGES_RANGES {
            return (Err(Error::LimitReached), false);
        }
        let checked = self.check(fake, who, &changed, count);
        let more = tables(changed.pages()).len() - tables(program.pages()).len();
        let is_sure = self.room(fake).fits(1, more as u64, 0);
        (checked.map(|()| (first, changed)), !is_sure)
    }

    /// Returns what `device_is_off` answers: how many Pages the program has had in all.
    fn device_is_off(&mut self, number: u64) -> Result<u64, Error> {
        let driver = self.drivers.get(&number).ok_or(Error::NotFound)?;
        if driver.place.is_some() {
            return Err(Error::NotAllowed);
        }
        let pages = driver.ranges.iter().map(|(_, count)| count).sum();
        self.drivers.remove(&number);
        self.off.push(number);
        Ok(pages)
    }

    /// Gives memory back.
    fn unmap(&mut self, who: usize, first: u64, count: u64) -> Result<(), Error> {
        let span = first..first + count;
        let mut changed = self.programs[&who].clone();
        changed.own.retain(|page, _| !span.contains(page));
        changed
            .borrowed
            .retain(|range| range.first + range.count <= first || first + count <= range.first);
        changed
            .devices
            .retain(|range| !overlap((range.first, range.count), (first, count)));
        changed
            .lent
            .retain(|range| !overlap((range.first, range.count), (first, count)));
        if changed.ranges() > MAX_RANGES {
            return Err(Error::LimitReached);
        }
        self.end_shares(|share| {
            let is_apart = share.first + share.count <= first || first + count <= share.first;
            share.owner == who && !is_apart
        });
        self.programs.insert(who, changed);
        self.end_lent(who);
        self.forget_contents();
        Ok(())
    }

    /// Ends some shares. The borrowers keep their ranges.
    fn end_shares(&mut self, ends: impl Fn(&Share) -> bool) {
        let ended: BTreeSet<_> = self
            .shares
            .iter()
            .filter(|share| ends(share))
            .map(|share| share.number)
            .collect();
        self.shares.retain(|share| !ended.contains(&share.number));
        for range in self.programs.values_mut().flat_map(|p| &mut p.borrowed) {
            range.share = range.share.filter(|number| !ended.contains(number));
        }
    }

    /// Forgets what Pages have held that do not exist any more.
    fn forget_contents(&mut self) {
        let mut contents = std::mem::take(&mut self.contents);
        contents.retain(|&(owner, page), _| {
            let found = self.find(owner, page).and_then(|found| found.page);
            found == Some((owner, page))
        });
        self.contents = contents;
    }

    /// Checks whether a program may share these Pages.
    fn share(
        &self,
        world: &World,
        (who, borrower): (usize, usize),
        (first, count): (u64, u64),
        access: Access,
    ) -> Result<(), Error> {
        let program = &self.programs[&who];
        let pages: Vec<_> = (first..first + count)
            .map(|p| program.own.get(&p))
            .collect();
        if pages.contains(&None) {
            return Err(Error::NotFound);
        }
        if access == RW && pages.iter().any(|&page| page != Some(&RW)) {
            return Err(Error::NotAllowed);
        }
        let pair = (who.min(borrower), who.max(borrower));
        if !world.friends.pairs.contains(&pair) || !self.programs.contains_key(&borrower) {
            return Err(Error::NotFound);
        }
        let shares = self.shares.iter().filter(|share| share.owner == who);
        if shares.count() as u64 >= MAX_SHARES {
            return Err(Error::LimitReached);
        }
        Ok(())
    }

    /// Makes a range out of a share, and returns it.
    fn map_shared(
        &mut self,
        fake: &Fake,
        who: usize,
        number: u64,
        first: Option<u64>,
    ) -> Result<[u64; 3], Error> {
        let mut shares = self.shares.iter();
        let share = shares.find(|share| share.number == number && share.borrower == who);
        let share = share.ok_or(Error::NotFound)?;
        let count = share.count;
        if first.is_some_and(|first| first + count > MAP_END / PAGE_SIZE) {
            return Err(Error::InvalidArgument(protocol::Argument::Word2));
        }
        let program = &self.programs[&who];
        let first = first.unwrap_or_else(|| program.choose(count));
        let is_mapped = program.borrowed.iter().any(|b| b.share == Some(number));
        if is_mapped || !program.is_free(first, count) {
            return Err(Error::AlreadyExists);
        }
        let mut changed = program.clone();
        changed.borrowed.push(Borrowed {
            first,
            count,
            access: share.access,
            share: Some(number),
            replaced: BTreeSet::new(),
        });
        let access = share.access.bits();
        self.check_all(fake, who, &changed, 0, count.div_ceil(127))?;
        self.programs.insert(who, changed);
        Ok([first * PAGE_SIZE, count, access])
    }

    /// Returns whether a program can use an address. It may get a new Page for that.
    fn touch(&mut self, fake: &Fake, who: usize, page: u64, wanted: Access) -> bool {
        if self.programs[&who].device_at(page).is_some() {
            return wanted != RX;
        }
        let Some(found) = self.find(who, page) else {
            return false;
        };
        if wanted != R && wanted != found.access {
            return false;
        }
        if found.page.is_some() {
            return true;
        }
        let mut changed = self.programs[&who].clone();
        let index = changed.borrowed_at(page).unwrap();
        changed.borrowed[index].replaced.insert(page);
        if wanted != RW || self.check(fake, who, &changed, 1).is_err() {
            return false;
        }
        self.programs.insert(who, changed);
        true
    }

    /// Copies Pages into another program.
    fn fill(
        &mut self,
        fake: &Fake,
        (target, first): (usize, u64),
        (source, from): (usize, u64),
        count: u64,
        access: Access,
    ) -> Result<(), Error> {
        let contents: Option<Vec<_>> = (from..from + count)
            .map(|page| {
                let found = self.find(source, page)?;
                let borrows = &self.programs[&source];
                let is_own = borrows.borrowed_at(page).is_none() && borrows.lent_at(page).is_none();
                is_own.then(|| self.value(found.page.unwrap()))
            })
            .collect();
        let contents = contents.ok_or(Error::NotFound)?;
        self.map(fake, target, Some(first), count, access)?;
        for (value, page) in contents.into_iter().zip(first..) {
            self.contents.insert((target, page), value);
        }
        Ok(())
    }

    /// Returns what a Page holds.
    fn value(&self, page: Identity) -> u64 {
        let unused = match page.1.checked_sub(ARCHIVE) {
            Some(number) => Fake::archive_bytes(u32::try_from(number).unwrap()),
            None => 0,
        };
        self.contents.get(&page).copied().unwrap_or(unused)
    }

    /// Ends a program, without its family and without its pot.
    fn end(&mut self, who: usize) {
        self.end_shares(|share| share.owner == who || share.borrower == who);
        self.programs.remove(&who);
        self.end_lent(who);
        if let Some(number) = self.driver_at(who) {
            self.drivers.get_mut(&number).unwrap().place = None;
        }
        self.forget_contents();
    }

    /// Checks everything that a program could notice.
    fn compare(&self, world: &mut World) {
        world.check();
        assert_eq!(world.fake.device_pieces(), self.pieces(None).len());
        let mapped = world.fake.device_mappings().count() as u64;
        let ranges = self.programs.values().flat_map(|p| &p.devices);
        assert_eq!(mapped, ranges.map(|range| range.count).sum::<u64>());
        let mut pages: BTreeMap<Identity, Frame> = BTreeMap::new();
        for (&who, program) in &self.programs {
            assert_eq!(world.own(who), program.used(), "used_pages of {who}");
            let members = self.programs.values().filter(|p| p.pot == program.pot);
            let given = members.map(|p| p.given).sum();
            let (used, limit) = (
                self.pot_used(program.pot),
                self.programs[&program.pot].limit,
            );
            assert!(used <= limit, "the pot of {who} has too much");
            assert_eq!(world.usage(who), [used, limit, given], "usage of {who}");
            let count = tables(program.pages()).len();
            assert_eq!(
                world.fake.table_count(at(who)),
                count,
                "PageTables of {who}"
            );
            let mut devices: Vec<_> = program
                .devices
                .iter()
                .flat_map(|range| {
                    let page = |n| (range.first + n, range.physical + n);
                    (0..range.count).map(page).map(|page| (page, range.kind))
                })
                .map(|((page, physical), kind)| (page * PAGE_SIZE, physical * PAGE_SIZE, kind))
                .collect();
            devices.sort_by_key(|(address, ..)| *address);
            assert_eq!(world.device_pages(who), devices, "devices of {who}");
            for range in &program.lent {
                for page in 0..range.count {
                    let address = (range.first + page) * PAGE_SIZE;
                    let frame = world.fake.reach(at(who), address, RW);
                    assert_eq!(frame, Some(behind(range.frame, page)));
                }
            }
            for (address, frame, access) in world.fake.mapped(at(who)) {
                let found = self.find(who, address / PAGE_SIZE);
                let found = found.expect("a Page outside all ranges");
                let page = found.page.expect("a Page of a share that has ended");
                assert_eq!(access, found.access, "access of {who} at {address:#x}");
                let value = world.fake.read(at(who), address);
                assert_eq!(value, Some(self.value(page)), "{who} at {address:#x}");
                let same = *pages.entry(page).or_insert(frame);
                assert_eq!(same, frame, "two frames for one Page");
            }
        }
        // What a device can still use is mapped nowhere else.
        let ranges = || self.drivers.values().flat_map(|driver| &driver.ranges);
        let frames =
            ranges().flat_map(|&(frame, count)| (0..count).map(move |page| behind(frame, page)));
        let frames: BTreeSet<Frame> = frames.collect();
        for (&(who, page), frame) in &pages {
            let is_lent = self.programs[&who].lent_at(page).is_some();
            assert_eq!(is_lent, frames.contains(frame), "{who} at Page {page:#x}");
        }
        let frames: BTreeSet<_> = pages.values().collect();
        assert_eq!(frames.len(), pages.len(), "one frame for two Pages");
        self.compare_devices(&world.fake);
    }

    /// Checks what each device reaches, if there is an IOMMU.
    fn compare_devices(&self, fake: &Fake) {
        let mut expected = BTreeMap::new();
        for driver in self.drivers.values().filter(|_| self.has_iommu) {
            let Some(who) = driver.place else {
                continue;
            };
            let ranges = self.programs[&who].lent.iter();
            let pages = ranges.flat_map(|range| {
                let start = 0x1000_0000 + 0x4000 * range.number;
                (0..range.count).map(move |n| (start + n * PAGE_SIZE, behind(range.frame, n)))
            });
            let old = expected.insert(driver.device, pages.collect::<BTreeMap<_, _>>());
            assert_eq!(old, None);
        }
        let connected = fake.connected();
        let found = connected.map(|device| (device.0, fake.reached(device).collect()));
        assert_eq!(found.collect::<BTreeMap<_, _>>(), expected);
    }
}

/// Returns the frame so many Pages behind another one.
fn behind(first: Frame, pages: u64) -> Frame {
    Frame(first.0 + u32::try_from(pages).unwrap())
}

/// One step. The numbers choose among what exists.
#[derive(Clone, Debug)]
struct Op {
    /// What to do.
    kind: Kind,
    /// Which program does it.
    who: usize,
    /// Which other program it is about.
    other: usize,
    /// Chooses an address.
    address: (u8, u16),
    /// Chooses a second one, or a share.
    second: (u8, u16),
    /// How many Pages.
    pages: u64,
    /// Chooses the access.
    access: Access,
}

/// What a step does.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Makes a program, unless there is one.
    Create,
    /// Makes a range.
    Map,
    /// Makes a range of device memory.
    MapDevice,
    /// Makes a program the driver of a device, once or twice.
    Permit,
    /// Makes a range of RAM for a device.
    Lend,
    /// Makes up to 70 of them, and gives each one back at once.
    LendMany,
    /// Says that a device is off, mostly for a program that has ended.
    Off,
    /// Gives memory back.
    Unmap,
    /// Shares memory.
    Share,
    /// Maps a share.
    MapShared,
    /// Writes, reads or executes at some addresses.
    Touch,
    /// Copies into another program.
    Fill,
    /// Ends a program.
    End,
    /// Ends a program that has RAM for a device.
    EndDriver,
    /// Makes a program with a limit of its own, which counts for its creator.
    Spawn,
    /// Makes a program in the pot of another one.
    CreateHere,
    /// Begins a copy, or does the next request of one.
    Copy,
    /// Puts a new program in the place of another one of its pot.
    Become,
    /// Takes an ended program out of its pot.
    Leave,
    /// Asks for the result of a program from `create`.
    Ask,
}

/// Chooses a number of Pages: mostly few, and sometimes one around a limit.
fn pages() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 1..=6_u64,
        2 => prop_oneof![Just(62), Just(63), Just(64), Just(65), Just(126), Just(127)],
        1 => prop_oneof![Just(255), Just(256)],
    ]
}

/// Chooses a step.
fn op() -> impl Strategy<Value = Op> {
    let kind = prop_oneof![
        3 => Just(Kind::Create),
        6 => Just(Kind::Map),
        6 => Just(Kind::MapDevice),
        2 => Just(Kind::Permit),
        8 => Just(Kind::Lend),
        1 => Just(Kind::LendMany),
        3 => Just(Kind::Off),
        3 => Just(Kind::Unmap),
        7 => Just(Kind::Share),
        7 => Just(Kind::MapShared),
        9 => Just(Kind::Touch),
        4 => Just(Kind::Fill),
        1 => Just(Kind::End),
        2 => Just(Kind::EndDriver),
        3 => Just(Kind::Spawn),
        4 => Just(Kind::CreateHere),
        9 => Just(Kind::Copy),
        4 => Just(Kind::Become),
        3 => Just(Kind::Leave),
        2 => Just(Kind::Ask),
    ];
    let program = || (0..PLACES.len()).prop_map(|index| PLACES[index]);
    let access = prop_oneof![3 => Just(RW), 1 => Just(R), 1 => Just(RX)];
    (
        kind,
        program(),
        program(),
        any::<(u8, u16)>(),
        any::<(u8, u16)>(),
        pages(),
        access,
    )
        .prop_map(|(kind, who, other, address, second, pages, access)| Op {
            kind,
            who,
            other,
            address,
            second,
            pages,
            access,
        })
}

/// Chooses Pages for a request: mostly in a range of the program, sometimes next to one, and
/// otherwise at a place where PageTables meet.
fn page(model: &Model, who: usize, (kind, number): (u8, u16)) -> u64 {
    let number = u64::from(number);
    let ranges = model
        .programs
        .get(&who)
        .map_or_else(Vec::new, Program::spans);
    if kind % 4 != 0 && !ranges.is_empty() {
        let (first, count) = ranges[usize::from(kind / 4) % ranges.len()];
        return if kind % 4 == 1 {
            // From 2 before the first Page to 1 after the last one.
            first - 2 + number % (count + 4)
        } else {
            first + number % count
        };
    }
    let level = |level: u32| CHOICE_START / PAGE_SIZE + (1 << (9 * level));
    let base = match kind / 4 % 7 {
        0 => MAP_START / PAGE_SIZE + 4,
        1 => MAP_END / PAGE_SIZE - 4,
        2 => CHOICE_START / PAGE_SIZE + 4,
        index @ 3..=5 => level(u32::from(index) - 2),
        _ => 0x1_2345,
    };
    base - 4 + number % 8
}

/// Chooses physical Pages: mostly some that the program may use, and sometimes others around
/// them, or those of another program.
fn device(who: usize, (kind, number): (u8, u16), count: u64) -> (u64, u64) {
    let number = u64::from(number);
    let grants = GRANTS.iter();
    let grants: Vec<_> = grants
        .filter(|(place, ..)| kind.is_multiple_of(16) || *place == who)
        .collect();
    let (_, start, pages) = *grants[usize::from(kind / 16) % grants.len()];
    match kind % 8 {
        // From 2 before the first Page to 1 after the last one.
        0 => ((start - 2 + number % (pages + 4)).min((1 << 35) - 1), count),
        // The start of a piece, or one Page before it.
        1 | 2 => {
            let piece = (start + number % pages) / PIECE_PAGES * PIECE_PAGES;
            let first = piece.saturating_sub(number % 2).max(start);
            (first, count.min(start + pages - first))
        }
        _ => {
            let first = start + number % pages;
            (first, count.min(start + pages - first))
        }
    }
}

/// Chooses Pages of a program's memory for reading: also in the stack and the archive.
/// Mostly they end where the range ends.
fn part(model: &Model, who: usize, choice: (u8, u16), count: u64) -> (u64, u64) {
    let first = match choice.0 % 16 {
        4 => STACK - 1 + u64::from(choice.1) % 66,
        8 => ARCHIVE - 1 + u64::from(choice.1) % 5,
        _ => page(model, who, choice),
    };
    let ranges = model
        .programs
        .get(&who)
        .map_or_else(Vec::new, Program::spans);
    let mut ranges = ranges.into_iter();
    let range = ranges.find(|(start, size)| (*start..start + size).contains(&first));
    match range {
        Some((start, size)) if !choice.1.is_multiple_of(8) => {
            (first, count.min(start + size - first))
        }
        _ => (first, count),
    }
}

/// Returns whether requests may name these Pages.
fn is_valid(first: u64, count: u64) -> bool {
    MAP_START / PAGE_SIZE <= first && first + count <= MAP_END / PAGE_SIZE
}

/// Returns whether a step looks for a program for which it can succeed.
fn chooses_itself(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::MapShared | Kind::Lend | Kind::LendMany | Kind::EndDriver
    )
}

/// Does one step in both worlds, and compares the answers.
fn step(world: &mut World, model: &mut Model, op: &Op, limits: [u64; 4], marker: u64) {
    let Op {
        kind,
        who,
        other,
        address,
        second,
        pages: count,
        access,
    } = *op;
    if let Kind::Create = kind {
        return create(world, model, who, limits);
    }
    match kind {
        Kind::Leave => return leave(world, model, address.1),
        Kind::Ask => return ask(world, model, address.1),
        Kind::Copy => return copy(world, model, who, second, address.1, marker),
        Kind::Become => return replace(world, model, address.1),
        Kind::Spawn => return spawn(world, model, who, address.1, second.1),
        Kind::CreateHere => {
            let existing: Vec<_> = model.programs.keys().copied().collect();
            let Some(index) = usize::from(second.1).checked_rem(existing.len()) else {
                return;
            };
            create_here(world, model, existing[index], address.1);
            return;
        }
        _ => {}
    }
    // Mostly a program that exists, and for a share the one that it is for.
    let mut who = who;
    if second.0 % 16 != 0 {
        let existing: Vec<_> = match kind {
            Kind::MapShared => model.shares.iter().map(|share| share.borrower).collect(),
            Kind::EndDriver => {
                let programs = model.programs.iter();
                let has_some = programs.filter(|(_, program)| !program.lent.is_empty());
                has_some.map(|(who, _)| *who).collect()
            }
            Kind::Lend | Kind::LendMany => {
                let drivers = model.drivers.values();
                drivers.filter_map(|driver| driver.place).collect()
            }
            _ => model.programs.keys().copied().collect(),
        };
        // Sometimes also one of those that are not among the places above.
        let is_elsewhere = second.0 & 64 != 0 || !model.programs.contains_key(&who);
        if !existing.is_empty() && (chooses_itself(kind) || is_elsewhere) {
            who = existing[usize::from(second.1) % existing.len()];
        }
    }
    if let Kind::Off = kind {
        return turn_off(world, model, address);
    }
    if !model.programs.contains_key(&who) {
        assert_eq!(world.map(who, 0, 1, RW), Err(Error::Gone));
        return;
    }
    // An incomplete copy gets nothing but more of the copy.
    let is_copying = |model: &Model, who| {
        let program = model.programs.get(&who);
        program.is_some_and(|program| program.copying.is_some())
    };
    let is_end = matches!(kind, Kind::End | Kind::EndDriver);
    if is_copying(model, who) && !is_end {
        return;
    }
    // Mostly another program that exists, too.
    let mut other = other;
    let others = model.programs.keys().filter(|&&place| place != who);
    let others: Vec<_> = others.copied().collect();
    if !others.is_empty() && second.0 % 16 != 2 {
        other = others[usize::from(second.1 / 16) % others.len()];
    }
    if is_copying(model, other) {
        return;
    }
    let first = page(model, who, address);
    // Half of the new ranges are where the server wants them.
    let wanted = (second.0 & 16 != 0).then_some(first);
    let at_address = wanted.map_or(0, |first| first * PAGE_SIZE);
    match kind {
        Kind::Create
        | Kind::Off
        | Kind::Spawn
        | Kind::CreateHere
        | Kind::Copy
        | Kind::Become
        | Kind::Leave
        | Kind::Ask => {}
        Kind::Map if wanted.is_none() || is_valid(first, count) => {
            let expected = model.map(&world.fake, who, wanted, count, access);
            let answer = world.map(who, at_address, count, access);
            assert_eq!(answer, expected.map(|page| page * PAGE_SIZE));
        }
        // Only a program that is alone in its pot can have something of a device.
        Kind::MapDevice | Kind::Permit if !model.is_alone(who) => {}
        // Nothing is permitted to those at the other places.
        Kind::MapDevice if MORE_PLACES.contains(&who) => {}
        Kind::MapDevice if wanted.is_none() || is_valid(first, count) => {
            let (physical, count) = device(who, (second.0, address.1), count);
            let kind = if access == RW { COMBINE } else { REGISTERS };
            let pages = (physical, count, kind);
            let (expected, is_open) = model.map_device(&world.fake, who, wanted, pages);
            let answer = world.map_device(who, physical * PAGE_SIZE, count, kind, at_address);
            if is_open && answer == Err(Error::LimitReached) {
                return;
            }
            assert_eq!(answer, expected.map(|range| range.first * PAGE_SIZE));
            if let Ok(range) = expected {
                model.programs.get_mut(&who).unwrap().devices.push(range);
            }
        }
        Kind::Permit => {
            for _ in 0..=address.1 % 2 {
                let device = match second.0 % 8 {
                    3 => REFUSED,
                    4 => own_device(other),
                    _ => own_device(who),
                };
                let expected = model.give_device(&world.fake, who, device);
                let answer = world.give_device_at(who, device);
                assert_eq!(answer.map(|_| ()), expected);
                if let Ok(number) = answer {
                    model.add_driver(who, number, device);
                }
            }
        }
        Kind::Lend => {
            let count = 1 + count % MAX_DEVICE_PAGES;
            if wanted.is_none() || is_valid(first, count) {
                lend(world, model, who, wanted, count);
            }
        }
        Kind::LendMany => {
            for index in 0..70 {
                let count = 1 + index % MAX_DEVICE_PAGES;
                let Some(first) = lend(world, model, who, None, count) else {
                    break;
                };
                let page = first + index / 4 % count;
                assert_eq!(model.unmap(who, page, 1), Ok(()));
                assert_eq!(world.unmap(who, page * PAGE_SIZE, 1), Ok(()));
            }
        }
        Kind::Unmap if is_valid(first, count) => {
            let expected = model.unmap(who, first, count);
            assert_eq!(world.unmap(who, first * PAGE_SIZE, count), expected);
        }
        Kind::Share if is_valid(first, 1) => {
            let (first, count) = part(model, who, address, count);
            if !is_valid(first, count) {
                return;
            }
            let access = if access == RX { R } else { access };
            let expected = model.share(world, (who, other), (first, count), access);
            let answer = world.share(who, first * PAGE_SIZE, count, access, other);
            assert_eq!(answer.map(|_| ()), expected);
            if let Ok(number) = answer {
                assert!(model.seen.insert(number), "a number is used twice");
                model.shares.push(Share {
                    number,
                    owner: who,
                    borrower: other,
                    first,
                    count,
                    access,
                });
            }
        }
        Kind::MapShared if wanted.is_none() || is_valid(first, 1) => {
            // Mostly one for this program, and sometimes any that has ever existed.
            let mine = model.shares.iter().filter(|share| share.borrower == who);
            let mut numbers: Vec<_> = mine.map(|share| share.number).collect();
            if numbers.is_empty() || second.0 % 16 == 1 {
                numbers = model.seen.iter().copied().chain([0]).collect();
            }
            let number = numbers[usize::from(second.0 / 16) % numbers.len()];
            let expected = model.map_shared(&world.fake, who, number, wanted);
            assert_eq!(world.map_shared(who, number, at_address), expected);
        }
        Kind::Touch => {
            let borrowed = &model.programs[&who].borrowed;
            let (first, count) = if second.0 & 32 != 0 && !borrowed.is_empty() {
                // At most the memory of one share and the Pages around it.
                let range = &borrowed[usize::from(address.0) % borrowed.len()];
                let offset = u64::from(address.1) % (range.count + 1);
                (range.first + offset - 1, count)
            } else {
                part(model, who, address, count)
            };
            for page in first..first + count.min(80) {
                let address = page * PAGE_SIZE + u64::from(second.1) % PAGE_SIZE;
                let expected = model.touch(&world.fake, who, page, access);
                assert_eq!(world.touch(who, address, access), expected, "{page:#x}");
                let is_device = model.programs[&who].device_at(page).is_some();
                if expected && access == RW && !is_device {
                    let identity = model.find(who, page).unwrap().page.unwrap();
                    model.contents.insert(identity, marker + page);
                    assert!(world.fake.write(at(who), address, marker + page));
                }
            }
        }
        Kind::Fill if other != who && model.programs.contains_key(&other) => {
            let there = page(model, other, second);
            let (from, count) = part(model, who, address, count.min(64));
            if is_valid(there, count) {
                let (target, source) = ((other, there), (who, from));
                let expected = model.fill(&world.fake, target, source, count, access);
                let source = (who, from * PAGE_SIZE);
                let answer = world.fill(other, there * PAGE_SIZE, source, count, access);
                assert_eq!(answer, expected);
            }
        }
        Kind::EndDriver if model.programs[&who].lent.is_empty() => {}
        Kind::End | Kind::EndDriver => end_family(world, model, who),
        // An address that no request can name.
        _ if !is_valid(first, count) => {
            let answer = world.map(who, first * PAGE_SIZE, count, access);
            assert!(matches!(answer, Err(Error::InvalidArgument(_))));
        }
        // To copy from a program into itself, or into one that does not exist.
        _ => {}
    }
}

/// Asks for RAM for a device in both worlds. Returns the first Page if that succeeds.
fn lend(
    world: &mut World,
    model: &mut Model,
    who: usize,
    wanted: Option<u64>,
    count: u64,
) -> Option<u64> {
    let (expected, is_open) = model.lend(&world.fake, who, wanted, count);
    let at_address = wanted.map_or(0, |first| first * PAGE_SIZE);
    let answer = world.lend(who, count, at_address);
    if expected.is_ok() && is_open && answer == Err(Error::OutOfMemory) {
        return None;
    }
    let addresses = answer.map(|(address, _)| address);
    let (first, changed) = match expected {
        Ok(expected) => expected,
        Err(error) => {
            assert_eq!(addresses, Err(error));
            return None;
        }
    };
    assert_eq!(addresses, Ok(first * PAGE_SIZE));
    let (_, device) = answer.unwrap();
    let frame = world.device_frame(who, device).unwrap();
    model.programs.insert(who, changed);
    let program = model.programs.get_mut(&who).unwrap();
    program.lent.last_mut().unwrap().frame = frame;
    let number = model.driver_at(who).unwrap();
    let ranges = &mut model.drivers.get_mut(&number).unwrap().ranges;
    ranges.push((frame, count));
    Some(first)
}

/// Says that a device is off: mostly for a program that has ended, and sometimes for one that
/// runs, one whose device is off already, or a number that means nothing.
fn turn_off(world: &mut World, model: &mut Model, (kind, choice): (u8, u16)) {
    let ended = |driver: &Driver| driver.place.is_none();
    let drivers = model.drivers.iter();
    let good = drivers.filter(|(_, driver)| ended(driver) || kind.is_multiple_of(4));
    let good: Vec<u64> = match kind % 8 {
        1 => model.off.clone(),
        2 => vec![FIRST_NUMBER, 5000 + world.driver_count],
        _ => good.map(|(number, _)| *number).collect(),
    };
    let Some(index) = usize::from(choice).checked_rem(good.len()) else {
        return;
    };
    let expected = model.device_is_off(good[index]);
    let answer = world.device_is_off(good[index]);
    assert_eq!(answer, expected);
}

/// Makes a program at a place, unless there is one.
fn create(world: &mut World, model: &mut Model, who: usize, limits: [u64; 4]) {
    let index = PLACES.iter().position(|&place| place == who).unwrap();
    let limit = limits[index];
    if model.ended.iter().any(|ended| ended.place == who) {
        return;
    }
    let expected = if model.programs.contains_key(&who) {
        Err(Error::AlreadyExists)
    } else if model.room(&world.fake).fits(1, 5, 66) {
        Ok(())
    } else {
        Err(Error::OutOfMemory)
    };
    assert_eq!(world.create(who, limit), expected);
    if expected.is_err() {
        return;
    }
    let program = Program {
        limit,
        pot: who,
        ..Program::default()
    };
    model.programs.insert(who, program.clone());
    if who == 0 {
        let changed = Program {
            archive: u64::from(ARCHIVE_PAGES),
            ..program
        };
        let expected = model.check(&world.fake, who, &changed, changed.archive);
        let answer = world.checked(|world| {
            let memory = &mut world.memory;
            memory.add_archive(&mut world.fake, at(who), ARCHIVE_PAGES)
        });
        assert_eq!(answer, expected);
        if answer.is_ok() {
            model.programs.insert(who, changed);
        }
    }
}

/// Ends a program with its family, and takes out of the pots and limits what nobody can ask
/// for any more.
fn end_family(world: &mut World, model: &mut Model, root: usize) {
    let mut family = vec![root];
    let mut next = 0;
    while let Some(&creator) = family.get(next) {
        let made = model.programs.iter();
        let made = made.filter(|(_, program)| program.creator == Some(creator));
        family.extend(made.map(|(who, _)| *who));
        next += 1;
    }
    // Those that a program has made go first.
    for who in family.into_iter().rev() {
        while let Some(index) = model.ended.iter().position(|e| e.creator == who) {
            let ended = model.ended.remove(index);
            leave_pot(world, ended.pot);
        }
        while let Some(index) = model.waiting.iter().position(|&w| w == who) {
            model.waiting.remove(index);
            count_less(world, model, who, 80);
        }
        let program = model.programs[&who].clone();
        assert_eq!(program.given, 0);
        model.end(who);
        world.end(who);
        match program.creator {
            Some(creator) if program.pot != who => {
                if who == root {
                    model.ended.push(Ended {
                        place: who,
                        pot: program.pot,
                        creator,
                    });
                } else {
                    leave_pot(world, program.pot);
                }
            }
            Some(creator) => {
                if who == root {
                    count_less(world, model, creator, program.limit - 80);
                    model.waiting.push(creator);
                } else {
                    count_less(world, model, creator, program.limit);
                }
            }
            None => {}
        }
    }
}

/// Takes an ended program out of the pot whose first program is at `pot`.
fn leave_pot(world: &mut World, pot: usize) {
    world.memory.leave_pot(at(pot));
    world.check();
}

/// Counts less for the programs that `creator` has created.
fn count_less(world: &mut World, model: &mut Model, creator: usize, pages: u64) {
    model.programs.get_mut(&creator).unwrap().given -= pages;
    world.memory.count_less(at(creator), pages);
    world.check();
}

/// Takes one of the ended programs out of its pot.
fn leave(world: &mut World, model: &mut Model, choice: u16) {
    if let Some(index) = usize::from(choice).checked_rem(model.ended.len()) {
        let ended = model.ended.remove(index);
        leave_pot(world, ended.pot);
    }
}

/// Asks for one of the results that wait.
fn ask(world: &mut World, model: &mut Model, choice: u16) {
    if let Some(index) = usize::from(choice).checked_rem(model.waiting.len()) {
        let creator = model.waiting.remove(index);
        count_less(world, model, creator, 80);
    }
}

/// Makes a program that another one creates, with a limit of its own.
fn spawn(world: &mut World, model: &mut Model, who: usize, place: u16, choice: u16) {
    let is_copy = |program: &Program| program.copying.is_some();
    if model.programs.get(&who).is_none_or(is_copy) {
        return;
    }
    let Some(child) = model.free_place(place) else {
        return;
    };
    let limit = CHILD_LIMITS[usize::from(choice) % CHILD_LIMITS.len()];
    let expected = if limit > model.pot_left(model.programs[&who].pot) {
        Err(Error::LimitReached)
    } else if model.room(&world.fake).fits(1, 5, 66) {
        Ok(())
    } else {
        Err(Error::OutOfMemory)
    };
    assert_eq!(world.create_for(Some(who), child, limit), expected);
    if expected.is_ok() {
        let program = Program {
            limit,
            pot: child,
            creator: Some(who),
            ..Program::default()
        };
        model.programs.insert(child, program);
        model.programs.get_mut(&who).unwrap().given += limit;
    }
}

/// Makes a program in the pot of `who`, and returns its place.
fn create_here(world: &mut World, model: &mut Model, who: usize, place: u16) -> Option<usize> {
    if !model.is_free_to_copy(who) {
        return None;
    }
    let member = model.free_place(place)?;
    let pot = model.programs[&who].pot;
    let expected = if model.pot_left(pot) >= 80 && model.room(&world.fake).fits(1, 5, 66) {
        Ok(())
    } else {
        Err(Error::OutOfMemory)
    };
    assert_eq!(world.create_here(member, who), expected);
    expected.ok()?;
    let program = Program {
        pot,
        creator: Some(who),
        ..Program::default()
    };
    model.programs.insert(member, program);
    Some(member)
}

/// Does one `copy` request: mostly the next one of a copy that is not complete, and otherwise
/// the first one of a new copy.
fn copy(
    world: &mut World,
    model: &mut Model,
    who: usize,
    (kind, choice): (u8, u16),
    place: u16,
    marker: u64,
) {
    let programs = model.programs.iter();
    let copies: Vec<_> = programs
        .filter(|(_, program)| program.copying.is_some())
        .map(|(who, _)| *who)
        .collect();
    let target = if !copies.is_empty() && kind % 4 != 0 {
        copies[usize::from(choice) % copies.len()]
    } else {
        let originals: Vec<_> = model
            .programs
            .keys()
            .copied()
            .filter(|&who| model.is_free_to_copy(who))
            .collect();
        if originals.is_empty() {
            return;
        }
        let who = if originals.contains(&who) && kind & 16 != 0 {
            who
        } else {
            originals[usize::from(choice) % originals.len()]
        };
        // Sometimes a range that one request cannot copy, and one that the copy lacks.
        if kind % 8 == 1 || kind % 8 == 6 {
            for _ in 0..1 + kind / 128 {
                let expected = model.map(&world.fake, who, None, 256, RW);
                let answer = world.map(who, 0, 256, RW);
                assert_eq!(answer, expected.map(|page| page * PAGE_SIZE));
            }
        }
        if kind & 64 != 0 {
            borrow(world, model, who, choice);
        }
        // Something to copy that has contents.
        for number in 0..usize::from(kind % 3) {
            let own = model.programs[&who].own.iter();
            let writable: Vec<_> = own.filter(|(_, access)| **access == RW).collect();
            if let Some(index) = usize::from(choice).checked_rem(writable.len()) {
                let page = *writable[(index + 7 * number) % writable.len()].0;
                assert!(world.write(who, page * PAGE_SIZE, marker + page));
                model.contents.insert((who, page), marker + page);
            }
        }
        let Some(target) = create_here(world, model, who, place) else {
            return;
        };
        let first = model.programs[&who].own.keys().next().copied();
        let first = first.map_or(STACK, |first| first.min(STACK));
        assert_eq!(world.memory.first_to_copy(at(who)), Some(first));
        model.programs.get_mut(&target).unwrap().copying = Some((who, first));
        target
    };
    copy_step(world, model, target);
}

/// Has one of the other programs share a Page with `who`, and maps it, if that works.
fn borrow(world: &mut World, model: &mut Model, who: usize, choice: u16) {
    let lenders = model.programs.iter();
    let lenders: Vec<_> = lenders
        .filter(|(other, program)| **other != who && !program.own.is_empty())
        .filter(|(_, program)| program.copying.is_none())
        .map(|(other, program)| (*other, program.own.keys().next().copied().unwrap()))
        .collect();
    let Some(index) = usize::from(choice).checked_rem(lenders.len()) else {
        return;
    };
    let (owner, first) = lenders[index];
    let expected = model.share(world, (owner, who), (first, 1), R);
    let answer = world.share(owner, first * PAGE_SIZE, 1, R, who);
    assert_eq!(answer.map(|_| ()), expected);
    let Ok(number) = answer else {
        return;
    };
    assert!(model.seen.insert(number), "a number is used twice");
    model.shares.push(Share {
        number,
        owner,
        borrower: who,
        first,
        count: 1,
        access: R,
    });
    let expected = model.map_shared(&world.fake, who, number, None);
    assert_eq!(world.map_shared(who, number, 0), expected);
}

/// Does the next `copy` request for an incomplete copy.
fn copy_step(world: &mut World, model: &mut Model, target: usize) {
    let program = model.programs[&target].clone();
    let (source, start) = program.copying.unwrap();
    let original = &model.programs[&source];
    // What would be there if the request got to the end.
    let mut full = program.clone();
    full.own.extend(original.own.range(start..));
    let pages = full.own.len() - program.own.len();
    let tables_more = tables(full.pages()).len() - tables(program.pages()).len();
    let has_ranges = full.ranges() <= MAX_RANGES;
    let has_limit = model.fits_pot(target, &full);
    let room = model.room(&world.fake);
    let has_ram = room.fits(0, tables_more as u64, pages as u64);
    let stack = (STACK..STACK + 64).filter(|&page| page >= start).count() as u64;
    let cost = full.used() - program.used() + stack;

    let answer = world.copy(target, source, start);
    let next = match answer {
        Ok(next) => next,
        Err(Error::LimitReached) => return assert!(!has_ranges, "there are ranges left"),
        Err(Error::OutOfMemory) => return assert!(!has_limit || !has_ram, "there is room"),
        Err(error) => return assert_eq!(Err::<(), _>(error), Ok(()), "copy fails"),
    };
    if has_ranges && has_limit && has_ram && cost <= 256 {
        assert_eq!(next, None, "all that is left fits into one request");
    }
    let end = next.unwrap_or(u64::MAX);
    let copied: Vec<_> = model.programs[&source]
        .own
        .range(start..end)
        .map(|(&page, &access)| (page, access))
        .collect();
    let changed = model.programs.get_mut(&target).unwrap();
    changed.own.extend(copied.iter().copied());
    changed.copying = next.map(|next| (source, next));
    assert!(changed.ranges() <= MAX_RANGES);
    let stack = (STACK..STACK + 64).filter(|&page| (start..end).contains(&page));
    for page in copied.iter().map(|&(page, _)| page).chain(stack) {
        let address = page * PAGE_SIZE;
        let value = model.value((source, page));
        model.contents.insert((target, page), value);
        let is_used = world.memory.page(at(source), address).is_some();
        if page < STACK && !is_used {
            let is_there = world.memory.page(at(target), address).is_some();
            assert!(!is_there, "a Page that was never used, {page:#x}");
        } else {
            assert_eq!(world.read(target, address), Some(value), "{page:#x}");
        }
    }
}

/// Puts a new program in the place of another one of its pot.
fn replace(world: &mut World, model: &mut Model, choice: u16) {
    let mut pairs = Vec::new();
    for (&who, program) in &model.programs {
        for (&from, other) in &model.programs {
            let is_pair = who != from && program.pot == other.pot;
            let are_free = || model.is_free_to_copy(who) && model.is_free_to_copy(from);
            if is_pair && are_free() && model.is_new(from) {
                pairs.push((who, from));
            }
        }
    }
    let Some(index) = usize::from(choice).checked_rem(pairs.len()) else {
        return;
    };
    let (who, from) = pairs[index];
    // What it has not finished to copy ends before.
    let is_unfinished = |program: &Program| program.copying.is_some_and(|(of, _)| of == who);
    let unfinished: Vec<_> = model
        .programs
        .iter()
        .filter(|(_, program)| is_unfinished(program))
        .map(|(copy, _)| *copy)
        .collect();
    for copy in unfinished {
        end_family(world, model, copy);
    }
    world.strip(who);
    world.adopt(who, from);
    model.end_shares(|share| share.owner == who);
    let new = model.programs.remove(&from).unwrap();
    let old = model.programs.get_mut(&who).unwrap();
    old.own = new.own;
    old.borrowed.clear();
    for (owner, page) in model.contents.keys().copied().collect::<Vec<_>>() {
        if owner == who {
            model.contents.remove(&(owner, page));
        }
    }
    for (owner, page) in model.contents.keys().copied().collect::<Vec<_>>() {
        if owner == from {
            let value = model.contents.remove(&(from, page)).unwrap();
            model.contents.insert((who, page), value);
        }
    }
    model.forget_contents();
}

/// Runs a sequence. Two of the programs may not share with each other. At first, the last
/// one uses `held` pieces of device memory, and `ended` programs with a device have come and gone.
fn run((chunks, has_iommu): (usize, bool), limits: [u64; 4], held: u64, ended: usize, ops: &[Op]) {
    let refused = has_iommu.then_some(&[REFUSED][..]);
    with_all(chunks, &DEVICES, refused, |world| {
        let mut model = Model {
            has_iommu,
            ..Model::default()
        };
        for (place, start, pages) in GRANTS {
            world.permit(place, start * PAGE_SIZE, pages);
        }
        let all = || PLACES.into_iter().chain(MORE_PLACES);
        for a in all() {
            for b in all() {
                if a < b && (a, b) != (1, 64) {
                    world.befriend(a, b);
                }
            }
        }
        for who in PLACES.into_iter().take(3) {
            create(world, &mut model, who, limits);
        }
        model.compare(world);
        for number in 0..ended {
            let who = PLACES[3];
            create(world, &mut model, who, [PLENTY; 4]);
            let Ok(driver) = world.give_device(who) else {
                break;
            };
            model.add_driver(who, driver, own_device(who));
            if number % 8 == 0 {
                lend(world, &mut model, who, None, 1);
            }
            model.end(who);
            world.end(who);
            model.compare(world);
        }
        // Something to share from the start.
        for who in PLACES {
            if model.programs.contains_key(&who) {
                let expected = model.map(&world.fake, who, None, 12, RW);
                let answer = world.map(who, 0, 12, RW);
                assert_eq!(answer, expected.map(|page| page * PAGE_SIZE));
            }
        }
        if held > 0 {
            let who = PLACES[3];
            create(world, &mut model, who, limits);
            for piece in 0..held {
                if !model.programs.contains_key(&who) {
                    break;
                }
                let pages = (0x8_1000 + piece * 257 % (63 * 256), 1, COMBINE);
                let (expected, _) = model.map_device(&world.fake, who, None, pages);
                let answer = world.map_device(who, pages.0 * PAGE_SIZE, 1, COMBINE, 0);
                assert_eq!(answer, expected.map(|range| range.first * PAGE_SIZE));
                let program = model.programs.get_mut(&who).unwrap();
                program.devices.extend(expected.ok());
            }
            model.compare(world);
        }
        for (op, number) in ops.iter().zip(1..) {
            step(world, &mut model, op, limits, number << 40);
            model.compare(world);
        }
        while let Some(&who) = model.programs.keys().next() {
            // Also sometimes a program before those that have made it.
            end_family(world, &mut model, who);
            model.compare(world);
        }
        while !model.ended.is_empty() {
            leave(world, &mut model, 0);
        }
        while !model.waiting.is_empty() {
            ask(world, &mut model, 0);
        }
        for number in model.drivers.keys().copied().collect::<Vec<_>>() {
            let expected = model.device_is_off(number);
            assert_eq!(world.device_is_off(number), expected);
            model.compare(world);
        }
        world.assert_all_free();
    });
}

/// How many sequences a test run tries, unless the variable `ROOT_CASES` says otherwise.
const CASES: u32 = 130;

/// Reads the variable `ROOT_CASES`.
fn cases() -> u32 {
    let cases = std::env::var("ROOT_CASES").ok();
    cases.map_or(CASES, |cases| cases.parse().unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn random_sequences_follow_the_model(
        // An empty program takes 20 chunks.
        chunks in prop_oneof![50..100_usize, 90..250_usize, 250..500_usize],
        has_iommu in any::<bool>(),
        limits in prop::array::uniform4(prop_oneof![
            1 => 80..120_u64,
            2 => 120..500_u64,
            3 => Just(PLENTY),
        ]),
        held in prop_oneof![3 => Just(0), 2 => 55..=63_u64],
        ended in prop_oneof![3 => Just(0), 1 => 13..=16_usize],
        ops in prop::collection::vec(op(), 1..120),
    ) {
        run((chunks, has_iommu), limits, held, ended, &ops);
    }
}
