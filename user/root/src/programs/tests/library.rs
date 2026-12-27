//! The real process server and the real memory server, with a kernel on paper that panics if
//! it is asked for something that the real one would refuse.
//!
//! **This is the only file of these tests with names and signatures of the library**, apart
//! from the few tests of its notes in `limits.rs`. If one of them changes, only this file has
//! to follow.
//!
//! [`Subject::check`] looks at the notes of the library too: whether they agree with each
//! other, and with what the kernel has.

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::string::String;
use std::vec;
use std::vec::Vec;

use abi::UntypedBlock;
use protocol::memory::{Access, DeviceAccess, Limit, PAGE_SIZE};
use protocol::programs::{
    Amount, Ending, Interrupt, MAX_DEVICE_PROGRAMS, MessageInterrupt, ObjectKind, Permission,
    PortRange, Priority, StartAddress,
};
use protocol::{Badge, Error, Message, ProgramNumber, pci};

use super::subject::Thread as SeenThread;
use super::subject::{Arrived, Computer, Event, Given, RamUse, Seen, Subject, message_for};
use crate::fake::{ChunkState, Fake as Ram, Object};
use crate::frames::ChunkNote;
use crate::machine::{
    Borrowed, Chunk, Contents, DeviceCopy, DeviceNode, DevicePage, Frame, Machine, Parts, Place,
};
use crate::memory::{self, DriverNote, FrameNote, Memory, Program as MemoryNote};
use crate::program_machine::{
    CannotSignal, Capability, Connection, NewThread, ProgramMachine, ShareNumber,
};
use crate::programs::table::{Kept, Phase, State};
use crate::programs::{self, Answers, Outside, Program, Programs, Sizes, Storage};

/// The space for the notes of both servers, for one computer.
#[derive(Debug)]
struct Notes {
    chunks: Vec<ChunkNote>,
    frames: Vec<FrameNote>,
    owners: Vec<MemoryNote>,
    drivers: Vec<DriverNote>,
    programs: Vec<Program>,
    numbers: Vec<u64>,
    groups: Vec<u64>,
    services: Vec<u16>,
    waiting: Vec<u16>,
}

impl Notes {
    fn new(computer: Computer) -> Self {
        let places = usize::try_from(computer.places).unwrap();
        let of_memory = memory::Sizes::new(chunks_of(computer)).unwrap();
        let sizes = Sizes::new(places).unwrap();
        Self {
            chunks: vec![ChunkNote::EMPTY; of_memory.chunks],
            frames: vec![FrameNote::EMPTY; of_memory.frames],
            owners: vec![MemoryNote::EMPTY; places],
            drivers: vec![DriverNote::EMPTY; MAX_DEVICE_PROGRAMS],
            programs: vec![Program::EMPTY; sizes.programs],
            // What the space holds at first does not matter.
            numbers: vec![7; sizes.numbers],
            groups: vec![7; sizes.groups],
            services: vec![7; sizes.services],
            waiting: vec![7; sizes.waiting],
        }
    }

    fn split(&mut self) -> (memory::Storage<'_>, Storage<'_>) {
        let of_memory = memory::Storage {
            chunks: &mut self.chunks,
            frames: &mut self.frames,
            programs: &mut self.owners,
            drivers: &mut self.drivers,
        };
        let of_programs = Storage {
            programs: &mut self.programs,
            numbers: &mut self.numbers,
            groups: &mut self.groups,
            services: &mut self.services,
            waiting: &mut self.waiting,
        };
        (of_memory, of_programs)
    }
}

fn chunks_of(computer: Computer) -> usize {
    assert!(computer.pages.is_multiple_of(4));
    usize::try_from(computer.pages / 4).unwrap()
}

/// Starts the root program, without `init`. Its notes are never freed, which is good enough
/// for single tests.
pub(super) fn start(computer: Computer) -> Box<dyn Subject> {
    let notes = Box::leak(Box::new(Notes::new(computer)));
    Box::new(Real::new(notes, computer))
}

/// The same, for tests with many computers. The notes are freed at the end.
pub(super) fn with<T>(computer: Computer, test: impl FnOnce(Box<dyn Subject + '_>) -> T) -> T {
    let mut notes = Notes::new(computer);
    test(Box::new(Real::new(&mut notes, computer)))
}

/// The loop of the root program.
#[derive(Debug, Default)]
struct Loop {
    /// What the program gets along with the answer is found out before the next action.
    answers: Vec<(u64, Message, Option<Capability>)>,
    resumed: Vec<u64>,
    /// The places of the programs whose requests are kept, as a loop with such a list has them.
    kept: BTreeMap<usize, u64>,
}

impl Answers for Loop {
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>) {
        self.answers.push((program.get(), answer, capability));
    }

    fn keep(&mut self, place: Place, program: ProgramNumber) {
        self.kept.insert(place.index(), program.get());
    }

    fn answer_kept(
        &mut self,
        place: Place,
        program: ProgramNumber,
        answer: Message,
        capability: Option<Capability>,
    ) {
        let kept = self.kept.remove(&place.index());
        assert_eq!(kept, Some(program.get()), "nothing is kept at {place:?}");
        self.answer(program, answer, capability);
    }

    fn resume(&mut self, program: ProgramNumber) {
        self.resumed.push(program.get());
    }
}

/// The process server and the memory server with the kernel on paper.
#[derive(Debug)]
struct Real<'a> {
    programs: Programs<'a>,
    memory: Memory<'a>,
    machine: Fake,
    answers: Loop,
}

