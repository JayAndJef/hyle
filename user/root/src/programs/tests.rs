//! Tests of the process server against `docs/spec/process-server.md`.
//!
//! [`World`] plays the loop of the root program, the kernel and the memory server. After
//! every message, [`World::check`] looks whether a capability is left of an ended program,
//! and whether the notes about all programs agree with each other.

mod connecting;
mod creating;
mod ending;
mod fake;
mod hearing;
mod limits;
mod messages;
mod model;
mod sequences;

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

use protocol::memory::Limit;
use protocol::programs::{
    Answer, Ending, LAST_SLOT, ObjectKind, Permission, Priority, Request, StartAddress,
};
use protocol::{
    Badge, Error, Failure, Message, Name, ProgramNumber, ThreadNumber, TypedAnswer, TypedRequest,
};

use super::table::{Kept, Program, State};
use super::{Answers, Outside, Programs};
use crate::memory::{Memory, Storage};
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
struct World<M = FakeMemory> {
    programs: Box<Programs>,
    memory: M,
    machine: Fake,
    answers: Loop,
    /// The answers of the last message, by program, with what came along.
    last: BTreeMap<u64, (Message, Option<Given>)>,
    next_notification: u64,
}

/// The size of the archive in all tests: 3 Pages, the last one not full.
const ARCHIVE: u64 = 0x2001;

/// Where `init` starts in all tests.
const START: u64 = 0x40_1000;

/// RAM for 128 programs, and some more.
const PAGES: u64 = 128 * 80 + 100;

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
    fn real(storage: Storage<'a>, avx512: bool) -> Self {
        let pages = u32::try_from(ARCHIVE.div_ceil(4096)).unwrap();
        let ram = crate::fake::Fake::new(storage.chunks.len(), pages);
        let memory = Memory::new(storage).unwrap();
        Self::around(memory, Some(ram), Events::default(), avx512)
    }
}

impl<M: Checked> World<M> {
    fn around(memory: M, ram: Option<crate::fake::Fake>, events: Events, avx512: bool) -> Self {
        Self {
            programs: Box::new(Programs::new()),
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
        }
    }

