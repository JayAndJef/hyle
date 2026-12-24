//! Tests of the process server against `docs/spec/process-server.md`.
//!
//! [`World`] plays the loop of the root program, the kernel and the memory server. After
//! every message, and after every step of the work that is left, [`World::check`] looks
//! whether a capability is left of an ended program, and whether the notes about all programs
//! agree with each other.
//!
//! **Not a part of this branch at the moment:** `tests/model.rs` and `tests/sequences.rs`, the
//! model with its random sequences. They describe the rules from before families, and their
//! new version comes from another branch.

mod connecting;
mod creating;
mod ending;
mod fake;
mod hearing;
mod limits;
mod messages;
mod steps;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

use protocol::memory::Limit;
use protocol::programs::{
    Answer, Ending, LAST_SLOT, ObjectKind, Permission, Priority, Request, StartAddress,
};
use protocol::{
    Badge, Error, Failure, Message, Name, ProgramNumber, ThreadNumber, TypedAnswer, TypedRequest,
};

use super::table::{Kept, Phase, Program, State};
use super::{Answers, Outside, Programs, Sizes, Storage};
use crate::memory::{self, Memory};
use crate::program_machine::Capability;
use fake::{Arrived, Checked, Event, Events, Fake, FakeMemory, Given};

/// The loop of the root program, which knows who waits for an answer.
#[derive(Debug, Default)]
struct Loop {
    /// The programs with a request that has no answer yet.
    open: BTreeSet<u64>,
    /// The answers that were given, by program.
    given: BTreeMap<u64, (Message, Option<Capability>)>,
    /// The Threads that may continue after a fault.
    resumed: Vec<u64>,
    events: Events,
}

impl Answers for Loop {
    fn answer(&mut self, program: ProgramNumber, answer: Message, capability: Option<Capability>) {
        let number = program.get();
        self.events.borrow_mut().push(Event::Answer(number));
        assert!(self.open.remove(&number), "{number} does not wait");
        assert_eq!(answer.capability, None, "the library knows no slots");
        let older = self.given.insert(number, (answer, capability));
        assert_eq!(older, None, "{number} gets two answers");
    }

    fn resume(&mut self, program: ProgramNumber) {
        self.resumed.push(program.get());
    }
}

/// The process server with everything around it. The memory server is the one on paper,
/// or the real one.
#[derive(Debug)]
struct World<M: Checked = FakeMemory> {
    programs: Programs<'static>,
    memory: M,
    machine: Fake,
    answers: Loop,
    /// The answers of the last message, by program, with what came along.
    last: BTreeMap<u64, (Message, Option<Given>)>,
    next_notification: u64,
    /// Whether the work that a message leaves is done before the next one. Tests of the steps
    /// switch that off.
    works_at_once: bool,
}

std::thread_local! {
    /// The storage of all worlds that are gone. It lives as long as the tests, so that a world
    /// needs no lifetime.
    static STORAGE: RefCell<Vec<Storage<'static>>> = const { RefCell::new(Vec::new()) };
}

/// Returns space for 128 programs. It can still hold anything from another test.
fn storage() -> Storage<'static> {
    fn space<T: Clone>(value: T, count: usize) -> &'static mut [T] {
        std::vec![value; count].leak()
    }
    let used = STORAGE.with_borrow_mut(Vec::pop);
    used.unwrap_or_else(|| {
        let sizes = Sizes::new(128).unwrap();
        Storage {
            programs: space(Program::EMPTY, sizes.programs),
            numbers: space(7, sizes.numbers),
            services: space(7, sizes.services),
            waiting: space(7, sizes.waiting),
        }
    })
}

impl<M: Checked> Drop for World<M> {
    fn drop(&mut self) {
        let storage = self.programs.table.take_storage();
        // At the end of a thread, it can be too late for this.
        let _ = STORAGE.try_with(|all| all.borrow_mut().push(storage));
    }
}

/// The size of the archive in all tests: 3 Pages, the last one not full.
const ARCHIVE: u64 = 0x2001;

/// Where `init` starts in all tests.
const START: u64 = 0x40_1000;

/// RAM for 128 programs with a limit of 1,000 Pages, and some more.
const PAGES: u64 = 200_000;

fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn create(limit: u64, priority: u64) -> Request {
    Request::Create {
        limit: Limit::new(limit).unwrap(),
        priority: Priority::new(priority).unwrap(),
        avx512: false,
    }
}

