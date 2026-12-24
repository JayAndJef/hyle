//! A model of `docs/spec/process-server.md`, for the random sequences.
//!
//! It names programs by their numbers and keeps lists of any length, so it shares no idea
//! with the real one. Reading requests is left to the crate `protocol`, which has its own
//! tests.
//!
//! **It watches, and does not predict.** A family ends in small steps, and the page leaves
//! open which program comes next. So the model sees each answer and what the kernel has
//! left, checks that the page allows it, and follows.
//!
//! Only one moment stays uncertain. When the memory of a program is free, the root program
//! still has to tell those that watch it, and that can take a step more. Until no step is
//! left, the model accepts both for this program:
//!
//! | What | Between two steps | When no step is left |
//! |---|---|---|
//! | What counts for the creator | The whole limit. As soon as the memory of all of the family is free, 80 is right too | 80 |
//! | Its place | In use. As soon as its memory is free, others may have it | Free |
//! | The answer to `wait` | Only if the memory of all of the family is free | Has come |
//! | `next_gone` | Returns only programs whose memory is free, but not yet all of them | Returns all |

use std::collections::{BTreeMap, BTreeSet};
use std::string::{String, ToString};
use std::vec::Vec;

use protocol::memory::Request as MemoryRequest;
use protocol::programs::{Ending, ObjectKind, Permission, Request};
use protocol::{Argument, Error, Message, Name, TypedRequest};

use super::subject::{Arrived, Computer, Event, Given, Seen};

/// An answer: words and capability, or an error.
pub(super) type Reply = Result<([u64; 4], Option<Given>), Error>;

const NOTHING: Reply = Ok(([0; 4], None));

/// How many Pages one step frees at most, with the PageTables and slots that belonged to them.
const STEP_PAGES: u64 = 256;

/// How many programs one step tells of an end, or gives a service for which they wait.
const STEP_PROGRAMS: usize = 64;

/// How many free pieces of 4 Pages are always enough for a new program. With fewer, it depends
/// on how the other free Pages lie.
const ENOUGH: u64 = 21;

/// The most Pages that three PageTables of each level count for two places.
const MOST_TABLES: u64 = 12;

/// Reads an answer.
pub(super) fn reply_of((message, given): &(Message, Option<Given>)) -> Reply {
    match Error::decode(message) {
        Some(error) => Err(error),
        None => {
            assert_eq!(message.label, 0);
            Ok((message.words, *given))
        }
    }
}

/// How much of a program is left. Each part goes only after the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rest {
    /// It has its Thread.
    All,
    /// The Thread is gone.
    Stopped,
    /// All capabilities are gone that it has got.
    NoCapabilities,
    /// Its services, its Endpoint and its objects are gone.
    NoEndpoint,
    /// Its memory is free.
    Nothing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Waits {
    /// For the end of this program, or of any for 0.
    End(u64),
    Service(String),
}

/// How many Pages count for a program, without those that it has given away. If nobody has
/// asked, only two limits are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Own {
    least: u64,
    most: u64,
}

#[derive(Clone, Debug)]
pub(super) struct Program {
    /// 0 for `init`.
    pub(super) creator: u64,
    pub(super) limit: u64,
    priority: u64,
    pub(super) has_begun: bool,
    /// How it has ended, if that is not only because of a program above it.
    ending: Option<Ending>,
    pub(super) rest: Rest,
    /// Its whole family is gone for certain, and only the result is left.
    is_ended: bool,
    /// When the last memory of its family was free.
    cleared: u64,
    own: Own,
    /// How many Pages have counted for ranges of others. Those of a share that has ended go
    /// on counting without any RAM.
    rooms: u64,
    /// The names from `allow`, with whether it may connect and offer.
    names: BTreeMap<String, (bool, bool)>,
    services: BTreeSet<String>,
    pub(super) servers: BTreeSet<u64>,
    objects: Vec<ObjectKind>,
    ports: Option<(u64, u64)>,
    /// In the order in which `init` has given them.
    interrupts: Vec<u64>,
    notification: Option<u64>,
    /// The programs that it watches, and those that have ended and that it has not asked
    /// for yet.
    pub(super) watched: BTreeSet<u64>,
    /// How many signals still have to come, and how many more may.
    signals: (u64, u64),
    waits: Option<Waits>,
}

impl Program {
    /// Whether it runs, for itself and for all others. That is so until its Thread is
    /// destroyed.
    fn is_running(&self) -> bool {
        self.has_begun && self.rest == Rest::All
    }
}

/// What the model compares after a message or a step.
#[derive(Clone, Copy, Debug)]
enum Cause {
    /// A message, with which this program loses its Thread, and no other one.
    Message(Option<u64>),
    Step,
}

#[derive(Debug)]
pub(super) struct Model {
    computer: Computer,
    pub(super) programs: BTreeMap<u64, Program>,
    pub(super) next: u64,
    /// When the memory of each program was free, also of those that nobody can name any more.
    /// This is also the order in which they were cleaned up.
    gone: BTreeMap<u64, u64>,
    /// Counts messages and steps.
    now: u64,
    /// When no step was left for the last time.
    settled: u64,
    pub(super) revoked: BTreeSet<u64>,
    owners: BTreeMap<u64, u64>,
    /// How `init` has ended.
    pub(super) init_ending: Option<Ending>,
    /// How many Pages were free at the end of the last message or step.
    free: u64,
    /// How many pieces were free as a whole then.
    free_pieces: u64,
}