impl<'a> Real<'a> {
    fn new(notes: &'a mut Notes, computer: Computer) -> Self {
        let archive = u32::try_from(super::ARCHIVE.div_ceil(PAGE_SIZE)).unwrap();
        let devices = computer.devices.iter();
        let devices: Vec<_> = devices
            .map(|&(start, size)| UntypedBlock { start, size })
            .collect();
        let (of_memory, of_programs) = notes.split();
        let mut memory = Memory::new(of_memory).unwrap();
        memory.add_devices(&devices);
        let mut programs = Programs::new(of_programs).unwrap();
        programs.set_computer(programs::Computer {
            screen: computer.screen,
            clock: computer.clock,
            pages: computer.given,
            pci: computer.pci,
            power_off: computer.power_off,
            boot_disk: computer.boot_disk,
            kernel_text: computer.kernel_text,
        });
        let mut ram = Ram::new(chunks_of(computer), archive);
        ram.add_devices(&devices);
        if let Some(refused) = computer.iommu {
            let refused: Vec<_> = refused.iter().map(|&place| pci::Place(place)).collect();
            ram.add_iommu(&refused);
        }
        Self {
            programs,
            memory,
            machine: Fake::new(ram, computer.avx512, computer.protects),
            answers: Loop::default(),
        }
    }

    /// Calls a function of the process server with everything around it.
    fn call<T>(
        &mut self,
        action: impl FnOnce(&mut Programs<'a>, &mut Outside<'_, Memory<'a>, Fake, Loop>) -> T,
    ) -> T {
        let mut outside = Outside {
            memory: &mut self.memory,
            machine: &mut self.machine,
            answers: &mut self.answers,
        };
        let result = action(&mut self.programs, &mut outside);
        for (program, answer, capability) in self.answers.answers.drain(..) {
            let given = capability.map(|capability| self.machine.describe(capability));
            self.machine.note(Event::Answer(program, answer, given));
        }
        for program in self.answers.resumed.drain(..) {
            self.machine.note(Event::Resume(program));
        }
        result
    }
}

impl Subject for Real<'_> {
    fn create_init(&mut self, limit: u64, archive: u64) -> Result<(), Error> {
        let limit = Limit::new(limit).unwrap();
        self.call(|programs, outside| programs.create_init(outside, limit, archive))
            .map(|_| ())
    }

    fn begin_init(&mut self, start: u64, archive: u64) -> Result<(), Error> {
        let start = StartAddress::new(start).unwrap();
        self.call(|programs, outside| programs.begin_init(outside, start, archive))
    }

    fn handle(&mut self, badge: Badge, message: &Message, arrived: Option<Arrived>) {
        self.machine.arrived = arrived;
        if let Badge::Request(program) = badge {
            // The loop answers the kept request of this program now, before the library hears
            // of the new one.
            if let Some(place) = self.programs.place(program) {
                self.answers.kept.remove(&place.index());
            }
        }
        self.call(|programs, outside| programs.handle(outside, badge, message));
        for (_, program) in self.programs.table.iter() {
            if program.replacement.is_some() {
                self.machine.replaced.insert(program.number.get());
            }
        }
        assert_eq!(self.machine.arrived, None, "its slot has to be empty");
    }

    fn step(&mut self) -> bool {
        let had_work = self.programs.work_priority().is_some();
        let one = next_one(&self.programs).and_then(|place| {
            let State::Ending(phase) = self.programs.table.get(place)?.state else {
                return None;
            };
            Some((place, phase, others_left(&self.programs, place, phase)))
        });
        let worked = self.call(|programs, outside| programs.step(outside));
        assert_eq!(worked, had_work, "whether there was work");
        if let Some((place, phase, before)) = one {
            let after = others_left(&self.programs, place, phase);
            assert!(before - after <= 64, "{before} others, and then {after}");
        }
        self.programs.work_priority().is_some()
    }

    fn end_all(&mut self) -> Option<Ending> {
        self.call(|programs, outside| programs.end_all(outside))
    }

    fn work_priority(&self) -> Option<u64> {
        self.programs.work_priority().map(|priority| priority.get())
    }

    fn init_ending(&self) -> Option<Ending> {
        assert_eq!(
            self.programs.is_over(),
            self.programs.init_ending().is_some()
        );
        self.programs.init_ending()
    }