fn allow(program: u64, permission: Permission, text: &str) -> Request {
    Request::Allow {
        program: ProgramNumber::new(program),
        permission,
        name: name(text),
    }
}

fn begin(program: u64) -> Request {
    Request::Begin {
        program,
        start: StartAddress::new(START).unwrap(),
        argument: 7,
    }
}

fn wait(program: u64) -> Request {
    Request::Wait {
        program: core::num::NonZeroU64::new(program),
    }
}

fn offer(text: &str) -> Request {
    Request::Offer { name: name(text) }
}

fn connect(text: &str) -> Request {
    Request::Connect { name: name(text) }
}

fn connect_later(text: &str) -> Request {
    Request::ConnectLater { name: name(text) }
}

const NOTIFICATION: Request = Request::Make {
    kind: ObjectKind::Notification,
};

const LISTEN: Request = Request::Listen {
    notification: LAST_SLOT,
};

const EXIT: Request = Request::Exit { code: 0 };

impl World {
    /// Starts the root program without `init`, on a computer with this many free Pages.
    fn empty(free: u64, avx512: bool) -> Self {
        let events = Events::default();
        let memory = FakeMemory {
            free,
            events: events.clone(),
            ..FakeMemory::default()
        };
        Self::around(memory, None, events, avx512)
    }

    /// Starts `init` too, on a computer with this many free Pages.
    fn with_pages(free: u64) -> Self {
        let mut world = Self::empty(free, false);
        world.boot();
        world
    }

    /// Starts `init` on a computer with enough RAM for 128 programs.
    fn new() -> Self {
        Self::with_pages(PAGES)
    }
}

impl<'a> World<Memory<'a>> {
    /// Starts the root program without `init`, with the real memory server. The computer
    /// has one chunk of 16 KiB for each of `storage`.
    fn real(storage: memory::Storage<'a>, avx512: bool) -> Self {
        let pages = u32::try_from(ARCHIVE.div_ceil(4096)).unwrap();
        let ram = crate::fake::Fake::new(storage.chunks.len(), pages);
        let memory = Memory::new(storage).unwrap();
        Self::around(memory, Some(ram), Events::default(), avx512)
    }
}

impl<M: Checked> World<M> {
    fn around(memory: M, ram: Option<crate::fake::Fake>, events: Events, avx512: bool) -> Self {
        Self {
            programs: Programs::new(storage()).unwrap(),
            memory,
            machine: Fake {
                avx512,
                ram,
                events: events.clone(),
                ..Fake::default()
            },
            answers: Loop {
                events,
                ..Loop::default()
            },
            last: BTreeMap::new(),
            next_notification: 0,
            works_at_once: true,
        }
    }

    /// Calls a function of the process server with everything around it.
    fn with<T>(
        &mut self,
        action: impl FnOnce(&mut Programs<'static>, &mut Outside<'_, M, Fake, Loop>) -> T,
    ) -> T {
        let mut outside = Outside {
            memory: &mut self.memory,
            machine: &mut self.machine,
            answers: &mut self.answers,
        };
        action(&mut self.programs, &mut outside)
    }

    fn boot(&mut self) {
        let start = StartAddress::new(START).unwrap();
        self.with(|programs, outside| {
            let limit = Limit::new(outside.memory.free_pages()).unwrap();
            programs.create_init(outside, limit, ARCHIVE).unwrap();
            programs.begin_init(outside, start, ARCHIVE).unwrap();
        });
        self.check();
    }

    /// Passes one message to the process server, as the loop does.
    fn handle(&mut self, badge: Badge, mut message: Message, arrived: Option<Arrived>) {
        self.last.clear();
        self.answers.resumed.clear();
        self.machine.signals.clear();
        self.answers.events.borrow_mut().clear();
        self.machine.arrived = arrived;
        message.capability = arrived.map(|_| LAST_SLOT);
        if let Badge::Request(program) = badge {
            // If an older one was kept, nobody waits for that any more.
            self.answers.open.insert(program.get());
        }
        self.with(|programs, outside| programs.handle(outside, badge, &message));
        assert_eq!(self.machine.arrived, None, "its slot has to be empty");
        self.collect_answers();
        self.check();
        while self.works_at_once && self.step() {}
    }