impl Model {
    /// Starts with `init` running.
    pub(super) fn new(computer: Computer, seen: &Seen) -> Self {
        let mut model = Self {
            computer,
            programs: BTreeMap::new(),
            next: 1,
            gone: BTreeMap::new(),
            now: 1,
            settled: 1,
            revoked: BTreeSet::new(),
            owners: BTreeMap::new(),
            init_ending: None,
            free: seen.free,
            free_pieces: seen.free_pieces,
        };
        model.add(0, computer.given, 62);
        let init = model.program(1);
        init.has_begun = true;
        init.own = Own {
            least: super::INIT_PAGES,
            most: super::INIT_PAGES,
        };
        model
    }

    fn add(&mut self, creator: u64, limit: u64, priority: u64) -> u64 {
        let number = self.next;
        self.next += 1;
        let program = Program {
            creator,
            limit,
            priority,
            has_begun: false,
            ending: None,
            rest: Rest::All,
            is_ended: false,
            cleared: 0,
            rooms: 0,
            own: Own {
                least: 80,
                most: 80,
            },
            names: BTreeMap::new(),
            services: BTreeSet::new(),
            servers: BTreeSet::new(),
            objects: Vec::new(),
            ports: None,
            interrupts: Vec::new(),
            notification: None,
            watched: BTreeSet::new(),
            signals: (0, 0),
            waits: None,
        };
        self.programs.insert(number, program);
        number
    }

    fn program(&mut self, number: u64) -> &mut Program {
        self.programs.get_mut(&number).unwrap()
    }

    /// Which programs can still send requests, from the lowest number to the highest.
    pub(super) fn running(&self) -> Vec<u64> {
        let programs = self.programs.iter();
        let running = programs.filter(|(_, program)| program.is_running());
        running.map(|(number, _)| *number).collect()
    }

    /// Who waits for an answer.
    pub(super) fn waiting(&self) -> BTreeSet<u64> {
        let programs = self.programs.iter();
        let waiting = programs.filter(|(_, program)| program.waits.is_some());
        waiting.map(|(number, _)| *number).collect()
    }

    /// The Notifications that are kept.
    pub(super) fn notifications(&self) -> Vec<u64> {
        let programs = self.programs.values();
        programs
            .filter_map(|program| program.notification)
            .collect()
    }

    /// Notes to which program a Notification belongs.
    pub(super) fn own(&mut self, notification: u64, owner: u64) {
        self.owners.insert(notification, owner);
        let lives = |program: &Program| program.rest < Rest::NoEndpoint;
        if !self.programs.get(&owner).is_some_and(lives) {
            self.revoked.insert(notification);
        }
    }

    /// Whether this program, or one above it, has ended, and the root program is not done
    /// with that.
    pub(super) fn is_ending(&self, number: u64) -> bool {
        let mut next = self.programs.get(&number);
        while let Some(program) = next {
            if program.ending.is_some() && !program.is_ended {
                return true;
            }
            next = self.programs.get(&program.creator);
        }
        false
    }

    /// How much a request can still leave to a program: what it has now, or less.
    pub(super) fn left(&self, who: u64) -> u64 {
        let given: u64 = self
            .children(who)
            .iter()
            .map(|c| self.counts(*c).most)
            .sum();
        let program = &self.programs[&who];
        program.limit.saturating_sub(program.own.most + given)
    }

    pub(super) fn children(&self, creator: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let children = programs.filter(|(_, program)| program.creator == creator);
        children.map(|(number, _)| *number).collect()
    }

    /// A program, those that it has created, and so on.
    pub(super) fn family(&self, first: u64) -> Vec<u64> {
        let mut family = Vec::from([first]);
        let mut index = 0;
        while let Some(number) = family.get(index) {
            family.extend(self.children(*number));
            index += 1;
        }
        family
    }

    /// Whether nothing is left of the whole family of a program that has ended.
    fn is_clear(&self, number: u64) -> bool {
        let family = self.family(number);
        let mut family = family.iter().map(|number| &self.programs[number]);
        family.all(|program| program.rest == Rest::Nothing)
    }

    /// Whether the result of this program can be there already.
    fn may_have_ended(&self, number: u64) -> bool {
        let program = &self.programs[&number];
        program.is_ended || (program.ending.is_some() && self.is_clear(number))
    }

    /// How many Pages a program counts for its creator.
    fn counts(&self, number: u64) -> Own {
        let program = &self.programs[&number];
        let least = if self.may_have_ended(number) {
            80
        } else {
            program.limit
        };
        let most = if program.is_ended { 80 } else { program.limit };
        Own { least, most }
    }

    /// Every sum that can count for the programs of `who` now.
    fn given(&self, who: u64) -> BTreeSet<u64> {
        let mut sums = BTreeSet::from([0]);
        for child in self.children(who) {
            let Own { least, most } = self.counts(child);
            let more = |count: u64| sums.iter().map(move |sum| sum + count);
            sums = more(least).chain(more(most)).collect();
        }
        sums
    }

    pub(super) fn may_connect(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        who == 1 || names.get(name).is_some_and(|(connect, _)| *connect)
    }

    pub(super) fn may_offer(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        who == 1
            || name.starts_with(&(who.to_string() + "/"))
            || names.get(name).is_some_and(|(_, offer)| *offer)
    }

    pub(super) fn server(&self, name: &str) -> Option<u64> {
        let mut programs = self.programs.iter();
        let server = programs.find(|(_, program)| program.services.contains(name));
        server.map(|(number, _)| *number)
    }