    fn events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.machine.events)
    }

    fn seen(&self) -> Seen {
        let chunks = self.machine.ram.chunks().iter();
        let free = chunks.filter(|state| **state == ChunkState::Free);
        Seen {
            free: self.memory.free_pages(),
            free_pieces: free.count().try_into().unwrap(),
            ..self.machine.seen()
        }
    }

    fn notes(&self) -> String {
        std::format!("{:?} {}", self.programs, self.memory.notes())
    }

    fn check(&self, is_settled: bool) {
        self.memory.check(&self.machine.ram);
        self.programs.check();
        check_notes(self);
        assert!(!is_settled || self.programs.work_priority().is_none());
    }

    fn own(&mut self, notification: u64, owner: u64) {
        self.machine.owners.insert(notification, owner);
    }

    fn take_back(&mut self, notification: u64) {
        self.machine.revoked.insert(notification);
    }

    fn can_reach(&self, program: u64, address: u64, access: Access) -> bool {
        let Some(place) = self.machine.place_of(program) else {
            return false;
        };
        let ram = &self.machine.ram;
        let is_device = ram.device_page(place, address).is_some();
        let is_allowed = is_device && access != Access::ReadExecute;
        is_allowed || ram.reach(place, address, access).is_some()
    }

    fn write(&mut self, program: u64, address: u64, value: u64) -> bool {
        let place = self.machine.place_of(program);
        place.is_some_and(|place| self.machine.ram.write(place, address, value))
    }

    fn read(&self, program: u64, address: u64) -> Option<u64> {
        let place = self.machine.place_of(program)?;
        self.machine.ram.read(place, address)
    }

    fn ram_at(&self, physical: u64) -> RamUse {
        let ram = &self.machine.ram;
        let mut frames = (0..).map(Frame).take(4 * ram.chunks().len());
        let frame = frames.find(|frame| Ram::address_of(*frame) == physical);
        let frame = frame.expect("the start of a Page of RAM");
        let chunk = usize::try_from(frame.0 / 4).unwrap();
        // An object of 8 KiB is named by its first frame.
        let block = match ram.chunks()[chunk] {
            ChunkState::Free => return RamUse::Unmapped,
            ChunkState::CapTable(_) | ChunkState::CopyTable => return RamUse::Other,
            ChunkState::Split(Parts::Halves) => Frame(frame.0 & !1),
            ChunkState::Split(Parts::Quarters) => frame,
        };
        match ram.object(block) {
            None => RamUse::Unmapped,
            Some(Object::Page) => {
                let places = self.machine.numbers.iter();
                let users = places.flat_map(|(place, number)| {
                    let pages = ram.mapped(Place::new(*place).unwrap());
                    let here = pages.filter(|(_, found, _)| *found == frame);
                    here.map(|(address, ..)| (*number, address))
                });
                let users: Vec<_> = users.collect();
                if users.is_empty() {
                    RamUse::Unmapped
                } else {
                    RamUse::Mapped(users)
                }
            }
            Some(_) => RamUse::Other,
        }
    }

    fn run(&mut self, program: u64, nanoseconds: u64) {
        let place = self.machine.place_of(program);
        let thread = place.and_then(|place| self.machine.threads.get(&place.index()));
        if let Some(share) = thread.and_then(|thread| thread.share) {
            self.machine.shares.get_mut(&share).unwrap().1 += nanoseconds;
        }
    }

    fn set_next_number(&mut self, number: u64) {
        self.programs.next_number = number;
    }
}

/// The Thread of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Thread {
    new: NewThread,
    /// `rip`, `rsp` and `rdi` after it has started.
    started: Option<(u64, u64, u64)>,
    /// Its share of the processor's time.
    share: Option<u64>,
    is_untrusted: bool,
}

/// What is made in a frame that belongs to the process server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    Thread(usize),
    Objects(usize),
}

/// The kernel on paper. Every list is by place.
#[derive(Debug)]
struct Fake {
    avx512: bool,
    protects: bool,
    /// What the memory server has made.
    ram: Ram,
    /// The program at each place, also if only a part of it is left.
    numbers: BTreeMap<usize, u64>,
    /// All numbers that there have been.
    used_numbers: BTreeSet<u64>,
    /// The frames of all Threads and objects.
    blocks: BTreeMap<Frame, Block>,
    threads: BTreeMap<usize, Thread>,
    roots: BTreeMap<usize, u64>,
    endpoints: BTreeSet<usize>,
    objects: BTreeMap<(usize, usize), ObjectKind>,
    /// From the client and the index to the place of the server and the badge.
    connections: BTreeMap<(usize, usize), (usize, u64)>,
    /// The Notifications that are kept.
    kept: BTreeMap<usize, u64>,
    ports: BTreeMap<usize, PortRange>,
    /// The other ranges, by place and index.
    more_ports: BTreeMap<(usize, usize), PortRange>,
    /// By the place and the index of the slot.
    interrupts: BTreeMap<(usize, usize), Interrupt>,
    /// The shares with an amount: how much it is, and how long their Threads have run.
    shares: BTreeMap<u64, (u64, u64)>,
    /// To which program each Notification belongs.
    owners: BTreeMap<u64, u64>,
    /// The Notifications that nobody can signal any more.
    revoked: BTreeSet<u64>,
    /// The programs that have begun to replace their contents, and have not got the new ones yet.
    replaced: BTreeSet<u64>,
    /// What is in the slot for a capability that arrives.
    arrived: Option<Arrived>,
    events: Vec<Event>,
}

impl Fake {
    fn new(ram: Ram, avx512: bool, protects: bool) -> Self {
        Self {
            avx512,
            protects,
            ram,
            numbers: BTreeMap::new(),
            used_numbers: BTreeSet::new(),
            blocks: BTreeMap::new(),
            threads: BTreeMap::new(),
            roots: BTreeMap::new(),
            endpoints: BTreeSet::new(),
            objects: BTreeMap::new(),
            connections: BTreeMap::new(),
            kept: BTreeMap::new(),
            ports: BTreeMap::new(),
            more_ports: BTreeMap::new(),
            interrupts: BTreeMap::new(),
            shares: BTreeMap::new(),
            owners: BTreeMap::new(),
            revoked: BTreeSet::new(),
            replaced: BTreeSet::new(),
            arrived: None,
            events: Vec::new(),
        }
    }

    fn note(&mut self, event: Event) {
        self.events.push(event);
    }