    /// Lets the process server do one step of the work that is left. Returns whether there was
    /// something to do.
    fn step(&mut self) -> bool {
        let had_work = self.programs.work_priority().is_some();
        let worked = self.with(Programs::step);
        assert_eq!(worked, had_work);
        self.collect_answers();
        self.check();
        worked
    }

    /// Turns the answers from the library into those that the programs get.
    fn collect_answers(&mut self) {
        for (program, (answer, capability)) in std::mem::take(&mut self.answers.given) {
            let given = capability.map(|capability| self.machine.describe(capability));
            let older = self.last.insert(program, (answer, given));
            assert_eq!(older, None, "{program} gets two answers");
        }
    }

    /// Returns the answer that this program has got to `request` with the last message, or
    /// `None` if it has got none.
    fn answer_to(&self, program: u64, request: &Request) -> Option<Result<Answer, Error>> {
        let (mut message, given) = *self.last.get(&program)?;
        message.capability = given.map(|_| LAST_SLOT);
        Some(match Answer::decode(request, &message) {
            Ok(answer) => Ok(answer),
            Err(Failure::Error(error)) => Err(error),
            Err(Failure::Malformed) => panic!("{message:?} is no answer to {request:?}"),
        })
    }

    /// Returns what this program has got along with its last answer.
    fn given(&self, program: u64) -> Option<Given> {
        self.last.get(&program)?.1
    }

    /// Sends a request without a capability. Returns its answer, if one comes at once.
    fn ask(&mut self, program: u64, request: Request) -> Option<Result<Answer, Error>> {
        self.handle(Badge::Request(number(program)), request.encode(), None);
        self.answer_to(program, &request)
    }

    /// Sends a request that has to fail.
    fn refused(&mut self, program: u64, request: Request) -> Error {
        let before = std::format!("{:?}", self.programs);
        let error = self.ask(program, request).expect("an answer").unwrap_err();
        let after = std::format!("{:?}", self.programs);
        assert_eq!(before, after, "a request that fails changes nothing");
        assert_eq!(self.answers.events.borrow().len(), 1, "only the answer");
        error
    }

    /// Sends a request that has to succeed at once.
    fn ok(&mut self, program: u64, request: Request) -> Answer {
        self.ask(program, request).expect("an answer").unwrap()
    }

    /// Sends a request that has to wait.
    fn kept(&mut self, program: u64, request: Request) {
        assert_eq!(self.ask(program, request), None);
        assert!(self.last.is_empty());
    }

    /// Sends `listen` with a new Notification that belongs to `owner`.
    fn listen_with(&mut self, program: u64, owner: u64) -> u64 {
        self.next_notification += 1;
        let notification = self.next_notification;
        self.machine.owners.insert(notification, owner);
        self.listen(program, Some(Arrived::Notification(notification)))
            .unwrap();
        notification
    }

    fn listen(&mut self, program: u64, arrived: Option<Arrived>) -> Result<Answer, Error> {
        self.handle(Badge::Request(number(program)), LISTEN.encode(), arrived);
        self.answer_to(program, &LISTEN).unwrap()
    }

    /// Lets a program cause a fault, with the four words of the kernel's message.
    fn fault(&mut self, program: u64, words: [u64; 4]) {
        let badge = Badge::Fault {
            program: number(program),
            thread: ThreadNumber::default(),
        };
        let message = Message {
            label: 0xfa17,
            words,
            capability: None,
        };
        self.handle(badge, message, None);
    }

    /// Makes a new program with priority 10. It has a limit of 1,000 Pages if `init` creates
    /// it, and otherwise of 100. Returns its number.
    fn child(&mut self, creator: u64) -> u64 {
        let limit = if creator == 1 { 1000 } else { 100 };
        match self.ok(creator, create(limit, 10)) {
            Answer::Create { program } => program.get(),
            other => panic!("{other:?}"),
        }
    }

    /// Makes a program that may do this, and starts it.
    fn spawn(&mut self, creator: u64, names: &[(Permission, &str)]) -> u64 {
        let program = self.child(creator);
        for (permission, text) in names {
            self.ok(creator, allow(program, *permission, text));
        }
        self.ok(creator, begin(program));
        program
    }

    /// Makes a server that offers `text`, and returns its number.
    fn server(&mut self, text: &str) -> u64 {
        let server = self.spawn(1, &[(Permission::Offer, text)]);
        self.ok(server, offer(text));
        server
    }

