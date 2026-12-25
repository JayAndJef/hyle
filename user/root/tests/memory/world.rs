//! A computer with a memory server, and programs that use it.

use std::collections::BTreeSet;

use abi::UntypedBlock;
use protocol::memory::{
    Access, Answer, DeviceAccess, DeviceAddress, DeviceRange, Limit, NUMBER, PAGE_SIZE, Request,
    STACK_START,
};
use protocol::programs::{FillRange, SourceAddress};
use protocol::{Error, Message, TypedAnswer, TypedRequest};
use root::fake::Fake;
use root::frames::ChunkNote;
use root::machine::{Machine, Place};
use root::memory::{
    Fill, FrameNote, Memory, Others, Outcome, PAGES_PER_STEP, Program, Sizes, Storage,
};

/// The access for reading.
pub const R: Access = Access::Read;
/// The access for reading and writing.
pub const RW: Access = Access::ReadWrite;
/// The access for reading and executing.
pub const RX: Access = Access::ReadExecute;

/// A limit that no test reaches by accident.
pub const PLENTY: u64 = 1_000_000;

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

/// The computer.
pub struct World<'a> {
    /// The memory server.
    pub memory: Memory<'a>,
    /// The kernel on paper.
    pub fake: Fake,
    /// Who may share with whom.
    pub friends: Friends,
    /// Whether all notes are checked after each step.
    pub is_checked: bool,
}

/// Runs a test on a computer with this much RAM and an archive of 3 Pages.
pub fn with_ram(chunks: usize, test: impl FnOnce(&mut World)) {
    with_devices(chunks, &[], test);
}

/// The same, on a computer with this device memory too: the start and the size of each
/// Untyped, in the order of their addresses.
pub fn with_devices(chunks: usize, devices: &[(u64, u64)], test: impl FnOnce(&mut World)) {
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
    })
    .map(|mut memory| {
        let mut fake = Fake::new(chunks, 3);
        memory.add_devices(&devices);
        fake.add_devices(&devices);
        test(&mut World {
            memory,
            fake,
            friends: Friends::default(),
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
        }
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

    /// Ends a program in as many steps as it takes, like the module for programs.
    pub fn end(&mut self, index: usize) {
        if let Some(frames) = self.memory.object_frames(at(index)) {
            self.fake.clear(frames.thread);
            self.fake.clear(frames.objects);
        }
        // After each step, the notes agree with the kernel, and no step does too much.
        loop {
            let before = self.memory.free_pages();
            let mapped = self.device_pages(index).len();
            let is_gone = self.memory.end(&mut self.fake, at(index));
            self.check();
            let taken = (mapped - self.device_pages(index).len()) as u64;
            assert!(self.memory.free_pages() - before + taken <= PAGES_PER_STEP);
            if is_gone {
                break;
            }
        }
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
        self.checked(|world| {
            let request = Request::decode(&Message::request(NUMBER, operation, words))?;
            let friends = &world.friends;
            let answer = world
                .memory
                .request(&mut world.fake, at(index), request, friends)?;
            let message = answer.encode();
            // A client accepts the answer.
            assert_eq!(Answer::decode(&request, &message), Ok(answer));
            Ok(message.words)
        })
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

    /// Returns how many Pages count for a program. Asking changes nothing, so this checks no
    /// notes.
    pub fn used(&mut self, index: usize) -> u64 {
        let actions = self.fake.actions();
        let is_checked = std::mem::replace(&mut self.is_checked, false);
        let answer = self.ask(index, protocol::memory::USAGE, [0; 4]);
        self.is_checked = is_checked;
        assert_eq!(self.fake.actions(), actions);
        answer.unwrap()[0]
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
    }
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
