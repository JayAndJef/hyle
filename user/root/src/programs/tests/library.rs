//! The real process server and the real memory server, with a kernel on paper that panics if
//! it is asked for something that the real one would refuse.
//!
//! **This is the only file of these tests with names and signatures of the library.** If one
//! of them changes, only this file has to follow. It assumes these, which did not exist when
//! it was written:
//!
//! - `Programs::step(&mut self, outside) -> bool`
//! - two actions of `ProgramMachine` for ports, see [`Fake::give_ports`]
//! - that the memory server frees the AddressSpace of a program at the very end
//!
//! `Programs::new` and `Sizes::new` have to learn how many programs there can be:
//! [`Computer::places`]. If the root program keeps a CapTable for each program, the kernel
//! on paper needs an action for that too.

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::string::String;
use std::vec;
use std::vec::Vec;

use protocol::memory::{Access, Limit, PAGE_SIZE};
use protocol::programs::{Ending, ObjectKind, PortRange, StartAddress};
use protocol::{Badge, Error, Message, ProgramNumber};

use super::subject::{Arrived, Computer, Event, Given, Seen, Subject, Thread as SeenThread};
use crate::fake::{Fake as Ram, Object};
use crate::frames::ChunkNote;
use crate::machine::{Borrowed, Chunk, Contents, Frame, Machine, Parts, Place};
use crate::memory::{Bucket, FrameNote, Memory, Program as MemoryNote, Sizes, Storage};
use crate::program_machine::{CannotSignal, Capability, Connection, NewThread, ProgramMachine};
use crate::programs::table::{Kept, Program, State};
use crate::programs::{Answers, Outside, Programs};

/// The notes of the memory server for one computer.
#[derive(Debug)]
struct Notes {
    chunks: Vec<ChunkNote>,
    frames: Vec<FrameNote>,
    buckets: Vec<Bucket>,
    programs: Vec<MemoryNote>,
}

impl Notes {
    fn new(computer: Computer) -> Self {
        let sizes = Sizes::new(chunks_of(computer)).unwrap();
        Self {
            chunks: vec![ChunkNote::EMPTY; sizes.chunks],
            frames: vec![FrameNote::EMPTY; sizes.frames],
            buckets: vec![Bucket::EMPTY; sizes.buckets],
            programs: vec![MemoryNote::EMPTY; sizes.programs],
        }
    }

    fn storage(&mut self) -> Storage<'_> {
        Storage {
            chunks: &mut self.chunks,
            frames: &mut self.frames,
            buckets: &mut self.buckets,
            programs: &mut self.programs,
        }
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
}

impl Answers for Loop {
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>) {
        self.answers.push((program.get(), answer, capability));
    }

    fn resume(&mut self, program: ProgramNumber) {
        self.resumed.push(program.get());
    }
}

/// The process server and the memory server with the kernel on paper.
#[derive(Debug)]
struct Real<'a> {
    programs: Box<Programs>,
    memory: Memory<'a>,
    machine: Fake,
    answers: Loop,
}

impl<'a> Real<'a> {
    fn new(notes: &'a mut Notes, computer: Computer) -> Self {
        let archive = u32::try_from(super::ARCHIVE.div_ceil(PAGE_SIZE)).unwrap();
        Self {
            programs: Box::new(Programs::new()),
            memory: Memory::new(notes.storage()).unwrap(),
            machine: Fake::new(Ram::new(chunks_of(computer), archive), computer.avx512),
            answers: Loop::default(),
        }
    }

    /// Calls a function of the process server with everything around it.
    fn call<T>(
        &mut self,
        action: impl FnOnce(&mut Programs, &mut Outside<'_, Memory<'a>, Fake, Loop>) -> T,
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
        self.call(|programs, outside| programs.handle(outside, badge, message));
        assert_eq!(self.machine.arrived, None, "its slot has to be empty");
    }

    fn step(&mut self) -> bool {
        self.call(|programs, outside| programs.step(outside))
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
        Seen {
            free: self.memory.free_pages(),
            ..self.machine.seen()
        }
    }

    fn notes(&self) -> String {
        std::format!("{:?} {}", self.programs, self.memory.notes())
    }

    fn check(&self, is_settled: bool) {
        self.memory.check(&self.machine.ram);
        if is_settled {
            check_notes(&self.programs, &self.machine);
        }
    }

    fn own(&mut self, notification: u64, owner: u64) {
        self.machine.owners.insert(notification, owner);
    }

    fn take_back(&mut self, notification: u64) {
        self.machine.revoked.insert(notification);
    }

    fn can_reach(&self, program: u64, address: u64, access: Access) -> bool {
        let place = self.machine.place_of(program);
        place.is_some_and(|place| self.machine.ram.reach(place, address, access).is_some())
    }

    fn write(&mut self, program: u64, address: u64, value: u64) -> bool {
        let place = self.machine.place_of(program);
        place.is_some_and(|place| self.machine.ram.write(place, address, value))
    }