    /// Makes a client that is connected to `text`, and returns its number.
    fn client(&mut self, text: &str) -> u64 {
        let client = self.spawn(1, &[(Permission::Connect, text)]);
        self.ok(client, connect(text));
        client
    }

    /// Takes the answer to `wait` apart.
    fn result(&self, program: u64, request: &Request) -> (u64, Ending) {
        match self.answer_to(program, request) {
            Some(Ok(Answer::Wait { program, ending })) => (program.get(), ending),
            other => panic!("{other:?}"),
        }
    }

    /// Asks for all news.
    fn news(&mut self, program: u64) -> Vec<u64> {
        let mut news = Vec::new();
        while let Answer::NextGone {
            program: Some(ended),
        } = self.ok(program, Request::NextGone)
        {
            assert!(news.len() < 128, "a program is returned twice");
            news.push(ended.get());
        }
        news
    }

    /// Checks everything that has to hold between two messages.
    fn check(&self) {
        self.programs.check();
        let table = &self.programs.table;
        let at = |place: crate::machine::Place| table.get(place).expect("a program");

        // What the kernel and the memory server have belongs to programs that still need it.
        let (mut threads, mut roots) = (BTreeMap::new(), BTreeMap::new());
        let (mut ports, mut listening) = (BTreeSet::new(), BTreeSet::new());
        let (mut endpoints, mut objects) = (BTreeMap::new(), BTreeSet::new());
        let mut connections = BTreeMap::new();
        let mut services = BTreeSet::new();
        let mut waiting = BTreeSet::new();
        let mut with_memory = BTreeSet::new();
        for (place, program) in table.iter() {
            let (index, number) = (place.index(), program.number.get());
            // How far the end of the program has come: which phases are still to come.
            let (lives, comes) = match program.state {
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
                    (false, phases.iter().position(|p| *p == phase).unwrap())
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
            assert_eq!(program.has_endpoint, comes >= 3);
            if comes >= 3 {
                endpoints.insert(index, number);
                objects.extend((0..program.objects).map(|object| (index, object)));
            } else {
                assert_eq!(program.services, [None; 4]);
            }
            if comes >= 4 {
                roots.insert(index, number);
            } else {
                let servers = program.servers.iter();
                assert!(servers.copied().all(|entry| entry.server.is_none()));
                assert!(program.watched.iter().all(|entry| entry.number.is_none()));
                assert!(!program.listens && !program.has_ports);
            }
            if comes < 2 {
                assert!(program.clients.is_empty());
            }
            if program.has_ports {
                ports.insert(index);
            }
            if program.listens {
                listening.insert(index);
            }
            let mut servers = BTreeSet::new();
            for (slot, server) in program.servers.iter().enumerate() {
                if let Some(server) = server.server {
                    assert!(servers.insert(server), "two connections with one server");
                    if at(server).has_endpoint {
                        connections.insert((index, slot), (server.index(), number));
                    }
                }
            }
            for service in program.services.iter().flatten() {
                assert!(program.may_offer(&service.name));
                services.insert(service.name.words());
                let waits = table.first_waiting(&service.name);
                assert!(waits.is_none() || !service.is_announced);
            }
            if program.kept.is_some() {
                assert_eq!(program.state, State::Running);
                waiting.insert(number);
            }
            if program.state == State::New {
                assert!(!program.listens && program.objects == 0);
                assert!(servers.is_empty() && program.services == [None; 4]);
            }
        }
        let real = self.machine.threads.iter().map(|(place, thread)| {
            let number = thread.new.number.get();
            (*place, (number, thread.started.is_some()))
        });
        let real: BTreeMap<_, _> = real.collect();
        assert_eq!(real, threads);
        assert_eq!(self.machine.roots, roots);
        assert_eq!(self.machine.endpoints, endpoints);
        assert!(self.machine.ports.keys().eq(ports.iter()));
        self.memory.check(&self.machine, &with_memory);
        assert!(self.machine.objects.keys().eq(objects.iter()));
        assert_eq!(self.machine.connections, connections);
        assert!(self.machine.kept.keys().eq(listening.iter()));
        assert_eq!(self.answers.open, waiting, "who waits for an answer");

        for (place, program) in table.iter() {
            // No program can do more than the one that has created it.
            if let Some(creator) = program.creator.map(at) {
                assert!(program.limit <= creator.limit && program.priority <= creator.priority);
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
}