    fn place_of(&self, program: u64) -> Option<Place> {
        let mut numbers = self.numbers.iter();
        let (place, _) = numbers.find(|(_, number)| **number == program)?;
        Place::new(*place)
    }

    /// Returns what there is, by number.
    fn seen(&self) -> Seen {
        let number = |place: &usize| self.numbers[place];
        let mut seen = Seen::default();
        for (place, thread) in &self.threads {
            assert_eq!(thread.new.number.get(), number(place));
            let thread = SeenThread {
                priority: thread.new.priority.get(),
                avx512: thread.new.avx512,
                started: thread.started,
                share: thread.share,
                is_untrusted: thread.is_untrusted,
            };
            seen.threads.insert(number(place), thread);
        }
        for (place, badge) in &self.roots {
            assert_eq!(*badge, number(place), "the wrong badge");
            seen.roots.insert(*badge);
        }
        seen.endpoints.extend(self.endpoints.iter().map(number));
        for ((place, index), kind) in &self.objects {
            let objects: &mut Vec<_> = seen.objects.entry(number(place)).or_default();
            assert_eq!(objects.len(), *index, "a gap in the objects");
            objects.push(*kind);
        }
        for ((client, _), (server, badge)) in &self.connections {
            assert_eq!(*badge, number(client), "the wrong badge");
            let is_new = seen.connections.insert((*badge, number(server)));
            assert!(is_new, "two connections with one server");
        }
        let kept = self.kept.iter();
        seen.kept
            .extend(kept.map(|(place, kept)| (number(place), *kept)));
        let ports = self.ports.iter();
        let ports = ports.map(|(place, ports)| (number(place), (ports.first(), ports.count())));
        seen.ports.extend(ports);
        for ((place, index), range) in &self.more_ports {
            let ranges: &mut Vec<_> = seen.more_ports.entry(number(place)).or_default();
            assert_eq!(ranges.len(), *index, "a gap in the ports");
            ranges.push((range.first(), range.count()));
        }
        for ((place, index), interrupt) in &self.interrupts {
            let interrupts: &mut Vec<_> = seen.interrupts.entry(number(place)).or_default();
            assert_eq!(interrupts.len(), *index, "a gap in the interrupts");
            interrupts.push(interrupt.get());
        }
        let shares = self.shares.iter();
        seen.amounts
            .extend(shares.map(|(share, (amount, _))| (*share, *amount)));
        for (place, number) in &self.numbers {
            if !self.ram.is_empty(Place::new(*place).unwrap()) {
                seen.memory.insert(*number);
            }
        }
        for (place, address, physical, kind) in self.ram.device_mappings() {
            let pages: &mut Vec<_> = seen.devices.entry(number(&place.index())).or_default();
            pages.push((address, physical, kind));
        }
        for pages in seen.devices.values_mut() {
            pages.sort_by_key(|(address, ..)| *address);
        }
        seen.device_pieces = self.ram.device_pieces().try_into().unwrap();
        for device in self.ram.connected() {
            let pages = self.ram.reached(device);
            let pages = pages.map(|(address, frame)| (address, Ram::address_of(frame)));
            seen.reached.insert(device.0, pages.collect());
        }
        seen
    }

    /// Checks that the kernel would take this share away from nobody.
    fn check_unused(&self, share: ShareNumber) {
        let mut threads = self.threads.values();
        let is_used = threads.any(|thread| thread.share == Some(share.get()));
        assert!(!is_used, "{share:?} is in use");
    }

    /// Notes what is made in a frame. It is free until then.
    fn make(&mut self, frame: Frame, block: Block) {
        assert_eq!(self.blocks.insert(frame, block), None);
        self.ram.make_other(frame);
    }

    fn note_signal(&mut self, place: Place, notification: u64) {
        let program = self.numbers[&place.index()];
        self.note(Event::Signal {
            program,
            notification,
        });
    }

    fn can_signal(&self, notification: u64) -> bool {
        !self.revoked.contains(&notification)
    }

    fn number_with_endpoint(&self, place: usize) -> u64 {
        assert!(self.endpoints.contains(&place), "no Endpoint at {place}");
        self.numbers[&place]
    }

    /// Says what a program gets with this capability, which must exist.
    fn describe(&self, capability: Capability) -> Given {
        match capability {
            Capability::Endpoint(place) => Given::Endpoint {
                of: self.number_with_endpoint(place.index()),
            },
            Capability::Object { place, index } => Given::Object {
                of: self.number_with_endpoint(place.index()),
                index,
                kind: self.objects[&(place.index(), index)].number(),
            },
            Capability::Connection(Connection { client, index }) => {
                let (server, badge) = self.connections[&(client.index(), index)];
                Given::Connection {
                    server: self.number_with_endpoint(server),
                    badge,
                }
            }
        }
    }
}

impl ProgramMachine for Fake {
    fn has_avx512(&self) -> bool {
        self.avx512
    }

    fn can_protect(&self) -> bool {
        self.protects
    }

    fn make_thread(&mut self, frame: Frame, place: Place, thread: NewThread) {
        let place = place.index();
        self.make(frame, Block::Thread(place));
        assert!(!thread.avx512 || self.avx512);
        let number = thread.number.get();
        assert!(self.used_numbers.insert(number), "{number} is used twice");
        self.numbers.insert(place, number);
        let thread = Thread {
            new: thread,
            started: None,
            share: None,
            is_untrusted: false,
        };
        assert_eq!(self.threads.insert(place, thread), None);
    }

