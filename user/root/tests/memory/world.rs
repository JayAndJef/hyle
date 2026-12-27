//! A computer with a memory server, and programs that use it.

use std::collections::{BTreeMap, BTreeSet};

use abi::UntypedBlock;
use protocol::memory::{
    Access, Answer, DEVICE_END, DeviceAccess, DeviceAddress, DeviceRange, Limit, NUMBER, PAGE_SIZE,
    Request, STACK_START,
};
use protocol::programs::{FillRange, MAX_DEVICE_PROGRAMS, SourceAddress};
use protocol::{Error, Message, ProgramNumber, TypedAnswer, TypedRequest, pci};
use root::fake::{ChunkState, Fake, Object};
use root::frames::ChunkNote;
use root::machine::{Frame, Machine, Parts, Place};
use root::memory::{
    DriverNote, Fill, FrameNote, Memory, Others, Outcome, PAGES_PER_STEP, Program, Sizes, Storage,
};

/// The access for reading.
pub const R: Access = Access::Read;
/// The access for reading and writing.
pub const RW: Access = Access::ReadWrite;
/// The access for reading and executing.
pub const RX: Access = Access::ReadExecute;

/// A limit that no test reaches by accident.
pub const PLENTY: u64 = 1_000_000;

/// How many Pages a device counts for its driver.
pub const DEVICE: u64 = 12;

/// The program at a place with this number has the number of the place + this.
pub const FIRST_NUMBER: u64 = 1000;

/// The memory of a screen, where the processor collects writes.
pub const COMBINE: DeviceAccess = DeviceAccess::Combine;
/// The registers of a device.
pub const REGISTERS: DeviceAccess = DeviceAccess::Registers;

/// What the process server knows about the programs.
#[derive(Default)]
pub struct Friends {
    /// Who may share memory with whom, both in both directions.
    pub pairs: BTreeSet<(usize, usize)>,
    /// Which device memory which program may use.
    pub grants: Vec<(usize, DeviceRange)>,
}

impl Others for Friends {
    fn find(&self, caller: Place, program: u64) -> Option<Place> {
        let other = usize::try_from(program.checked_sub(FIRST_NUMBER)?).ok()?;
        let pair = (caller.index().min(other), caller.index().max(other));
        self.pairs.contains(&pair).then(|| Place::new(other))?
    }

    fn may_use(&self, caller: Place, range: DeviceRange) -> bool {
        self.grants.iter().any(|(program, grant)| {
            let has_start = grant.address().get() <= range.address().get();
            *program == caller.index() && has_start && range.end() <= grant.end()
        })
    }
}

/// RAM that a device can use. If nothing limits the device, that is so until somebody says that it
/// is off. Otherwise it is so until the range is gone.
#[derive(Clone, Copy, Debug)]
pub struct Lent {
    /// The number of the program that has asked for it.
    pub driver: u64,
    /// The place of this program.
    pub index: usize,
    /// Where the program has got it.
    pub address: u64,
    /// Where it is for the device.
    pub device: u64,
    /// The first frame.
    pub frame: Frame,
    /// How many Pages it has.
    pub pages: u64,
}

/// The computer.
pub struct World<'a> {
    /// The memory server.
    pub memory: Memory<'a>,
    /// The kernel on paper.
    pub fake: Fake,
    /// Who may share with whom.
    pub friends: Friends,
    /// The number of each program with a device, by its place.
    pub drivers: BTreeMap<usize, u64>,
    /// How many programs have got a device so far.
    pub driver_count: u64,
    /// The number of a program of which something is left, although its memory is gone.
    pub ending: Option<u64>,
    /// All RAM that devices can still use, also of programs that are gone.
    pub lent: Vec<Lent>,
    /// Whether all notes are checked after each step.
    pub is_checked: bool,
}

/// Runs a test on a computer with this much RAM and an archive of 3 Pages.
pub fn with_ram(chunks: usize, test: impl FnOnce(&mut World)) {
    with_devices(chunks, &[], test);
}