    /// Whether `who` may watch `other` and share memory with it, if that one runs.
    fn is_partner(&self, who: u64, other: u64) -> bool {
        self.programs.get(&other).is_some_and(|program| {
            program.creator == who
                || program.servers.contains(&who)
                || self.programs[&who].servers.contains(&other)
        })
    }

    /// Whether `who` may watch `other`, and share memory with it.
    pub(super) fn knows(&self, who: u64, other: u64) -> bool {
        self.programs.contains_key(&who)
            && self.is_partner(who, other)
            && self.programs[&other].is_running()
    }

    /// Checks a fact: a program at which `who` asks for something is new.
    fn new_child(&self, who: u64, number: u64) -> Result<(), Error> {
        match self.programs.get(&number) {
            Some(program) if program.creator == who => {
                if program.has_begun || program.rest != Rest::All {
                    Err(Error::NotAllowed)
                } else {
                    Ok(())
                }
            }
            _ => Err(Error::NotFound),
        }
    }

    /// Notes what a message has led to.
    ///
    /// `answers` are all answers that were given. What the memory server decides about
    /// addresses and RAM is checked only roughly, because it has tests of its own.
    pub(super) fn message(
        &mut self,
        who: u64,
        message: &Message,
        arrived: Option<Arrived>,
        events: &[Event],
        seen: &Seen,
    ) {
        self.now += 1;
        let mut answers = answers_in(events);
        let reply = answers.remove(&who);
        let can_ask = self.programs.get(&who).is_some_and(Program::is_running);
        let mut stopped = None;
        if let Some(program) = self.programs.get_mut(&who) {
            program.waits = None;
        }
        if can_ask {
            stopped = self.request(who, message, arrived, reply);
        } else {
            assert_eq!(reply, Some(Err(Error::Gone)), "{who} is not there");
        }
        if let Some(Err(_)) = reply {
            assert_eq!(seen.free, self.free, "a failed request changes no memory");
        }
        let has_listened = message.label == 0x2_001b && reply == Some(NOTHING);
        self.follow(Cause::Message(stopped), &answers, events, seen);
        self.signals(events, has_listened.then_some(who));
        self.compare(seen);
    }

    /// Notes what a fault has led to.
    pub(super) fn fault(&mut self, who: u64, words: [u64; 4], events: &[Event], seen: &Seen) {
        self.now += 1;
        let [fault, address, _, instruction] = words;
        let is_there = self.programs.get(&who).is_some_and(Program::is_running);
        let is_resumed = events.contains(&Event::Resume(who));
        let mut stopped = None;
        if is_resumed {
            assert!(is_there && fault == 14, "{who} cannot go on");
            // It may have got a Page instead of one whose share has ended.
            self.program(who).own.most += 1;
        } else if is_there {
            let address = if fault == 14 { address } else { 0 };
            let how = 2 + 256 * fault;
            let ending = Ending::from_words([how, address, instruction]).unwrap();
            stopped = self.end(who, ending);
        }
        self.follow(Cause::Message(stopped), &answers_in(events), events, seen);
        self.signals(events, None);
        self.compare(seen);
    }

    /// Notes what a step has done. `has_more` is what it has returned.
    pub(super) fn step(&mut self, has_more: bool, events: &[Event], seen: &Seen) {
        self.now += 1;
        let free = self.free;
        self.follow(Cause::Step, &answers_in(events), events, seen);
        self.signals(events, None);
        assert!(seen.free >= free, "a step takes RAM");
        let freed = seen.free - free;
        assert!(freed <= STEP_PAGES, "a step frees {freed}: {events:?}");
        if !has_more {
            self.settle();
        }
        self.compare(seen);
    }

    /// No step is left. So everything that could take a while has happened.
    fn settle(&mut self) {
        self.settled = self.now;
        for number in self.programs.keys().copied().collect::<Vec<_>>() {
            let Some(program) = self.programs.get(&number) else {
                continue;
            };
            if program.ending.is_some() && !program.is_ended {
                assert!(self.is_clear(number), "the family of {number} is not gone");
                let cleared = self.clear_time(number);
                self.forget_below(number);
                if number == 1 {
                    // Nobody asks for its result.
                    self.programs.remove(&number);
                    continue;
                }
                let program = self.program(number);
                (program.is_ended, program.cleared) = (true, cleared);
            }
        }
        for (number, program) in &self.programs {
            assert!(program.is_ended || program.rest == Rest::All);
            assert!(
                program.is_ended || program.signals.0 == 0,
                "{number} has heard nothing"
            );
            match &program.waits {
                Some(Waits::End(wanted)) => {
                    let children = self.children(*number);
                    let mut children = children.iter().filter(|c| [0, **c].contains(wanted));
                    let is_there = children.any(|child| self.programs[child].is_ended);
                    assert!(!is_there, "{number} waits for something that is there");
                }
                Some(Waits::Service(name)) => {
                    assert_eq!(self.server(name), None, "{number} waits for {name}");
                }
                None => {}
            }
        }
        for program in self.programs.values_mut() {
            program.signals.1 = 0;
            assert!(!program.is_ended || program.waits.is_none());
        }
    }

    /// Forgets all programs of a family but the first one.
    fn forget_below(&mut self, first: u64) {
        for number in self.family(first).into_iter().skip(1) {
            let program = self.programs.remove(&number).unwrap();
            assert_eq!(program.waits, None, "{number} waits for ever");
        }
    }