    fn rename_thread(&mut self, place: Place, number: ProgramNumber, priority: Priority) {
        let old = self.numbers.insert(place.index(), number.get());
        assert!(old.is_some(), "nobody is at {place:?}");
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None, "it runs already");
        assert!(self.used_numbers.contains(&number.get()), "a new number");
        let was_replaced = self.replaced.remove(&number.get());
        assert!(was_replaced, "{number:?} has not asked for that");
        thread.new.number = number;
        thread.new.priority = priority;
    }

    fn distrust(&mut self, place: Place) {
        assert!(self.protects, "NoProtection");
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None, "NotStopped");
        assert!(!thread.is_untrusted, "it has its mark already");
        thread.is_untrusted = true;
    }

    fn give_root(&mut self, place: Place, number: ProgramNumber) {
        assert_eq!(self.roots.insert(place.index(), number.get()), None);
    }

    fn take_root(&mut self, place: Place) {
        self.note(Event::TakeRoot(self.numbers[&place.index()]));
        assert!(self.roots.remove(&place.index()).is_some());
    }

    fn give_ports(&mut self, place: Place, ports: PortRange) {
        let thread = self.threads[&place.index()];
        assert_eq!(thread.started, None, "slot 2 belongs to the program now");
        assert_eq!(self.ports.insert(place.index(), ports), None);
    }

    fn take_ports(&mut self, place: Place) {
        self.note(Event::TakePorts(self.numbers[&place.index()]));
        assert!(self.ports.remove(&place.index()).is_some());
    }

    fn give_more_ports(&mut self, place: Place, index: usize, ports: PortRange) {
        let place = place.index();
        let started = self.threads[&place].started;
        assert_eq!(started, None, "slots 7 to 9 belong to the program now");
        assert!(index < 3);
        assert_eq!(self.more_ports.insert((place, index), ports), None);
    }

    fn take_more_ports(&mut self, place: Place, index: usize) {
        self.note(Event::TakeMorePorts(self.numbers[&place.index()]));
        assert!(self.more_ports.remove(&(place.index(), index)).is_some());
    }

    fn give_interrupt(&mut self, place: Place, index: usize, interrupt: Interrupt) {
        let place = place.index();
        let started = self.threads[&place].started;
        assert_eq!(started, None, "slots 3 to 6 belong to the program now");
        assert!(index < 4);
        let older = self.interrupts.insert((place, index), interrupt);
        assert_eq!(older, None);
    }

    fn take_interrupt(&mut self, place: Place, index: usize) {
        self.note(Event::TakeInterrupt(self.numbers[&place.index()]));
        assert!(self.interrupts.remove(&(place.index(), index)).is_some());
    }

    fn interrupt_message(&mut self, interrupt: MessageInterrupt, device: pci::Place) -> (u64, u64) {
        let interrupt = interrupt.get();
        let mut given = self.interrupts.values();
        assert!(given.any(|own| *own == interrupt), "nobody has it");
        let is_connected = self.ram.connected().any(|one| one == device);
        assert!(is_connected || !self.ram.has_iommu(), "NotConnected");
        message_for(interrupt.get(), device.0)
    }

    fn set_share(&mut self, share: ShareNumber, amount: Amount) {
        self.check_unused(share);
        let older = self.shares.insert(share.get(), (amount.get(), 0));
        assert_eq!(older, None, "{share:?} has an amount");
        let all: u64 = self.shares.values().map(|(amount, _)| amount).sum();
        // The root program has 50, and the kernel needs 10.
        assert!(all <= 940, "{all} thousandths are given");
    }

    fn end_share(&mut self, share: ShareNumber) {
        self.check_unused(share);
        assert!(self.shares.remove(&share.get()).is_some());
    }

    fn use_share(&mut self, place: Place, share: ShareNumber) {
        assert!(self.shares.contains_key(&share.get()), "{share:?} is empty");
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!((thread.started, thread.share), (None, None));
        thread.share = Some(share.get());
    }

    fn time_used(&self, share: ShareNumber) -> u64 {
        self.shares[&share.get()].1
    }

    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64) {
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None);
        assert!(thread.share.is_some(), "it gets that of the root program");
        thread.started = Some((start.get(), stack, argument));
    }

    fn make_endpoint(&mut self, frame: Frame, place: Place) {
        let place = place.index();
        self.make(frame, Block::Objects(place));
        assert!(self.endpoints.insert(place));
    }

    fn make_object(&mut self, frame: Frame, place: Place, index: usize, kind: ObjectKind) {
        let place = place.index();
        assert_eq!(self.blocks.get(&frame), Some(&Block::Objects(place)));
        assert!(self.endpoints.contains(&place), "the Endpoint is first");
        assert!(index < 32);
        assert_eq!(self.objects.insert((place, index), kind), None);
    }

    fn connect(&mut self, connection: Connection, server: Place, number: ProgramNumber) {
        let Connection { client, index } = connection;
        assert!(index < 32);
        assert!(self.endpoints.contains(&server.index()));
        let entry = (server.index(), number.get());
        let older = self.connections.insert((client.index(), index), entry);
        assert_eq!(older, None);
    }

    fn disconnect(&mut self, Connection { client, index }: Connection) {
        self.note(Event::Disconnect(self.numbers[&client.index()]));
        let older = self.connections.remove(&(client.index(), index));
        assert!(older.is_some());
    }

    fn keep_arrived(&mut self, place: Place) -> Result<(), CannotSignal> {
        match self.arrived.expect("a capability has arrived") {
            Arrived::Notification(number) if self.can_signal(number) => {
                self.arrived = None;
                self.note_signal(place, number);
                self.kept.insert(place.index(), number);
                Ok(())
            }
            _ => Err(CannotSignal),
        }
    }

    fn signal(&mut self, place: Place) -> Result<(), CannotSignal> {
        let number = self.kept[&place.index()];
        if self.can_signal(number) {
            self.note_signal(place, number);
            Ok(())
        } else {
            self.kept.remove(&place.index());
            Err(CannotSignal)
        }
    }

    fn drop_notification(&mut self, place: Place) {
        self.note(Event::DropNotification(self.numbers[&place.index()]));
        assert!(self.kept.remove(&place.index()).is_some());
    }

    fn discard_arrived(&mut self) {
        assert!(self.arrived.take().is_some());
    }
}