/// The same, on a computer with an IOMMU that cannot limit the devices at some PCI places.
pub fn with_iommu(chunks: usize, refused: &[u16], test: impl FnOnce(&mut World)) {
    with_all(chunks, &[], Some(refused), test);
}

/// Does the same test on a computer without an IOMMU, and on one with it.
pub fn with_both(chunks: usize, test: impl Fn(&mut World)) {
    with_ram(chunks, &test);
    with_iommu(chunks, &[], &test);
}

/// The same as [`with_ram`], on a computer with this device memory too: the start and the size of
/// each Untyped, in the order of their addresses.
pub fn with_devices(chunks: usize, devices: &[(u64, u64)], test: impl FnOnce(&mut World)) {
    with_all(chunks, devices, None, test);
}

/// Runs a test on a computer with all of this. `refused` is there if it has an IOMMU, and says
/// which devices that cannot limit.
pub fn with_all(
    chunks: usize,
    devices: &[(u64, u64)],
    refused: Option<&[u16]>,
    test: impl FnOnce(&mut World),
) {
    let devices: Vec<_> = devices
        .iter()
        .map(|&(start, size)| UntypedBlock { start, size })
        .collect();
    let sizes = Sizes::new(chunks).unwrap();
    let memory = Memory::new(Storage {
        chunks: &mut vec![ChunkNote::EMPTY; sizes.chunks],
        frames: &mut vec![FrameNote::EMPTY; sizes.frames],
        // More than a computer with so little RAM would have.
        programs: &mut vec![Program::EMPTY; 128],
        drivers: &mut vec![DriverNote::EMPTY; MAX_DEVICE_PROGRAMS],
    })
    .map(|mut memory| {
        let mut fake = Fake::new(chunks, 3);
        memory.add_devices(&devices);
        fake.add_devices(&devices);
        if let Some(refused) = refused {
            let refused: Vec<_> = refused.iter().map(|&place| pci::Place(place)).collect();
            fake.add_iommu(&refused);
        }
        test(&mut World {
            memory,
            fake,
            friends: Friends::default(),
            drivers: BTreeMap::new(),
            driver_count: 0,
            ending: None,
            lent: Vec::new(),
            is_checked: true,
        });
    });
    assert!(memory.is_some());
}

/// Returns the place with this index.
pub fn at(index: usize) -> Place {
    Place::new(index).unwrap()
}