    fn read(&self, program: u64, address: u64) -> Option<u64> {
        let place = self.machine.place_of(program)?;
        self.machine.ram.read(place, address)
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
    /// To which program each Notification belongs.
    owners: BTreeMap<u64, u64>,
    /// The Notifications that nobody can signal any more.
    revoked: BTreeSet<u64>,
    /// What is in the slot for a capability that arrives.
    arrived: Option<Arrived>,
    events: Vec<Event>,
}

impl Fake {
    fn new(ram: Ram, avx512: bool) -> Self {
        Self {
            avx512,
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
            owners: BTreeMap::new(),
            revoked: BTreeSet::new(),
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

    /// Hands ports to a new program. In the library, this is an action of
    /// [`ProgramMachine`], and belongs into the implementation below.
    #[expect(dead_code, reason = "the library has no such action yet")]
    fn give_ports(&mut self, place: Place, ports: PortRange) {
        assert_eq!(self.ports.insert(place.index(), ports), None);
    }

    /// Undoes [`give_ports`](Self::give_ports), and takes away every copy.
    #[expect(dead_code, reason = "the library has no such action yet")]
    fn take_ports(&mut self, place: Place) {
        self.note(Event::TakePorts(self.numbers[&place.index()]));
        assert!(self.ports.remove(&place.index()).is_some());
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
        for (place, number) in &self.numbers {
            if !self.ram.is_empty(Place::new(*place).unwrap()) {
                seen.memory.insert(*number);
            }
        }
        seen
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
        };
        assert_eq!(self.threads.insert(place, thread), None);
    }

    fn give_root(&mut self, place: Place, number: ProgramNumber) {
        assert_eq!(self.roots.insert(place.index(), number.get()), None);
    }

    fn take_root(&mut self, place: Place) {
        self.note(Event::TakeRoot(self.numbers[&place.index()]));
        assert!(self.roots.remove(&place.index()).is_some());
    }

    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64) {
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None);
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

    fn print(&mut self, text: &str) {
        panic!("the root program prints nothing for others: {text}");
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
}

/// Checks the notes of the process server against each other and against the kernel. No
/// step is left.
fn check_notes(programs: &Programs, machine: &Fake) {
    let table = &programs.table;
    let all: Vec<(usize, &Program)> = table
        .iter()
        .map(|(place, program)| (place.index(), program))
        .collect();
    let at = |place: Place| table.get(place).expect("a program");
    let numbers: BTreeSet<u64> = all.iter().map(|(_, p)| p.number.get()).collect();
    assert_eq!(numbers.len(), all.len(), "a number is used twice");
    assert!(numbers.iter().all(|n| *n < programs.next_number));

    let mut threads = BTreeMap::new();
    let mut objects = BTreeSet::new();
    let mut connections = BTreeMap::new();
    let mut services = BTreeSet::new();
    let mut listening = BTreeSet::new();
    for (index, program) in &all {
        let number = program.number.get();
        if let State::Ended { .. } = program.state {
            assert!(program.objects == 0 && !program.listens && program.kept.is_none());
            assert!(program.servers.iter().all(Option::is_none));
            assert!(program.services.iter().all(Option::is_none));
            assert!(program.news.iter().all(Option::is_none));
            continue;
        }
        threads.insert(*index, (number, program.state == State::Running));
        objects.extend((0..program.objects).map(|object| (*index, object)));
        for (slot, server) in program.servers.iter().enumerate() {
            if let Some(server) = server {
                assert_eq!(at(*server).state, State::Running);
                connections.insert((*index, slot), (server.index(), number));
            }
        }
        for service in program.services.iter().flatten() {
            assert!(program.may_offer(service));
            let is_new = services.insert(service.words());
            assert!(is_new, "two servers for {service}");
        }
        if program.listens {
            listening.insert(*index);
        }
        let news: Vec<u64> = program.news.iter().flatten().map(|n| n.get()).collect();
        assert!(program.news.iter().take(news.len()).all(Option::is_some));
        assert_eq!(news.iter().collect::<BTreeSet<_>>().len(), news.len());
        assert!(news.iter().all(|ended| table.running(*ended).is_none()));
    }
    let real = machine.threads.iter().map(|(place, thread)| {
        let number = thread.new.number.get();
        (*place, (number, thread.started.is_some()))
    });
    assert_eq!(real.collect::<BTreeMap<_, _>>(), threads);
    assert!(machine.objects.keys().eq(objects.iter()));
    assert_eq!(machine.connections, connections);
    assert!(machine.kept.keys().eq(listening.iter()));

    for (_, program) in &all {
        if let Some(Kept::Connect(name)) = program.kept {
            assert!(!services.contains(&name.words()), "it is there already");
        }
        let Some(creator) = program.creator else {
            assert_eq!(program.number, ProgramNumber::INIT);
            continue;
        };
        // No program can do more than the one that has created it.
        let creator = at(creator);
        assert_eq!(creator.state, State::Running);
        assert!(program.limit <= creator.limit && program.priority <= creator.priority);
        for allowed in program.names.iter().flatten() {
            let mut kinds = Vec::new();
            kinds.extend(
                allowed
                    .connect
                    .then_some(protocol::programs::Permission::Connect),
            );
            kinds.extend(
                allowed
                    .offer
                    .then_some(protocol::programs::Permission::Offer),
            );
            for kind in kinds {
                assert!(creator.may_pass_on(kind, &allowed.name));
            }
        }
    }
}