impl Machine for Fake {
    fn clear(&mut self, block: Frame) {
        match self.blocks.remove(&block) {
            Some(Block::Thread(place)) => {
                self.note(Event::StopThread(self.numbers[&place]));
                assert!(self.threads.remove(&place).is_some());
            }
            Some(Block::Objects(place)) => {
                let number = self.numbers[&place];
                self.note(Event::DestroyObjects(number));
                assert!(self.endpoints.remove(&place));
                self.objects.retain(|(owner, _), _| *owner != place);
                self.connections.retain(|_, (server, _)| *server != place);
                let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
                self.revoked
                    .extend(owned.map(|(notification, _)| *notification));
            }
            None => {
                if let Some(Object::AddressSpace(place)) = self.ram.object(block) {
                    self.note(Event::FreeMemory(self.numbers[&place.index()]));
                }
            }
        }
        self.ram.clear(block);
    }

    fn split(&mut self, chunk: Chunk, parts: Parts) {
        self.ram.split(chunk, parts);
    }

    fn join(&mut self, chunk: Chunk) {
        self.ram.join(chunk);
    }

    fn make_page(&mut self, frame: Frame, contents: Contents) {
        self.ram.make_page(frame, contents);
    }

    fn device_address(&self, frame: Frame) -> u64 {
        self.ram.device_address(frame)
    }

    fn make_kept_table(&mut self, block: Frame, place: Place) {
        self.ram.make_kept_table(block, place);
    }

    fn move_kept_table(&mut self, from: Place, to: Place) {
        self.ram.move_kept_table(from, to);
        let (from, to) = (from.index(), to.index());
        // Everything that the root program keeps is in this table.
        let is_left = |place: usize| {
            self.roots.contains_key(&place)
                || self.kept.contains_key(&place)
                || self.ports.contains_key(&place)
                || self.more_ports.keys().any(|(owner, _)| *owner == place)
                || self.interrupts.keys().any(|(owner, _)| *owner == place)
                || self.connections.keys().any(|(client, _)| *client == place)
                || self.objects.keys().any(|(owner, _)| *owner == place)
        };
        assert!(!is_left(from) && !is_left(to), "a capability is left");
        assert!(!self.threads.contains_key(&to) && !self.endpoints.contains(&to));
        let number = self.numbers.remove(&from).unwrap();
        self.numbers.insert(to, number);
        let thread = self.threads.remove(&from).unwrap();
        self.threads.insert(to, thread);
        assert!(self.endpoints.remove(&from));
        self.endpoints.insert(to);
        for block in self.blocks.values_mut() {
            match block {
                Block::Thread(place) | Block::Objects(place) if *place == from => *place = to,
                _ => {}
            }
        }
    }

    fn make_cap_table(&mut self, chunk: Chunk, place: Place) {
        self.ram.make_cap_table(chunk, place);
    }

    fn make_address_space(&mut self, block: Frame, place: Place) {
        self.ram.make_address_space(block, place);
    }

    fn map_table(&mut self, block: Frame, place: Place, address: u64) {
        self.ram.map_table(block, place, address);
    }

    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access) {
        self.ram.map_page(page, place, address, access);
    }

    fn make_borrowed(&mut self, frame: Frame, place: Place, range: u8, number: u8) {
        self.ram.make_borrowed(frame, place, range, number);
    }

    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access) {
        self.ram.map_borrowed(page, to, address, access);
    }

    fn split_device(&mut self, node: DeviceNode, size: u32, lower: u8) {
        self.ram.split_device(node, size, lower);
    }

    fn clear_device(&mut self, node: DeviceNode) {
        self.ram.clear_device(node);
    }

    fn make_device_pages(&mut self, node: DeviceNode, first: DevicePage, count: u16) {
        self.ram.make_device_pages(node, first, count);
    }

    fn map_device(&mut self, page: DevicePage, place: Place, address: u64, access: DeviceAccess) {
        self.ram.map_device(page, place, address, access);
    }

    fn unmap_device(&mut self, page: DevicePage) {
        self.ram.unmap_device(page);
    }

    fn has_iommu(&self) -> bool {
        self.ram.has_iommu()
    }

    fn can_limit(&self, device: pci::Place) -> bool {
        self.ram.can_limit(device)
    }

    fn make_copy_table(&mut self, chunk: Chunk) {
        self.ram.make_copy_table(chunk);
    }

    fn make_device_space(&mut self, block: Frame) {
        self.ram.make_device_space(block);
    }

    fn map_device_table(&mut self, block: Frame, space: Frame, address: u64) {
        self.ram.map_device_table(block, space, address);
    }

    fn connect_device(&mut self, device: pci::Place, space: Frame) {
        self.ram.connect_device(device, space);
    }

    fn disconnect_device(&mut self, device: pci::Place) {
        self.ram.disconnect_device(device);
    }

    fn map_for_device(&mut self, page: Frame, copy: DeviceCopy, space: Frame, address: u64) {
        self.ram.map_for_device(page, copy, space, address);
    }
}