    /// Notes that a program has ended by itself, or was stopped. Returns it, if it loses its
    /// Thread with this message.
    fn end(&mut self, number: u64, ending: Ending) -> Option<u64> {
        // An older result stays.
        if self.programs[&number].rest != Rest::All {
            return None;
        }
        self.program(number).ending = Some(ending);
        if number == 1 {
            self.init_ending = Some(ending);
        }
        Some(number)
    }

    /// Checks that `reply` is one of these. `None` stands for an answer that comes later.
    fn check(reply: Option<Reply>, allowed: &[Option<Reply>]) {
        assert!(allowed.contains(&reply), "{reply:?} is none of {allowed:?}");
    }

    /// Checks the answer to `connect`, and notes the connection.
    fn connect(&mut self, who: u64, name: &str, reply: Option<Reply>, waits: bool) {
        if !self.may_connect(who, name) || self.programs[&who].services.contains(name) {
            return Self::check(reply, &[Some(Err(Error::NotAllowed))]);
        }
        let missing = if waits {
            None
        } else {
            Some(Err(Error::NotFound))
        };
        let Some(server) = self.server(name) else {
            Self::check(reply, &[missing]);
            return;
        };
        let given = Given::Connection { server, badge: who };
        let success = Some(Ok(([server, 0, 0, 0], Some(given))));
        // A service is there until the server loses its Endpoint, also without a Thread. As
        // long, the server counts among the 32.
        let servers = &self.programs[&who].servers;
        let is_full = !servers.contains(&server) && servers.len() >= 32;
        let expected = if is_full {
            Some(Err(Error::LimitReached))
        } else {
            success
        };
        Self::check(reply, &[expected]);
        if reply == success {
            self.program(who).servers.insert(server);
        }
    }

    /// Checks the answer of `wait`, and forgets the program whose result it is.
    fn result(&mut self, who: u64, wanted: u64, words: [u64; 4]) {
        let [number, how, third, fourth] = words;
        assert!(
            wanted == 0 || wanted == number,
            "{number} instead of {wanted}"
        );
        let children = self.children(who);
        assert!(children.contains(&number), "{number} is not one of {who}");
        assert!(self.may_have_ended(number), "{number} has not ended");
        let ending = self.programs[&number].ending.unwrap();
        assert_eq!(ending.words(), [how, third, fourth]);
        for other in children {
            if wanted == 0 && self.may_have_ended(other) {
                let is_first = self.clear_time(other) < self.clear_time(number);
                assert!(!is_first, "{other} has ended before {number}");
            }
        }
        self.forget_below(number);
        self.programs.remove(&number);
    }

    /// When the memory of a whole family was free.
    fn clear_time(&self, number: u64) -> u64 {
        let program = &self.programs[&number];
        if program.is_ended {
            return program.cleared;
        }
        let family = self.family(number);
        let gone = family.iter().map(|member| self.gone[member]);
        gone.max().unwrap()
    }