impl World<'_> {
    /// Checks all notes, unless a test has switched that off.
    pub fn check(&self) {
        if self.is_checked {
            self.memory.check(&self.fake);
            self.check_lent();
            self.check_reached();
        }
    }

    /// Checks the promise about devices that the kernel limits: each one reaches only RAM of the
    /// program that has it now, at the address that this program knows. Nobody else can use this
    /// RAM.
    fn check_reached(&self) {
        let mut frames = BTreeSet::new();
        for device in self.fake.connected() {
            let mut owners = self.drivers.keys();
            let owner = owners.find(|index| self.memory.device(at(**index)) == Some(device));
            let owner = *owner.expect("a program that has this device");
            for (address, frame) in self.fake.reached(device) {
                assert!(frames.insert(frame), "two devices reach {frame:?}");
                assert_eq!(self.fake.object(frame), Some(Object::Page));
                let mut lent = self.lent.iter().filter(|lent| lent.index == owner);
                let lent = lent.find(|lent| {
                    (lent.device..lent.device + lent.pages * PAGE_SIZE).contains(&address)
                });
                let lent = lent.expect("a range for this device");
                let offset = address - lent.device;
                let page = u32::try_from(offset / PAGE_SIZE).unwrap();
                assert_eq!(frame.0, lent.frame.0 + page);
                let users: Vec<_> = self.fake.users(frame).collect();
                assert_eq!(users, [(at(owner), lent.address + offset, RW)]);
            }
        }
    }

    /// Returns the frame that the device of a program finds at an address.
    pub fn device_frame(&self, index: usize, address: u64) -> Option<Frame> {
        if !self.fake.has_iommu() {
            return Some(frame_at(address));
        }
        let mut reached = self.fake.reached(self.memory.device(at(index))?);
        let found = reached.find(|(start, _)| *start == address);
        found.map(|(_, frame)| frame)
    }

    /// Checks the promise about RAM that a device can still use: nobody but the program that has
    /// asked for it can use it, and nothing else is made of it.
    fn check_lent(&self) {
        let mut frames = BTreeSet::new();
        for lent in &self.lent {
            for page in 0..lent.pages {
                let frame = Frame(lent.frame.0 + u32::try_from(page).unwrap());
                assert!(frames.insert(frame), "{frame:?} is there for two ranges");
                let chunk = usize::try_from(frame.0 / 4).unwrap();
                let is_page = match self.fake.chunks()[chunk] {
                    ChunkState::Free => true,
                    ChunkState::CapTable(_) | ChunkState::CopyTable => false,
                    ChunkState::Split(Parts::Halves) => {
                        self.fake.object(Frame(frame.0 & !1)).is_none()
                    }
                    ChunkState::Split(Parts::Quarters) => {
                        matches!(self.fake.object(frame), None | Some(Object::Page))
                    }
                };
                assert!(is_page, "{frame:?} is no Page, but a device can use it");
            }
        }
        if frames.is_empty() {
            return;
        }
        for place in self.fake.places() {
            for (address, frame, _) in self.fake.mapped(place) {
                if frames.contains(&frame) {
                    let is_right = |lent: &Lent| {
                        let offset = address.wrapping_sub(lent.address);
                        lent.index == place.index()
                            && self.drivers.get(&lent.index) == Some(&lent.driver)
                            && offset < lent.pages * PAGE_SIZE
                            && u64::from(frame.0) == u64::from(lent.frame.0) + offset / PAGE_SIZE
                    };
                    let is_right = self.lent.iter().any(is_right);
                    assert!(is_right, "{place:?} has a Page of a device at {address:#x}");
                }
            }
        }
    }

    /// Makes a program the driver of a device that belongs to its place, and returns the number by
    /// which [`device_is_off`](Self::device_is_off) knows it.
    pub fn give_device(&mut self, index: usize) -> Result<u64, Error> {
        self.give_device_at(index, 0x100 + u16::try_from(index).unwrap())
    }

    /// The same, for the device at a PCI place.
    pub fn give_device_at(&mut self, index: usize, device: u16) -> Result<u64, Error> {
        // A number is never used again, although the place is.
        let number = 5000 + self.driver_count;
        let is_there = self.memory.object_frames(at(index)).is_some();
        let used = is_there.then(|| self.used(index));
        let is_limited = self.checked(|world| {
            let is_ending = |number| world.ending == Some(number);
            let is_limited = world.memory.give_device(
                &mut world.fake,
                at(index),
                ProgramNumber::new(number).unwrap(),
                pci::Place(device),
                is_ending,
            )?;
            world.drivers.insert(index, number);
            Ok(is_limited)
        })?;
        assert_eq!(is_limited, self.fake.has_iommu());
        let is_connected = self.fake.connected().any(|one| one == pci::Place(device));
        assert_eq!(is_connected, is_limited);
        assert_eq!(self.fake.reached(pci::Place(device)).count(), 0);
        assert_eq!(self.memory.device(at(index)), Some(pci::Place(device)));
        assert_eq!(Some(self.used(index) - DEVICE), used);
        self.driver_count += 1;
        Ok(number)
    }

    /// Asks for RAM for a device at an address, or at any if that is 0. Returns the address, and
    /// the one for the device. If it succeeds, all Pages have to be there, one behind the other
    /// for both, and empty.
    pub fn lend(&mut self, index: usize, pages: u64, address: u64) -> Result<(u64, u64), Error> {
        let [found, device] = self.checked(|world| {
            let words = [pages, address, 0, 0];
            let answer = world.send(index, protocol::memory::DEVICE_PAGES, words)?;
            let [address, device, zeros @ ..] = answer;
            assert_eq!(zeros, [0; 2]);
            world.lent.push(Lent {
                driver: world.drivers[&index],
                index,
                address,
                device,
                frame: world.device_frame(index, device).unwrap(),
                pages,
            });
            Ok([address, device])
        })?;
        assert!(address == 0 || address == found);
        assert!(found.is_multiple_of(PAGE_SIZE) && device.is_multiple_of(PAGE_SIZE));
        assert!(device + pages * PAGE_SIZE <= DEVICE_END);
        for offset in (0..pages).map(|page| page * PAGE_SIZE) {
            for access in [R, RW] {
                let frame = self.fake.reach(at(index), found + offset, access);
                assert!(frame.is_some());
                assert_eq!(frame, self.device_frame(index, device + offset));
            }
            assert_eq!(self.fake.reach(at(index), found + offset, RX), None);
            assert_eq!(self.fake.read(at(index), found + offset), Some(0));
        }
        Ok((found, device))
    }

    /// Promises that a device writes to no RAM any more, and returns the answer.
    pub fn device_is_off(&mut self, number: u64) -> Result<u64, Error> {
        let pages = self.checked(|world| world.memory.device_is_off(&mut world.fake, number))?;
        self.lent.retain(|lent| lent.driver != number);
        self.check();
        Ok(pages)
    }

    /// Makes a program. It gets a Thread and objects like a real one.
    pub fn create(&mut self, index: usize, limit: u64) -> Result<(), Error> {
        self.create_for(None, index, limit)
    }

    /// The same, for a program that another one has created.
    pub fn create_for(
        &mut self,
        creator: Option<usize>,
        index: usize,
        limit: u64,
    ) -> Result<(), Error> {
        let limit = Limit::new(limit).unwrap();
        self.checked(|world| {
            let (place, creator) = (at(index), creator.map(at));
            world.memory.create(&mut world.fake, place, limit, creator)
        })?;
        let frames = self.memory.object_frames(at(index)).unwrap();
        self.fake.make_other(frames.thread);
        self.fake.make_other(frames.objects);
        self.check();
        Ok(())
    }

    /// Makes a program in the pot of `member`, with a Thread and objects like a real one.
    pub fn create_here(&mut self, index: usize, member: usize) -> Result<(), Error> {
        self.checked(|world| {
            let (place, member) = (at(index), at(member));
            world.memory.create_here(&mut world.fake, place, member)
        })?;
        let frames = self.memory.object_frames(at(index)).unwrap();
        self.fake.make_other(frames.thread);
        self.fake.make_other(frames.objects);
        self.check();
        Ok(())
    }

    /// Returns what counts for one program.
    pub fn own(&self, index: usize) -> u64 {
        self.memory.used_pages(at(index))
    }

    /// Does one `copy` request, and checks that it has copied at most 256 Pages, with the
    /// PageTables and the Pages of the stack.
    pub fn copy(&mut self, target: usize, source: usize, start: u64) -> Result<Option<u64>, Error> {
        let before = self.own(target);
        let next = self.checked(|world| {
            let (target, source) = (at(target), at(source));
            world.memory.copy(&mut world.fake, target, source, start)
        })?;
        assert!(
            next.is_none_or(|next| next > start),
            "no progress: {next:?}"
        );
        let pages = |address| address / PAGE_SIZE;
        let stack = pages(STACK_START)..pages(STACK_START) + 64;
        let stack = stack.filter(|&page| page >= start && next.is_none_or(|next| page < next));
        let copied = self.own(target) - before + stack.count() as u64;
        assert!(copied <= 256, "one request has copied {copied} Pages");
        Ok(next)
    }

    /// Repeats `copy` from `start` on until the copy is complete, and returns how many
    /// requests that took.
    pub fn copy_from(&mut self, target: usize, source: usize, start: u64) -> Result<u64, Error> {
        let mut start = Some(start);
        let mut calls = 0;
        while let Some(from) = start {
            start = self.copy(target, source, from)?;
            calls += 1;
            assert!(calls < 10_000, "the copy never ends");
        }
        Ok(calls)
    }

    /// The same, from the first Page on.
    pub fn copy_all(&mut self, target: usize, source: usize) -> Result<u64, Error> {
        let start = self.memory.first_to_copy(at(source)).unwrap();
        self.copy_from(target, source, start)
    }

    /// Destroys the Thread and the objects of a program, and empties it in as many steps as
    /// it takes. Returns how many.
    pub fn strip(&mut self, index: usize) -> u64 {
        let frames = self.memory.object_frames(at(index)).unwrap();
        self.fake.clear(frames.thread);
        self.fake.clear(frames.objects);
        let mut steps = 0;
        loop {
            let before = self.memory.free_pages();
            let is_done = self.memory.strip(&mut self.fake, at(index));
            self.check();
            assert!(self.memory.free_pages() - before <= PAGES_PER_STEP);
            steps += 1;
            assert!(steps < 10_000, "strip never ends");
            if is_done {
                return steps;
            }
        }
    }

    /// Puts the new program at `from` in the place of the stripped one at `index`.
    pub fn adopt(&mut self, index: usize, from: usize) {
        let frames = self.memory.object_frames(at(from));
        let adopted = self.memory.adopt(&mut self.fake, at(index), at(from));
        assert_eq!(adopted, Some(()));
        self.check();
        assert_eq!(self.memory.object_frames(at(index)), frames);
        assert_eq!(self.memory.object_frames(at(from)), None);
        assert_eq!(self.own(from), 0);
        assert!(self.fake.is_empty(at(from)), "something is left");
    }

    /// Ends a program in as many steps as it takes, like the module for programs.
    pub fn end(&mut self, index: usize) {
        if let Some(frames) = self.memory.object_frames(at(index)) {
            self.fake.clear(frames.thread);
            self.fake.clear(frames.objects);
        }
        // After each step, the notes agree with the kernel, and no step does too much.
        let device = self.memory.device(at(index));
        loop {
            let before = self.memory.free_pages();
            let mapped = self.device_pages(index).len();
            let is_gone = self.memory.end(&mut self.fake, at(index));
            // The first step takes the device away.
            assert!(self.fake.connected().all(|one| Some(one) != device));
            if self.fake.has_iommu() {
                self.lent.retain(|lent| lent.index != index);
            }
            self.check();
            let taken = (mapped - self.device_pages(index).len()) as u64;
            assert!(self.memory.free_pages() - before + taken <= PAGES_PER_STEP);
            if is_gone {
                break;
            }
        }
        self.drivers.remove(&index);
        self.check();
        assert!(self.fake.is_empty(at(index)));
        assert_eq!(self.device_pages(index), []);
    }

    /// Lets two programs share memory with each other.
    pub fn befriend(&mut self, a: usize, b: usize) {
        self.friends.pairs.insert((a.min(b), a.max(b)));
    }

    /// Lets a program use device memory, as `give_memory` does.
    pub fn permit(&mut self, index: usize, address: u64, pages: u64) {
        let range = DeviceRange::new(DeviceAddress::new(address).unwrap(), pages).unwrap();
        self.friends.grants.push((index, range));
    }

    /// Asks for a range of device memory at an address, or at any if that is 0, and returns
    /// its address. If it succeeds, all Pages have to be there.
    pub fn map_device(
        &mut self,
        index: usize,
        physical: u64,
        pages: u64,
        kind: DeviceAccess,
        address: u64,
    ) -> Result<u64, Error> {
        let before = self.device_pages(index).len() as u64;
        let words = [physical, pages | (kind.number() << 32), address, 0];
        let answer = self.ask(index, protocol::memory::MAP_DEVICE, words)?;
        let [found, zeros @ ..] = answer;
        assert_eq!(zeros, [0; 3]);
        assert!(address == 0 || address == found);
        for offset in (0..pages).map(|page| page * PAGE_SIZE) {
            let page = self.fake.device_page(at(index), found + offset);
            assert_eq!(page, Some((physical + offset, kind)));
        }
        assert_eq!(self.device_pages(index).len() as u64, before + pages);
        Ok(found)
    }

    /// Returns the Pages of devices that a program can use: the address, the physical address
    /// and the kind of each, in the order of the addresses.
    pub fn device_pages(&self, index: usize) -> Vec<(u64, u64, DeviceAccess)> {
        let mappings = self.fake.device_mappings();
        let mut pages: Vec<_> = mappings
            .filter(|(place, ..)| *place == at(index))
            .map(|(_, address, physical, kind)| (address, physical, kind))
            .collect();
        pages.sort_by_key(|(address, ..)| *address);
        pages
    }

    /// Does something, and checks all notes afterwards. If it fails, nothing may have
    /// changed.
    pub fn checked<T>(
        &mut self,
        action: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let before = (self.fake.actions(), self.memory.free_pages());
        let notes = self.is_checked.then(|| self.memory.notes());
        let result = action(self);
        if result.is_err() {
            let after = (self.fake.actions(), self.memory.free_pages());
            assert_eq!(before, after, "a failed request has changed something");
            let after = self.is_checked.then(|| self.memory.notes());
            assert_eq!(notes, after, "notes have changed");
        }
        self.check();
        result
    }

    /// Sends a request with these words, and returns the words of the answer.
    pub fn ask(
        &mut self,
        index: usize,
        operation: u16,
        words: [u64; 4],
    ) -> Result<[u64; 4], Error> {
        self.checked(|world| world.send(index, operation, words))
    }

    /// The same, without checking the notes afterwards.
    fn send(&mut self, index: usize, operation: u16, words: [u64; 4]) -> Result<[u64; 4], Error> {
        let request = Request::decode(&Message::request(NUMBER, operation, words))?;
        let (fake, friends) = (&mut self.fake, &self.friends);
        let answer = self.memory.request(fake, at(index), request, friends)?;
        let message = answer.encode();
        // A client accepts the answer.
        assert_eq!(Answer::decode(&request, &message), Ok(answer));
        Ok(message.words)
    }

    /// Asks for a range, and returns its address.
    pub fn map(
        &mut self,
        index: usize,
        address: u64,
        pages: u64,
        access: Access,
    ) -> Result<u64, Error> {
        let words = [address, pages, access.bits(), 0];
        self.ask(index, protocol::memory::MAP, words)
            .map(|words| words[0])
    }

    /// Gives memory back.
    pub fn unmap(&mut self, index: usize, address: u64, pages: u64) -> Result<(), Error> {
        let answer = self.ask(index, protocol::memory::UNMAP, [address, pages, 0, 0])?;
        assert_eq!(answer, [0; 4]);
        if self.fake.has_iommu() {
            // The device does not reach these any more.
            let end = address + pages * PAGE_SIZE;
            self.lent.retain(|lent| {
                let is_apart = lent.address + lent.pages * PAGE_SIZE <= address;
                lent.index != index || is_apart || end <= lent.address
            });
        }
        Ok(())
    }

    /// Shares memory with the program at place `other`, and returns the number.
    pub fn share(
        &mut self,
        index: usize,
        address: u64,
        pages: u64,
        access: Access,
        other: usize,
    ) -> Result<u64, Error> {
        let number = FIRST_NUMBER + u64::try_from(other).unwrap();
        let words = [address, pages | (access.bits() << 32), number, 0];
        let answer = self.ask(index, protocol::memory::SHARE, words)?;
        Ok(answer[0])
    }

    /// Maps a share, and returns the address, the number of Pages and the access.
    pub fn map_shared(
        &mut self,
        index: usize,
        share: u64,
        address: u64,
    ) -> Result<[u64; 3], Error> {
        let words = [share, address, 0, 0];
        let [address, pages, access, zero] =
            self.ask(index, protocol::memory::MAP_SHARED, words)?;
        assert_eq!(zero, 0);
        Ok([address, pages, access])
    }

    /// Returns how many Pages count for a program and the others in its pot.
    pub fn used(&mut self, index: usize) -> u64 {
        self.usage(index)[0]
    }

    /// Returns the three words of `usage`: what counts for the pot, its limit, and what counts
    /// for the programs that its programs have created. Asking changes nothing, so this checks
    /// no notes.
    pub fn usage(&mut self, index: usize) -> [u64; 3] {
        let actions = self.fake.actions();
        let is_checked = std::mem::replace(&mut self.is_checked, false);
        let answer = self.ask(index, protocol::memory::USAGE, [0; 4]);
        self.is_checked = is_checked;
        assert_eq!(self.fake.actions(), actions);
        let [used, limit, given, zero] = answer.unwrap();
        assert_eq!(zero, 0);
        [used, limit, given]
    }

    /// Copies Pages into a new program.
    pub fn fill(
        &mut self,
        target: usize,
        there: u64,
        source: (usize, u64),
        pages: u64,
        access: Access,
    ) -> Result<(), Error> {
        let fill = Fill {
            target: FillRange::new(range(there, pages)).unwrap(),
            source: SourceAddress::new(source.1).unwrap(),
            access,
        };
        self.checked(|world| {
            let (target, source) = (at(target), at(source.0));
            world.memory.fill(&mut world.fake, target, source, fill)
        })
    }

    /// Accesses an address as a program does, with a page fault if needed. Returns `false`
    /// if the program crashes.
    pub fn touch(&mut self, index: usize, address: u64, access: Access) -> bool {
        let device = self.fake.device_page(at(index), address);
        if self.fake.reach(at(index), address, access).is_some() {
            assert_eq!(device, None);
            return true;
        }
        // Such a Page can be read and written without the root program, and never executed.
        if device.is_some() && access != RX {
            return true;
        }
        let before = (self.fake.actions(), self.memory.free_pages());
        let outcome = self
            .memory
            .fault(&mut self.fake, at(index), address, access);
        self.check();
        let is_there = self.fake.reach(at(index), address, access).is_some();
        match outcome {
            Outcome::Continue => assert!(is_there, "the program would fault for ever"),
            Outcome::Crashed => {
                assert!(!is_there);
                let after = (self.fake.actions(), self.memory.free_pages());
                assert_eq!(before, after, "a crash has changed something");
            }
        }
        is_there
    }

    /// Reads as a program. Returns `None` if it crashes.
    pub fn read(&mut self, index: usize, address: u64) -> Option<u64> {
        let is_there = self.touch(index, address, R);
        is_there.then(|| self.fake.read(at(index), address).unwrap())
    }

    /// Writes as a program. Returns `false` if it crashes.
    pub fn write(&mut self, index: usize, address: u64, value: u64) -> bool {
        self.touch(index, address, RW) && self.fake.write(at(index), address, value)
    }

    /// Checks that no program has left anything behind.
    pub fn assert_all_free(&self) {
        let chunks = self.fake.chunks();
        assert!(
            chunks
                .iter()
                .all(|&chunk| chunk == root::fake::ChunkState::Free)
        );
        assert_eq!(self.memory.free_pages(), 4 * chunks.len() as u64);
        assert_eq!(self.fake.device_mappings().count(), 0);
        assert_eq!(self.fake.device_pieces(), 0);
        assert_eq!(self.fake.connected().count(), 0);
    }
}

/// Returns the frame with this physical address.
pub fn frame_at(physical: u64) -> Frame {
    let offset = physical - Fake::address_of(Frame(0));
    let frame = Frame(u32::try_from(offset / PAGE_SIZE).unwrap());
    assert_eq!(Fake::address_of(frame), physical);
    frame
}

/// Makes a range out of numbers that are right.
pub fn range(address: u64, pages: u64) -> protocol::memory::Range {
    let address = protocol::memory::Address::new(address).unwrap();
    protocol::memory::Range::new(address, protocol::memory::Pages::new(pages).unwrap()).unwrap()
}

/// Returns the address of a Page of the stack, counted from its lowest one.
pub fn stack(page: u64) -> u64 {
    STACK_START + page * PAGE_SIZE
}