/// The program that the next step is about, unless that answers clients of a new service.
fn next_one(programs: &Programs) -> Option<Place> {
    let first = programs.stopping.first().or(programs.cleaning.first());
    first.and_then(Place::from_number)
}

/// How many others this program still has to look at in this phase of its end: programs that it
/// has created and their results, or clients, or watchers.
fn others_left(programs: &Programs, place: Place, phase: Phase) -> usize {
    let table = &programs.table;
    let Some(program) = table.get(place).filter(|program| program.is_in(phase)) else {
        return 0;
    };
    match phase {
        Phase::Children => {
            let next = |child: &Place| table.next_sibling(*child);
            let children = core::iter::successors(program.next_child, next);
            let results = table
                .iter()
                .filter(|(_, other)| other.state == State::Ended && other.creator == Some(place));
            children.count() + results.count()
        }
        Phase::Clients if !program.clients.is_empty() => {
            let entries = table.iter().flat_map(|(_, other)| &other.servers);
            entries.filter(|entry| entry.server == Some(place)).count()
        }
        Phase::Watchers if !program.watchers.is_empty() => {
            let entries = table.iter().flat_map(|(_, other)| &other.watched);
            entries.filter(|entry| entry.place == Some(place)).count()
        }
        _ => 0,
    }
}