    /// Checks the answer to a request, and does what the request does. Returns the program
    /// that loses its Thread with it.
    fn request(
        &mut self,
        who: u64,
        message: &Message,
        arrived: Option<Arrived>,
        reply: Option<Reply>,
    ) -> Option<u64> {
        if message.label >> 16 == 1 {
            self.memory(who, message, reply.expect("no operation waits"));
            return None;
        }
        let request = match Request::decode(message) {
            Ok(request) => request,
            Err(error) => {
                Self::check(reply, &[Some(Err(error))]);
                return None;
            }
        };
        let invalid = |argument| Some(Err(Error::InvalidArgument(argument)));
        let fails = |error| Some(Err(error));
        let done = Some(NOTHING);
        match request {
            Request::Describe => Self::check(reply, &[Some(Ok(([2, 1, 0, 0], None)))]),
            Request::Create {
                limit,
                priority,
                avx512,
            } => {
                let (limit, priority) = (limit.get(), priority.get());
                let allowed = self.answers_to_create(who, limit, priority, avx512);
                Self::check(reply, &allowed);
                if let Some(Ok(_)) = reply {
                    assert!(self.free >= 80, "there was no RAM for this");
                    self.add(who, limit, priority);
                }
            }
            Request::Fill {
                program, target, ..
            } => match self.new_child(who, program) {
                Err(error) => Self::check(reply, &[fails(error)]),
                Ok(()) => {
                    let allowed = [
                        done,
                        fails(Error::NotFound),
                        fails(Error::AlreadyExists),
                        fails(Error::LimitReached),
                        fails(Error::OutOfMemory),
                    ];
                    Self::check(reply, &allowed);
                    if reply == done {
                        let pages = target.get().pages().get();
                        let own = &mut self.program(program).own;
                        own.least += pages;
                        own.most += pages + MOST_TABLES;
                    }
                }
            },
            Request::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.map_or(0, |program| program.get());
                self.allow(who, program, permission, &name, reply);
            }
            Request::GivePorts { program, ports } => {
                let ports = (ports.first(), ports.count());
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if who != 1 => fails(Error::NotAllowed),
                    Ok(()) if self.programs[&program].ports.is_some() => {
                        fails(Error::AlreadyExists)
                    }
                    Ok(()) => done,
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).ports = Some(ports);
                }
            }
            Request::GiveInterrupt { program, interrupt } => {
                let number = interrupt.get();
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if who != 1 => fails(Error::NotAllowed),
                    Ok(()) => {
                        let interrupts = &self.programs[&program].interrupts;
                        if interrupts.contains(&number) {
                            fails(Error::AlreadyExists)
                        } else if interrupts.len() == 4 {
                            fails(Error::LimitReached)
                        } else {
                            done
                        }
                    }
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).interrupts.push(number);
                }
            }
            Request::Begin { program, .. } => match self.new_child(who, program) {
                Err(error) => Self::check(reply, &[fails(error)]),
                Ok(()) => {
                    Self::check(reply, &[done]);
                    self.program(program).has_begun = true;
                }
            },
            Request::Exit { code } => {
                // Whoever has asked with a borrowed capability gets `Gone`.
                Self::check(reply, &[fails(Error::Gone)]);
                return self.end(who, Ending::Exited { code });
            }
            Request::Stop { program } => {
                if self.new_child(who, program) == Err(Error::NotFound) {
                    Self::check(reply, &[fails(Error::NotFound)]);
                } else {
                    Self::check(reply, &[done]);
                    return self.end(program, Ending::Stopped);
                }
            }
            Request::Wait { program } => {
                let wanted = program.map_or(0, core::num::NonZero::get);
                self.wait(who, wanted, reply);
            }
            Request::Make { kind } => {
                let objects = &mut self.program(who).objects;
                let (of, index) = (who, objects.len());
                if index == 32 {
                    Self::check(reply, &[fails(Error::LimitReached)]);
                } else {
                    objects.push(kind);
                    let kind = kind.number();
                    let given = Given::Object { of, index, kind };
                    Self::check(reply, &[Some(Ok(([0; 4], Some(given))))]);
                }
            }
            Request::Offer { name } => self.offer(who, name.as_str(), reply),
            Request::Connect { name } => self.connect(who, name.as_str(), reply, false),
            Request::ConnectLater { name } => {
                self.connect(who, name.as_str(), reply, true);
                if reply.is_none() {
                    let service = Waits::Service(name.as_str().to_string());
                    self.program(who).waits = Some(service);
                }
            }
            Request::Listen { .. } => match arrived {
                Some(Arrived::Notification(number)) if !self.revoked.contains(&number) => {
                    Self::check(reply, &[done]);
                    // The signal at the start is enough for all that happened before. But if
                    // a program is gone, and nobody was told yet, another one can come.
                    let is_new =
                        |gone: &&u64| self.gone.get(gone).is_some_and(|gone| *gone > self.settled);
                    let news = self.programs[&who].watched.iter().filter(is_new).count();
                    let program = self.program(who);
                    program.notification = Some(number);
                    let older = program.signals.0 + program.signals.1;
                    program.signals = (0, older.max(u64::try_from(news).unwrap()));
                }
                _ => Self::check(reply, &[invalid(Argument::Capability)]),
            },
            Request::Watch { program } => {
                let own = &self.programs[&who];
                let is_full = own.watched.len() >= 128 && !own.watched.contains(&program);
                let expected = if !self.knows(who, program) {
                    fails(Error::NotFound)
                } else if is_full {
                    fails(Error::LimitReached)
                } else {
                    done
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(who).watched.insert(program);
                }
            }
            Request::Unwatch { program } => {
                Self::check(reply, &[done]);
                let is_gone = self.gone.contains_key(&program);
                let own = self.program(who);
                if own.watched.remove(&program) && is_gone && own.signals.0 > 0 {
                    // The signal for this one may still come, and need not.
                    own.signals.0 -= 1;
                    own.signals.1 += 1;
                }
            }
            Request::NextGone => self.next_gone(who, reply),
        }
        None
    }

    fn answers_to_create(
        &self,
        who: u64,
        limit: u64,
        priority: u64,
        avx512: bool,
    ) -> Vec<Option<Reply>> {
        let own = &self.programs[&who];
        if priority > own.priority {
            return Vec::from([Some(Err(Error::NotAllowed))]);
        }
        if avx512 && !self.computer.avx512 {
            return Vec::from([Some(Err(Error::NotFound))]);
        }
        let all = self.programs.len();
        // Those of an ending family disappear one by one, or together.
        let mut places = self.programs.iter();
        let is_certain = |(number, program): &(&u64, &Program)| {
            let creator = self.programs.get(&program.creator);
            let has_creator = creator.is_none_or(|creator| creator.rest == Rest::All);
            has_creator || !(program.is_ended || self.programs[number].rest == Rest::Nothing)
        };
        let certain = places.by_ref().filter(is_certain).count();
        let count = |count: usize| u64::try_from(count).unwrap();
        let given = self.given(who);
        let (least, most) = (given.first().unwrap(), given.last().unwrap());
        let mut allowed = Vec::new();
        let is_too_much = own.own.most + most + limit > own.limit;
        if count(all) >= self.computer.places || is_too_much {
            allowed.push(Some(Err(Error::LimitReached)));
        }
        let can_fit = own.own.least + least + limit <= own.limit;
        if count(certain) < self.computer.places && can_fit {
            allowed.push(Some(Ok(([self.next, 0, 0, 0], None))));
            if self.free_pieces < ENOUGH {
                allowed.push(Some(Err(Error::OutOfMemory)));
            }
        }
        allowed
    }

    fn allow(
        &mut self,
        who: u64,
        program: u64,
        permission: Permission,
        name: &Name,
        reply: Option<Reply>,
    ) {
        let text = name.as_str();
        let connect = permission != Permission::Offer;
        let offer = permission != Permission::Connect;
        let may_offer = self.may_offer(who, text);
        let may_connect = may_offer || self.may_connect(who, text);
        let expected = match self.new_child(who, program) {
            Err(error) => Err(error),
            Ok(()) if (offer && !may_offer) || (connect && !may_connect) => Err(Error::NotAllowed),
            Ok(()) => {
                let names = &self.programs[&program].names;
                if names.len() == 16 && !names.contains_key(text) {
                    Err(Error::LimitReached)
                } else {
                    NOTHING
                }
            }
        };
        Self::check(reply, &[Some(expected)]);
        if reply == Some(NOTHING) {
            let names = &mut self.program(program).names;
            let entry = names.entry(text.to_string()).or_default();
            *entry = (entry.0 || connect, entry.1 || offer);
        }
    }

    fn wait(&mut self, who: u64, wanted: u64, reply: Option<Reply>) {
        let children = self.children(who);
        if wanted != 0 && !children.contains(&wanted) {
            return Self::check(reply, &[Some(Err(Error::NotFound))]);
        }
        let mut wanted_ones = children;
        wanted_ones.retain(|child| wanted == 0 || *child == wanted);
        let is_new = |child: &u64| self.new_child(who, *child).is_ok();
        let error = if wanted == 0 {
            Error::NotFound
        } else {
            Error::NotAllowed
        };
        if wanted_ones.iter().all(is_new) {
            return Self::check(reply, &[Some(Err(error))]);
        }
        let is_certain = |child: &u64| self.programs[child].is_ended;
        match reply {
            Some(Ok((words, None))) => self.result(who, wanted, words),
            Some(_) => panic!("{reply:?} is no result"),
            None => {
                assert!(!wanted_ones.iter().any(is_certain), "a result is there");
                self.program(who).waits = Some(Waits::End(wanted));
            }
        }
    }

    fn offer(&mut self, who: u64, name: &str, reply: Option<Reply>) {
        let success = Some(Ok(([0; 4], Some(Given::Endpoint { of: who }))));
        let expected = if !self.may_offer(who, name) {
            Some(Err(Error::NotAllowed))
        } else if self.server(name).is_some() {
            // Also if the server has ended, until it loses its Endpoint.
            Some(Err(Error::AlreadyExists))
        } else if self.programs[&who].services.len() == 4 {
            Some(Err(Error::LimitReached))
        } else {
            success
        };
        Self::check(reply, &[expected]);
        if reply == success {
            self.program(who).services.insert(name.to_string());
        }
    }

    fn next_gone(&mut self, who: u64, reply: Option<Reply>) {
        let Some(Ok(([number, 0, 0, 0], None))) = reply else {
            panic!("{reply:?} is no answer to `next_gone`");
        };
        let watched = self.programs[&who].watched.iter();
        let mut gone = watched.filter(|watched| self.gone.contains_key(watched));
        if number == 0 {
            let sure = gone.find(|gone| self.gone[gone] <= self.settled);
            assert_eq!(sure, None, "{who} is not told of an end");
        } else {
            assert!(
                gone.clone().any(|gone| *gone == number),
                "no news: {number}"
            );
            let first = gone.find(|other| self.gone[other] < self.gone[&number]);
            assert_eq!(first, None, "it was cleaned up before {number}");
            self.program(who).watched.remove(&number);
        }
    }

    /// Checks roughly what the memory server answers, and notes how much counts.
    fn memory(&mut self, who: u64, message: &Message, reply: Reply) {
        let request = match MemoryRequest::decode(message) {
            Ok(request) => request,
            Err(error) => return assert_eq!(reply, Err(error)),
        };
        let given = self.given(who);
        let limit = self.programs[&who].limit;
        let may_share = match request {
            MemoryRequest::Share { program, .. } => self.knows(who, program),
            _ => false,
        };
        let program = self.program(who);
        let own = &mut program.own;
        match (request, reply) {
            (MemoryRequest::Describe, _) => assert_eq!(reply, Ok(([1, 1, 0, 0], None))),
            (MemoryRequest::Usage, Ok(([used, of, third, 0], None))) => {
                assert_eq!(of, limit);
                assert!(used <= limit, "{who} has {used} of {limit}");
                assert!(given.contains(&third), "{who} gives {third}, not {given:?}");
                let count = used - third;
                assert!((own.least..=own.most).contains(&count), "{count}, {own:?}");
                (own.least, own.most) = (count, count);
            }
            (MemoryRequest::Map { place, .. }, Ok(_)) => {
                let pages = match place {
                    protocol::memory::Place::Any(pages) => pages.get(),
                    protocol::memory::Place::At(range) => range.pages().get(),
                };
                own.least += pages;
                own.most += pages + MOST_TABLES;
            }
            (MemoryRequest::Map { .. }, Err(Error::LimitReached)) => {
                let most = own.most + given.last().unwrap() + 256 + MOST_TABLES;
                assert!(most > limit, "{who} has enough left");
            }
            (MemoryRequest::MapShared { .. }, Ok(([_, pages, _, 0], None))) => {
                let rooms = 2 * pages.div_ceil(127);
                own.least += rooms;
                own.most += rooms + MOST_TABLES;
                program.rooms += rooms;
            }
            (MemoryRequest::Unmap { .. }, Ok(_)) => own.least = 80,
            (MemoryRequest::Share { .. }, Ok(_)) => {
                assert!(may_share, "{who} shares with a stranger");
            }
            (_, Err(error)) => assert_ne!(error, Error::Gone),
            _ => panic!("{reply:?} is no answer to {request:?}"),
        }
    }

    /// Follows what has happened to the programs that end.
    fn follow(
        &mut self,
        cause: Cause,
        answers: &BTreeMap<u64, Reply>,
        events: &[Event],
        seen: &Seen,
    ) {
        let mut changed = Vec::new();
        for (number, program) in &self.programs {
            let rest = self.rest_of(*number, program, seen);
            assert!(rest >= program.rest, "{number} comes back");
            if rest != program.rest {
                changed.push((*number, program.rest, rest));
            }
        }
        for (number, before, after) in &changed {
            self.check_change(cause, *number, *before, *after);
        }
        assert!(
            changed.len() <= 1,
            "one step is about one program: {changed:?}"
        );
        let first = changed.first().map(|(number, ..)| *number);
        match cause {
            // This happens at once, and not only with the next step.
            Cause::Message(stopped) => assert_eq!(stopped, first, "who has lost its Thread"),
            Cause::Step => self.check_step(events, first),
        }
        for (number, _, rest) in changed {
            self.lose(number, rest);
        }
        assert!(answers.len() <= STEP_PROGRAMS, "one step answers too many");
        for (who, reply) in answers {
            self.late_answer(*who, *reply);
        }
        for (number, program) in &self.programs {
            let is_late = program.rest != Rest::All && program.waits.is_some();
            assert!(
                !is_late,
                "{number} has ended, and still waits for an answer"
            );
        }
        self.free = seen.free;
        self.free_pieces = seen.free_pieces;
    }

    /// How much of a program the kernel has.
    fn rest_of(&self, number: u64, program: &Program, seen: &Seen) -> Rest {
        let is_kept = |kept: &u64| !self.revoked.contains(kept);
        if seen.threads.contains_key(&number) {
            Rest::All
        } else if seen.roots.contains(&number)
            || seen.ports.contains_key(&number)
            || seen.interrupts.contains_key(&number)
            || seen.kept.get(&number).is_some_and(is_kept)
            || seen.connections.iter().any(|(client, _)| *client == number)
        {
            Rest::Stopped
        } else if seen.endpoints.contains(&number) || seen.objects.contains_key(&number) {
            Rest::NoCapabilities
        } else if seen.memory.contains(&number) {
            Rest::NoEndpoint
        } else {
            assert!(program.is_ended || seen.has_nothing_of(number));
            Rest::Nothing
        }
    }

    /// Checks whether a program may lose this now.
    fn check_change(&self, cause: Cause, number: u64, before: Rest, after: Rest) {
        let program = &self.programs[&number];
        assert!(self.is_ending(number), "{number} has not ended");
        if before == Rest::All {
            assert_eq!(after, Rest::Stopped, "a step stops, or cleans up");
            // From the top down. The first one of a family is stopped with a message.
            let is_next = match cause {
                Cause::Message(_) => program.ending.is_some(),
                Cause::Step => self.programs[&program.creator].rest != Rest::All,
            };
            assert!(is_next, "{number} is stopped before its creator");
        } else {
            // Of one of the families in which it is, everybody is stopped.
            let mut first = number;
            loop {
                let above = &self.programs[&first];
                let family = self.family(first);
                let mut family = family.iter().map(|member| self.programs[member].rest);
                if above.ending.is_some() && family.all(|rest| rest != Rest::All) {
                    break;
                }
                first = above.creator;
                assert_ne!(first, 0, "{number} is cleaned up before all are stopped");
            }
        }
    }

    /// Checks that a step has worked for one program, in the order of the page.
    fn check_step(&self, events: &[Event], changed: Option<u64>) {
        let mut subject = changed;
        let mut last = 0;
        let mut signals = 0;
        for event in events {
            let (number, rank) = match event {
                Event::StopThread(number) => (*number, 1),
                Event::TakeRoot(number)
                | Event::TakePorts(number)
                | Event::TakeInterrupt(number)
                | Event::Disconnect(number)
                | Event::DropNotification(number) => (*number, 2),
                Event::DestroyObjects(number) => (*number, 3),
                Event::FreeMemory(number) => (*number, 4),
                Event::Signal { .. } => {
                    signals += 1;
                    assert!([0, 4, 5].contains(&last), "the memory is not free yet");
                    last = 5;
                    continue;
                }
                Event::Answer(..) => continue,
                Event::Resume(number) => panic!("{number} had no fault"),
            };
            assert_eq!(*subject.get_or_insert(number), number, "two programs");
            assert!(rank >= last, "the wrong order: {events:?}");
            last = rank;
        }
        assert!(signals <= STEP_PROGRAMS, "one step tells too many");
    }

    /// Notes what a program has lost.
    fn lose(&mut self, number: u64, rest: Rest) {
        self.program(number).rest = rest;
        if rest >= Rest::NoCapabilities {
            let program = self.program(number);
            program.names.clear();
            program.servers.clear();
            program.ports = None;
            program.interrupts.clear();
            program.notification = None;
            program.watched.clear();
            program.signals = (0, 0);
        }
        if rest >= Rest::NoEndpoint {
            self.program(number).services.clear();
            self.program(number).objects.clear();
            for other in self.programs.values_mut() {
                other.servers.remove(&number);
            }
            let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
            self.revoked.extend(owned.map(|(number, _)| *number));
        }
        if rest == Rest::Nothing {
            self.gone.insert(number, self.now);
            for watcher in self.programs.values_mut() {
                if watcher.watched.contains(&number) && watcher.notification.is_some() {
                    watcher.signals.0 += 1;
                }
            }
        }
        // Nobody can signal those any more.
        for program in self.programs.values_mut() {
            if program
                .notification
                .is_some_and(|kept| self.revoked.contains(&kept))
            {
                program.signals = (0, 0);
            }
        }
    }

    /// Checks an answer to a request that was kept.
    fn late_answer(&mut self, who: u64, reply: Reply) {
        let program = self.programs.get_mut(&who).expect("a program");
        let waits = program.waits.take().expect("a kept request");
        if reply == Err(Error::Gone) {
            assert_ne!(program.rest, Rest::All, "{who} has not ended");
            return;
        }
        assert_eq!(
            program.rest,
            Rest::All,
            "{who} gets something after its end"
        );
        match (waits, reply) {
            (Waits::End(wanted), Ok((words, None))) => self.result(who, wanted, words),
            (Waits::Service(name), _) => {
                assert!(self.server(&name).is_some(), "nobody offers {name}");
                assert_ne!(reply, Err(Error::NotFound), "it waits until there is one");
                self.connect(who, &name, Some(reply), false);
            }
            _ => panic!("{reply:?} is no result"),
        }
    }

    /// Checks who was signalled. `listener` calls `listen`, and gets one signal
    /// for that.
    fn signals(&mut self, events: &[Event], mut listener: Option<u64>) {
        for event in events {
            let Event::Signal {
                program: who,
                notification,
            } = event
            else {
                continue;
            };
            let revoked = self.revoked.contains(notification);
            let program = self.programs.get_mut(who).expect("a program");
            assert_eq!(program.notification, Some(*notification));
            assert!(!revoked, "nobody can signal {notification}");
            if listener == Some(*who) {
                listener = None;
            } else if program.signals.0 > 0 {
                program.signals.0 -= 1;
            } else {
                assert!(program.signals.1 > 0, "{who} gets a signal for nothing");
                program.signals.1 -= 1;
            }
        }
        assert_eq!(listener, None, "no signal at the start");
    }

    /// The Notification of somebody was taken back, so no signal has to come.
    pub(super) fn take_back(&mut self, notification: u64) {
        self.revoked.insert(notification);
        for program in self.programs.values_mut() {
            if program.notification == Some(notification) {
                program.signals = (0, 0);
            }
        }
    }

    /// Checks that the kernel has what the model says, and nothing else, and the rules that
    /// hold after every message and every step.
    fn compare(&self, seen: &Seen) {
        let programs = self.programs.keys().copied().collect::<BTreeSet<u64>>();
        assert!(
            seen.memory.is_subset(&programs),
            "nobody knows this program"
        );
        for (number, program) in &self.programs {
            if program.rest != Rest::All {
                continue;
            }
            let thread = &seen.threads[number];
            assert_eq!(thread.priority, program.priority);
            assert_eq!(thread.started.is_some(), program.has_begun);
            let objects = seen.objects.get(number);
            assert_eq!(objects.map_or(&[][..], |objects| objects), program.objects);
            assert_eq!(seen.ports.get(number), program.ports.as_ref());
            let interrupts = seen.interrupts.get(number);
            let interrupts = interrupts.map_or(&[][..], |interrupts| interrupts);
            assert_eq!(interrupts, program.interrupts);
            assert!(seen.endpoints.contains(number) && seen.roots.contains(number));
            let connections = seen.connections.iter();
            let servers = connections.filter(|(client, _)| client == number);
            let servers: BTreeSet<u64> = servers.map(|(_, server)| *server).collect();
            assert_eq!(servers, program.servers, "the servers of {number}");
            // The root program finds out only at the next signal that one is gone.
            let kept = seen.kept.get(number).copied();
            let is_revoked = |kept: u64| self.revoked.contains(&kept);
            if !program.notification.is_some_and(is_revoked) {
                assert_eq!(kept, program.notification);
            }
        }
        self.check_limits();

        // No RAM is lost. What a program has is in what counts for it.
        let living = self.programs.values();
        let living = living.filter(|program| program.rest != Rest::Nothing);
        let used: u64 = living.map(|program| program.own.most).sum();
        assert!(seen.free + used >= self.computer.pages, "RAM is lost");
        let sum: u64 = self
            .programs
            .values()
            .filter(|program| program.rest == Rest::All)
            .map(|program| program.own.least)
            .sum();
        // Two Pages of each stand for slots, and the rooms of a share that has ended count
        // on. So this is only a lower limit.
        let rooms: u64 = self.programs.values().map(|program| program.rooms).sum();
        let slack = 2 * u64::try_from(self.programs.len()).unwrap() + rooms;
        assert!(
            seen.free <= self.computer.pages + slack - sum,
            "RAM is there twice"
        );
    }

    /// How many Pages a family has at least, with 80 for each result.
    fn family_pages(&self, first: u64) -> u64 {
        if self.may_have_ended(first) {
            return 80;
        }
        let children = self.children(first);
        let below: u64 = children.iter().map(|child| self.family_pages(*child)).sum();
        self.programs[&first].own.least + below
    }

    /// Checks that nobody has more than its limit, and no family more than that of its first
    /// program.
    fn check_limits(&self) {
        for (number, program) in &self.programs {
            if program.is_ended {
                continue;
            }
            let given = self.given(*number);
            let own = program.own.least + given.first().unwrap();
            assert!(own <= program.limit, "{number} has {own}");
            let all = self.family_pages(*number);
            assert!(all <= program.limit, "the family of {number} has {all}");
        }
    }
}

/// Returns all answers by program.
fn answers_in(events: &[Event]) -> BTreeMap<u64, Reply> {
    let answers = events.iter().filter_map(|event| match event {
        Event::Answer(program, message, given) => Some((*program, reply_of(&(*message, *given)))),
        _ => None,
    });
    answers.collect()
}