    /// Calls a function of the process server with everything around it.
    fn with<T>(
        &mut self,
        action: impl FnOnce(&mut Programs, &mut Outside<'_, M, Fake, Loop>) -> T,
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
        self.machine.printed.clear();
        self.answers.events.borrow_mut().clear();
        self.machine.arrived = arrived;
        message.capability = arrived.map(|_| LAST_SLOT);
        if let Badge::Request(program) = badge {
            // If an older one was kept, nobody waits for that any more.
            self.answers.open.insert(program.get());
        }
        self.with(|programs, outside| programs.handle(outside, badge, &message));
        assert_eq!(self.machine.arrived, None, "its slot has to be empty");
        for (program, (answer, capability)) in std::mem::take(&mut self.answers.given) {
            let given = capability.map(|capability| self.machine.describe(capability));
            self.last.insert(program, (answer, given));
        }
        self.check();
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

    /// Makes a new program with a limit of 100 Pages and priority 10. Returns its number.
    fn child(&mut self, creator: u64) -> u64 {
        match self.ok(creator, create(100, 10)) {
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
        let table = &self.programs.table;
        let programs: Vec<(usize, &Program)> = table
            .iter()
            .map(|(place, program)| (place.index(), program))
            .collect();
        let at = |place: crate::machine::Place| table.get(place).expect("a program");

        let numbers: BTreeSet<u64> = programs.iter().map(|(_, p)| p.number.get()).collect();
        assert_eq!(numbers.len(), programs.len(), "a number is used twice");
        assert!(numbers.iter().all(|n| *n < self.programs.next_number));

        // What the kernel and the memory server have belongs to programs that live.
        let mut threads = BTreeMap::new();
        let mut objects = BTreeSet::new();
        let mut connections = BTreeMap::new();
        let mut services = BTreeSet::new();
        let mut waiting = BTreeSet::new();
        let mut listening = BTreeSet::new();
        for (index, program) in &programs {
            let number = program.number.get();
            if let State::Ended { .. } = program.state {
                let empty = Program::new(
                    program.number,
                    program.creator,
                    program.limit,
                    program.priority,
                );
                let mut own = std::format!("{program:?}");
                own = own.replace(&std::format!("{:?}", program.state), "New");
                assert_eq!(own, std::format!("{empty:?}"), "something is left");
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
            let servers: BTreeSet<_> = program.servers.iter().flatten().collect();
            assert_eq!(servers.len(), program.servers.iter().flatten().count());
            for service in program.services.iter().flatten() {
                assert!(program.may_offer(service));
                assert!(
                    services.insert(service.words()),
                    "two servers for {service}"
                );
            }
            if program.kept.is_some() {
                waiting.insert(number);
            }
            if program.listens {
                listening.insert(*index);
            }
            if program.state == State::New {
                assert!(program.kept.is_none() && !program.listens && program.objects == 0);
                assert!(servers.is_empty() && program.services.iter().all(Option::is_none));
            }
            self.check_news(program, &numbers);
        }
        let real = self.machine.threads.iter().map(|(place, thread)| {
            let number = thread.new.number.get();
            (*place, (number, thread.started.is_some()))
        });
        let real: BTreeMap<_, _> = real.collect();
        assert_eq!(real, threads);
        let badges = threads.iter().map(|(place, (number, _))| (*place, *number));
        let badges: BTreeMap<_, _> = badges.collect();
        assert_eq!(self.machine.roots, badges);
        assert_eq!(self.machine.endpoints, badges);
        let places = threads.keys().copied().collect();
        self.memory.check(&self.machine, &places);
        assert!(self.machine.objects.keys().eq(objects.iter()));
        assert_eq!(self.machine.connections, connections);
        assert!(self.machine.kept.keys().eq(listening.iter()));
        assert_eq!(self.answers.open, waiting, "who waits for an answer");

        for (_, program) in &programs {
            let Some(creator) = program.creator else {
                assert_eq!(program.number, ProgramNumber::INIT);
                continue;
            };
            let creator = at(creator);
            assert_eq!(creator.state, State::Running);
            // No program can do more than the one that has created it.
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
        for (_, program) in &programs {
            // Nobody waits for something that is there already, or can never come.
            let is_mine = |child: &Program| {
                child.creator.map(|creator| at(creator).number) == Some(program.number)
            };
            match program.kept {
                Some(Kept::Wait(Some(child))) => {
                    assert!(is_mine(at(child)) && at(child).state == State::Running);
                }
                Some(Kept::Wait(None)) => {
                    let mine = || programs.iter().filter(|(_, child)| is_mine(child));
                    assert!(mine().any(|(_, child)| child.state == State::Running));
                    let ended = |child: &Program| matches!(child.state, State::Ended { .. });
                    assert!(!mine().any(|(_, child)| ended(child)));
                }
                Some(Kept::Connect(name)) => assert!(!services.contains(&name.words())),
                None => {}
            }
        }
    }

    /// Checks what a program watches, and what it can still ask for.
    fn check_news(&self, program: &Program, numbers: &BTreeSet<u64>) {
        for (index, watched) in program.watched.iter().enumerate() {
            if *watched {
                let place = crate::machine::Place::new(index).unwrap();
                let watched = self.programs.table.get(place).expect("a program");
                assert_eq!(watched.state, State::Running);
            }
        }
        let news: Vec<u64> = program.news.iter().flatten().map(|n| n.get()).collect();
        let is_first = |index| {
            program
                .news
                .get::<usize>(index)
                .is_some_and(Option::is_some)
        };
        assert!((0..news.len()).all(is_first), "a gap in the news");
        assert_eq!(news.iter().collect::<BTreeSet<_>>().len(), news.len());
        for ended in news.iter().filter(|number| numbers.contains(number)) {
            assert_eq!(self.programs.table.running(*ended), None);
        }
        let watched = program.watched.iter().filter(|watched| **watched).count();
        assert!(watched + news.len() <= 128);
    }
}