/// Checks the notes of both servers against what the kernel has. What there is belongs to
/// programs that still need it.
fn check_notes(real: &Real) {
    let (programs, machine) = (&real.programs, &real.machine);
    let table = &programs.table;
    let at = |place: Place| table.get(place).expect("a program");

    let (mut threads, mut roots) = (BTreeMap::new(), BTreeMap::new());
    let (mut ports, mut listening) = (BTreeSet::new(), BTreeSet::new());
    let (mut endpoints, mut objects) = (BTreeSet::new(), BTreeSet::new());
    let mut more_ports = BTreeSet::new();
    let (mut interrupts, mut connections) = (BTreeMap::new(), BTreeMap::new());
    let mut waiting = BTreeMap::new();
    let mut with_memory = BTreeSet::new();
    let mut own_shares = BTreeSet::from([ShareNumber::INIT]);
    for (place, program) in table.iter() {
        let (index, number) = (place.index(), program.number.get());
        // How far the end of the program has come: how many phases are still to come.
        let (lives, comes) = match program.state {
            // Its Thread is gone, and the rest goes in the same order as at an end.
            State::Running if program.replacement.is_some() => {
                assert!(program.clients.is_empty() && !program.is_fixed());
                let comes = match (program.has_root, program.has_endpoint) {
                    (true, _) => 4,
                    (false, true) => 3,
                    (false, false) => 2,
                };
                (false, comes)
            }
            State::New | State::Running => (true, 7),
            State::Ending(phase) => {
                let phases = [
                    Phase::Watchers,
                    Phase::Memory,
                    Phase::Clients,
                    Phase::Objects,
                    Phase::Capabilities,
                    Phase::Waiting,
                    Phase::Children,
                ];
                let comes = phases.iter().position(|p| *p == phase).unwrap();
                // If it has ended in the middle of `become`, a part of it was gone before.
                let most = match (program.has_root, program.has_endpoint) {
                    _ if !machine.replaced.contains(&number) => 7,
                    (true, _) => 7,
                    (false, true) => 3,
                    (false, false) => 2,
                };
                (false, comes.min(most))
            }
            State::Free | State::Ended => {
                assert!(program.watchers.is_empty() && program.children.is_empty());
                (false, 0)
            }
        };
        if lives {
            threads.insert(index, (number, program.state == State::Running));
        }
        if comes >= 1 {
            with_memory.insert(index);
        }
        // The share ends together with the memory.
        assert_eq!(program.share.is_some(), comes >= 1);
        if let Some(thread) = machine.threads.get(&index) {
            let share = program.share.map(ShareNumber::get);
            let is_new = program.state == State::New;
            assert_eq!(thread.share, share.filter(|_| !is_new));
            assert_eq!(thread.is_untrusted, program.is_untrusted, "{number}");
        }
        let given = programs.shares.iter();
        let mut own = given.filter(|(_, given)| given.owner == program.number);
        if let Some((share, _)) = own.next() {
            assert_eq!(program.share, Some(share));
            assert_eq!(own.next(), None, "{number} has two shares");
            own_shares.insert(share);
        } else if let Some(creator) = program.creator
            && comes >= 1
        {
            assert_eq!(program.share, at(creator).share, "{number}");
        }
        assert_eq!(program.has_endpoint, comes >= 3);
        assert_eq!(program.has_root, comes >= 4);
        if comes >= 3 {
            endpoints.insert(index);
            objects.extend((0..program.objects).map(|object| (index, object)));
        } else {
            assert_eq!(program.services, [None; 4]);
        }
        if comes >= 4 {
            roots.insert(index, number);
        } else {
            let mut servers = program.servers.iter();
            assert!(servers.all(|entry| entry.server.is_none()));
            assert!(program.watched.iter().all(|entry| entry.number.is_none()));
            assert!(!program.listens && !program.has_ports);
            assert_eq!(program.more_ports, 0);
            assert_eq!(program.interrupts, [None; 4]);
        }
        if comes < 2 {
            assert!(program.clients.is_empty());
        }
        if program.has_ports {
            ports.insert(index);
        }
        more_ports.extend((0..program.more_ports).map(|slot| (index, slot)));
        for (slot, interrupt) in program.interrupts.iter().enumerate() {
            interrupts.extend(interrupt.map(|interrupt| ((index, slot), interrupt)));
        }
        if program.listens {
            listening.insert(index);
        }
        let mut servers = BTreeSet::new();
        for (slot, entry) in program.servers.iter().enumerate() {
            if let Some(server) = entry.server {
                assert!(servers.insert(server), "two connections with one server");
                if at(server).has_endpoint {
                    connections.insert((index, slot), (server.index(), number));
                }
            }
        }
        for service in program.services.iter().flatten() {
            assert!(program.may_offer(&service.name));
            let waits = table.first_waiting(&service.name);
            assert!(waits.is_none() || !service.is_announced);
        }
        if program.kept.is_some() {
            assert_eq!(program.state, State::Running);
            waiting.insert(index, number);
        }
        if program.state == State::New {
            assert!(!program.listens && program.objects == 0);
            assert!(servers.is_empty() && program.services == [None; 4]);
            assert!(program.children.is_empty() && program.results.is_empty());
        }
    }
    // Nobody else has a share.
    let given = programs.shares.iter();
    let given = given.map(|(share, given)| (share, given.amount.get()));
    let init = table.iter().find(|(_, own)| own.creator.is_none());
    let init = init.filter(|(place, _)| with_memory.contains(&place.index()));
    let given = given.chain(init.map(|_| (ShareNumber::INIT, 20)));
    let given: BTreeMap<_, _> = given.collect();
    assert!(given.keys().all(|share| own_shares.contains(share)));
    let amounts = machine
        .shares
        .iter()
        .map(|(share, (amount, _))| (*share, *amount));
    let given = given.iter().map(|(share, amount)| (share.get(), *amount));
    assert!(amounts.eq(given), "{:?}", machine.shares);
    let real_threads = machine.threads.iter().map(|(place, thread)| {
        let number = thread.new.number.get();
        (*place, (number, thread.started.is_some()))
    });
    assert_eq!(real_threads.collect::<BTreeMap<_, _>>(), threads);
    assert_eq!(machine.roots, roots);
    assert_eq!(machine.endpoints, endpoints);
    assert!(machine.ports.keys().eq(ports.iter()));
    assert!(machine.more_ports.keys().eq(more_ports.iter()));
    assert_eq!(machine.interrupts, interrupts);
    assert!(machine.objects.keys().eq(objects.iter()));
    assert_eq!(machine.connections, connections);
    assert!(machine.kept.keys().eq(listening.iter()));
    assert_eq!(real.answers.kept, waiting, "who waits for an answer");
    let memory = &real.memory;
    let has_frames = |place: &usize| memory.object_frames(Place::new(*place).unwrap()).is_some();
    let found: BTreeSet<usize> = (0..memory.places()).filter(has_frames).collect();
    assert_eq!(found, with_memory);

    let mut given = BTreeMap::new();
    for (place, program) in table.iter() {
        // Whoever shares the limit of its creator is no part of what that one has given.
        if let Some(creator) = program.creator.filter(|_| program.first == place) {
            // Of a program that has ended, only the result is left.
            let has_ended = program.state == State::Ended;
            let pages = if has_ended { 80 } else { program.limit.get() };
            *given.entry(creator.index()).or_insert(0) += pages;
        }
    }
    for (place, _) in table.iter() {
        let expected = given.get(&place.index()).copied().unwrap_or(0);
        let counted = memory.given(place);
        // Whoever has no memory left has given nothing.
        assert_eq!(counted.unwrap_or(0), expected, "what {place:?} has given");
    }

    for (place, program) in table.iter() {
        // No program can do more than the one that has created it.
        if let Some(creator) = program.creator.map(at) {
            let [own, above] = [program.first, creator.first].map(|first| at(first).limit);
            assert!(own <= above && program.priority <= creator.priority);
            for allowed in program.names.iter().flatten() {
                if allowed.connect {
                    assert!(creator.may_pass_on(Permission::Connect, &allowed.name));
                }
                if allowed.offer {
                    assert!(creator.may_pass_on(Permission::Offer, &allowed.name));
                }
            }
        }
        // Nobody waits for something that is there already, or can never come.
        match program.kept {
            Some(Kept::Wait(Some(child))) => {
                let child = at(child);
                assert_eq!(child.creator, Some(place));
                assert!(matches!(child.state, State::Running | State::Ending(_)));
            }
            Some(Kept::Wait(None)) => {
                assert!(program.begun > 0 && program.results.is_empty());
            }
            Some(Kept::Connect(name)) => {
                let server = table.server(&name).map(at);
                let announces = |server: &Program| server.next_announcement().is_some();
                assert!(server.is_none_or(announces));
            }
            None => {}
        }
    }
}
