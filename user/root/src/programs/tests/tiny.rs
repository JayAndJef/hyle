//! A tiny root program that follows `docs/spec` word by word, without any care for speed.
//!
//! It shows two things about the tests. All of them pass with it, so they do not ask for
//! more than the pages say. And if it makes a [`Mistake`], the random sequences notice
//! that. It is not the model: the [model](super::model) only watches, and accepts everything
//! that the pages allow. This one has to decide.

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::string::{String, ToString};
use std::vec::Vec;

use protocol::memory::{ARCHIVE_START, Access, CHOICE_START, MAP_END, PAGE_SIZE, STACK_START};
use protocol::memory::{Place, Request as MemoryRequest};
use protocol::programs::{Crash, Ending, ObjectKind, Permission, Request};
use protocol::{Argument, Badge, Error, Message, TypedRequest};

use super::subject::{Arrived, Computer, Event, Given, Seen, Subject, Thread};

/// Something that the tiny root program does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mistake {
    /// The limits of its programs do not count for a creator.
    GivesTooMuch,
    /// `create` allows one Page less than is left.
    GivesTooLittle,
    /// The limit of a program comes back as soon as it is stopped.
    LimitComesBackEarly,
    /// A result counts as nothing.
    ResultIsFree,
    /// A result goes on counting as the whole limit.
    ResultIsExpensive,
    /// There is one place more than the RAM allows.
    OnePlaceTooMany,
    /// Results do not take up a place.
    ResultsTakeNoPlace,
    /// `wait` answers when the program is gone, and not its family.
    WaitIsEarly,
    /// `wait` with 0 returns the newest result.
    WaitIsBackwards,
    /// `wait` does not answer at the end.
    WaitForgets,
    /// A later end replaces the result.
    LastEndingCounts,
    /// The lowest program is stopped first.
    StopsFromBelow,
    /// Each program is cleaned up as soon as it is stopped.
    CleansBeforeAllAreStopped,
    /// Programs that were created during the ending are missed.
    MissesNewPrograms,
    /// The children of an ended program go to `init`.
    HandsOver,
    /// Memory goes before the Endpoint.
    WrongOrder,
    /// Somebody hears of the end before the memory is free.
    TellsEarly,
    /// Only watchers of the first program of a family hear of its end.
    TellsOnlyOfTheFirst,
    /// `next_gone` returns the newest first.
    NewsAreBackwards,
    /// The Notification is not signalled.
    DoesNotSignal,
    /// `unwatch` leaves what has ended already.
    UnwatchLeavesNews,
    /// `unwatch` leaves what has not ended yet.
    UnwatchLeavesWatch,
    /// One Page of each program is lost.
    LosesRam,
    /// One Page of each program is given back twice.
    FreesTwice,
    /// One step frees everything.
    StepIsLarge,
    /// One step stops two programs.
    StepStopsTwo,
    /// `step` says that nothing is left while there is.
    StepGivesUp,
    /// The ports stay.
    KeepsPorts,
    /// Everybody can hand out ports.
    EverybodyGivesPorts,
    /// A second range of ports replaces the first.
    PortsTwice,
    /// The interrupts stay.
    KeepsInterrupts,
    /// Everybody can hand out interrupts.
    EverybodyGivesInterrupts,
    /// A program can get an interrupt that it has already.
    InterruptTwice,
    /// A program can get more than 4 interrupts.
    FifthInterrupt,
    /// The newest interrupt is in slot 3.
    InterruptsAreBackwards,
    /// The kept request of an ended program gets no answer.
    LeavesSomebodyWaiting,
    /// A service stays after the end of its server.
    KeepsService,
    /// A program can ask after its Thread was destroyed.
    AnswersTheDead,
    /// The connections of an ended client stay.
    KeepsConnections,
    /// The third word of `usage` holds only what runs.
    UsageForgetsResults,
    /// The Thread of the first program of a family is destroyed only with the next step.
    FirstStopsLate,
    /// A kept request gets its answer only when the Endpoint is destroyed.
    GoneComesLate,
    /// Nobody can watch a program any more as soon as one above it has ended.
    EndingIsSeen,
    /// The services of a program end with its Thread.
    ServicesEndEarly,
    /// The place of a program is free as soon as it is stopped.
    PlaceIsFreeEarly,
    /// `next_gone` returns first what was stopped first.
    NewsByTheStop,
    /// `wait` with 0 returns first what was stopped first.
    WaitByTheStop,
    /// The kept request of a program gets no answer when `init` ends.
    InitLeavesOthers,
}

impl Mistake {
    pub(super) const ALL: [Self; 48] = [
        Self::GivesTooMuch,
        Self::GivesTooLittle,
        Self::LimitComesBackEarly,
        Self::ResultIsFree,
        Self::ResultIsExpensive,
        Self::OnePlaceTooMany,
        Self::ResultsTakeNoPlace,
        Self::WaitIsEarly,
        Self::WaitIsBackwards,
        Self::WaitForgets,
        Self::LastEndingCounts,
        Self::StopsFromBelow,
        Self::CleansBeforeAllAreStopped,
        Self::MissesNewPrograms,
        Self::HandsOver,
        Self::WrongOrder,
        Self::TellsEarly,
        Self::TellsOnlyOfTheFirst,
        Self::NewsAreBackwards,
        Self::DoesNotSignal,
        Self::UnwatchLeavesNews,
        Self::UnwatchLeavesWatch,
        Self::LosesRam,
        Self::FreesTwice,
        Self::StepIsLarge,
        Self::StepStopsTwo,
        Self::StepGivesUp,
        Self::KeepsPorts,
        Self::EverybodyGivesPorts,
        Self::PortsTwice,
        Self::KeepsInterrupts,
        Self::EverybodyGivesInterrupts,
        Self::InterruptTwice,
        Self::FifthInterrupt,
        Self::InterruptsAreBackwards,
        Self::LeavesSomebodyWaiting,
        Self::KeepsService,
        Self::AnswersTheDead,
        Self::KeepsConnections,
        Self::UsageForgetsResults,
        Self::FirstStopsLate,
        Self::GoneComesLate,
        Self::EndingIsSeen,
        Self::ServicesEndEarly,
        Self::PlaceIsFreeEarly,
        Self::NewsByTheStop,
        Self::WaitByTheStop,
        Self::InitLeavesOthers,
    ];
}

/// An answer without its form: words and capability.
type Reply = Result<Words, Error>;

/// The words of an answer, and what comes along.
type Words = ([u64; 4], Option<Given>);

fn length(length: usize) -> u64 {
    u64::try_from(length).unwrap()
}

const NOTHING: Reply = Ok(([0; 4], None));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    New,
    Running,
    /// How much has been taken back: from 0 on, as in [`Tiny::clean`].
    Ending(u8),
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Waits {
    End(u64),
    Service(String),
}

/// A range that another program shares.
#[derive(Clone, Debug)]
struct Loan {
    first: u64,
    count: u64,
    access: Access,
    /// `None` after its end.
    share: Option<u64>,
    replaced: BTreeSet<u64>,
}

#[derive(Clone, Debug)]
struct Share {
    owner: u64,
    borrower: u64,
    first: u64,
    count: u64,
    access: Access,
}

#[derive(Clone, Debug)]
struct Program {
    creator: u64,
    limit: u64,
    state: State,
    thread: Option<Thread>,
    has_root: bool,
    has_endpoint: bool,
    has_memory: bool,
    names: BTreeMap<String, (bool, bool)>,
    services: BTreeSet<String>,
    servers: BTreeSet<u64>,
    objects: Vec<ObjectKind>,
    ports: Option<(u64, u64)>,
    interrupts: Vec<u64>,
    notification: Option<u64>,
    watched: BTreeSet<u64>,
    news: VecDeque<u64>,
    waits: Option<Waits>,
    /// How it has ended by itself. `None` for those that end with somebody above them.
    ending: Option<Ending>,
    /// Its Pages by number, without stack and archive.
    pages: BTreeMap<u64, Access>,
    loans: Vec<Loan>,
    archive: u64,
    /// The Pages that it has used.
    touched: BTreeSet<u64>,
    /// How many Pages have been freed during its end.
    freed: u64,
}

impl Program {
    fn new(creator: u64, limit: u64, thread: Thread) -> Self {
        Self {
            creator,
            limit,
            state: State::New,
            thread: Some(thread),
            has_root: true,
            has_endpoint: true,
            has_memory: true,
            names: BTreeMap::new(),
            services: BTreeSet::new(),
            servers: BTreeSet::new(),
            objects: Vec::new(),
            ports: None,
            interrupts: Vec::new(),
            notification: None,
            watched: BTreeSet::new(),
            news: VecDeque::new(),
            waits: None,
            ending: None,
            pages: BTreeMap::new(),
            loans: Vec::new(),
            archive: 0,
            touched: BTreeSet::new(),
            freed: 0,
        }
    }

    fn loan(&self, page: u64) -> Option<&Loan> {
        let mut loans = self.loans.iter();
        loans.find(|loan| (loan.first..loan.first + loan.count).contains(&page))
    }

    /// What it may do with this Page of its own ranges, its stack or the archive.
    fn own_access(&self, page: u64) -> Option<Access> {
        let (stack, archive) = (STACK_START / PAGE_SIZE, ARCHIVE_START / PAGE_SIZE);
        if (stack..stack + 64).contains(&page) {
            Some(Access::ReadWrite)
        } else if (archive..archive + self.archive).contains(&page) {
            Some(Access::Read)
        } else {
            self.pages.get(&page).copied()
        }
    }

    fn is_free(&self, first: u64, count: u64) -> bool {
        let mut pages = first..first + count;
        pages.all(|page| self.own_access(page).is_none() && self.loan(page).is_none())
    }

    /// The lowest address that the server chooses for this many Pages.
    fn choose(&self, count: u64) -> u64 {
        let first = CHOICE_START / PAGE_SIZE;
        (first..).find(|first| self.is_free(*first, count)).unwrap()
    }

    /// How many Pages count, without those that it has given away.
    fn own(&self) -> u64 {
        let loans = self.loans.iter();
        let archive = ARCHIVE_START / PAGE_SIZE;
        let pages = self.pages.keys().copied();
        let pages = pages.chain(archive..archive + self.archive);
        let pages = pages.chain(
            loans
                .clone()
                .flat_map(|loan| loan.first..loan.first + loan.count),
        );
        let tables = pages.flat_map(|page| (1..=3).map(move |level| (level, page >> (9 * level))));
        let tables: BTreeSet<(u32, u64)> = tables.collect();
        let loans = loans.map(|loan| 2 * loan.count.div_ceil(127) + length(loan.replaced.len()));
        let own = length(self.pages.len() + 2 * tables.len());
        80 + self.archive + own + loans.sum::<u64>()
    }
}

/// The tiny root program.
#[derive(Debug)]
pub(super) struct Tiny {
    computer: Computer,
    mistake: Option<Mistake>,
    programs: BTreeMap<u64, Program>,
    next: u64,
    /// The programs that still have to be stopped.
    stopping: VecDeque<u64>,
    /// The programs that still have to be cleaned up.
    cleaning: VecDeque<u64>,
    /// The programs with a result, in the order in which they ended.
    ended: Vec<u64>,
    /// The services for which more programs may wait than there was time to answer.
    late: VecDeque<String>,
    shares: BTreeMap<u64, Share>,
    next_share: u64,
    owners: BTreeMap<u64, u64>,
    revoked: BTreeSet<u64>,
    /// What is at the start of a Page, by owner and number of the Page. All others hold 0.
    values: BTreeMap<(u64, u64), u64>,
    /// How many Pages were lost, by mistake.
    lost: u64,
    events: Vec<Event>,
    init_ending: Option<Ending>,
    /// All programs that were stopped, in this order.
    stopped: Vec<u64>,
}

impl Tiny {
    pub(super) fn start(computer: Computer, mistake: Option<Mistake>) -> Box<dyn Subject> {
        Box::new(Self {
            computer,
            mistake,
            programs: BTreeMap::new(),
            next: 1,
            stopping: VecDeque::new(),
            cleaning: VecDeque::new(),
            ended: Vec::new(),
            late: VecDeque::new(),
            shares: BTreeMap::new(),
            next_share: 1,
            owners: BTreeMap::new(),
            revoked: BTreeSet::new(),
            values: BTreeMap::new(),
            lost: 0,
            events: Vec::new(),
            init_ending: None,
            stopped: Vec::new(),
        })
    }

    fn does(&self, mistake: Mistake) -> bool {
        self.mistake == Some(mistake)
    }

    fn at(&mut self, number: u64) -> &mut Program {
        self.programs.get_mut(&number).unwrap()
    }

    fn free(&self) -> u64 {
        let programs = self.programs.values().filter(|program| program.has_memory);
        let used: u64 = programs.map(|program| program.own() - program.freed).sum();
        self.computer.pages.saturating_sub(used + self.lost)
    }

    fn children(&self, creator: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let children = programs.filter(|(_, program)| program.creator == creator);
        children.map(|(number, _)| *number).collect()
    }

    /// How many Pages count for the programs that `who` has created.
    fn given(&self, who: u64) -> u64 {
        let count = |child: u64| match self.programs[&child].state {
            State::Ended if self.does(Mistake::ResultIsFree) => 0,
            State::Ended if !self.does(Mistake::ResultIsExpensive) => 80,
            State::Ending(_) if self.does(Mistake::LimitComesBackEarly) => 80,
            _ => self.programs[&child].limit,
        };
        self.children(who).into_iter().map(count).sum()
    }

    /// Whether so many more Pages are within the limit of `who`.
    fn may_have(&self, who: u64, more: u64) -> bool {
        let program = &self.programs[&who];
        more.saturating_add(program.own() + self.given(who)) <= program.limit
    }

    fn answer(&mut self, who: u64, reply: Reply) {
        let (message, given) = match reply {
            Ok((words, given)) => (Message::success(words), given),
            Err(error) => (error.encode(), None),
        };
        self.events.push(Event::Answer(who, message, given));
    }

    fn may_connect(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        who == 1 || names.get(name).is_some_and(|name| name.0)
    }

    fn may_offer(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        let is_own = name.starts_with(&(who.to_string() + "/"));
        who == 1 || is_own || names.get(name).is_some_and(|name| name.1)
    }

    fn server(&self, name: &str) -> Option<u64> {
        let mut programs = self.programs.iter();
        let server = programs.find(|(_, program)| program.services.contains(name));
        server.map(|(number, _)| *number)
    }

    /// Whether `who` may watch `other` and share memory with it.
    fn knows(&self, who: u64, other: u64) -> bool {
        let is_hidden = self.does(Mistake::EndingIsSeen) && self.has_ended_above(other);
        self.programs.get(&other).is_some_and(|program| {
            program.state == State::Running
                && !is_hidden
                && (program.creator == who
                    || program.servers.contains(&who)
                    || self.programs[&who].servers.contains(&other))
        })
    }

    /// Whether a program above this one has ended.
    fn has_ended_above(&self, number: u64) -> bool {
        let mut next = self.programs.get(&number);
        while let Some(program) = next {
            if program.thread.is_none() {
                return true;
            }
            next = self.programs.get(&program.creator);
        }
        false
    }

    fn new_child(&self, who: u64, number: u64) -> Result<(), Error> {
        match self.programs.get(&number) {
            Some(child) if child.creator != who => Err(Error::NotFound),
            Some(child) if child.state == State::New => Ok(()),
            Some(_) => Err(Error::NotAllowed),
            None => Err(Error::NotFound),
        }
    }

    fn connect(&mut self, who: u64, name: &str) -> Reply {
        if !self.may_connect(who, name) || self.programs[&who].services.contains(name) {
            return Err(Error::NotAllowed);
        }
        let server = self.server(name).ok_or(Error::NotFound)?;
        let servers = &self.programs[&who].servers;
        if servers.len() == 32 && !servers.contains(&server) {
            return Err(Error::LimitReached);
        }
        if !self.at(who).servers.insert(server) {
            self.events.push(Event::Disconnect(who));
        }
        let badge = who;
        Ok(([server, 0, 0, 0], Some(Given::Connection { server, badge })))
    }

    fn signal(&mut self, program: u64) {
        let Some(notification) = self.programs[&program].notification else {
            return;
        };
        if self.revoked.contains(&notification) {
            self.at(program).notification = None;
        } else {
            let event = Event::Signal {
                program,
                notification,
            };
            self.events.push(event);
        }
    }

    /// Lets a program end that has done or got something.
    fn end(&mut self, number: u64, ending: Ending) {
        let is_late = self.does(Mistake::LastEndingCounts);
        let program = self.at(number);
        if matches!(program.state, State::Ending(_) | State::Ended) {
            if is_late && program.ending.is_some() {
                program.ending = Some(ending);
            }
            return;
        }
        program.ending = Some(ending);
        if number == 1 {
            self.init_ending = Some(ending);
        }
        if self.does(Mistake::FirstStopsLate) {
            self.stopping.push_front(number);
        } else {
            self.stop(number);
        }
        // Everybody further down.
        let mut family = self.children(number);
        let mut index = 0;
        while let Some(member) = family.get(index) {
            family.extend(self.children(*member));
            index += 1;
        }
        if self.does(Mistake::StopsFromBelow) {
            family.reverse();
            self.stopping.extend(family);
        } else if self.does(Mistake::MissesNewPrograms) {
            self.stopping.extend(family);
        }
    }

    /// Stops the next program.
    fn stop_one(&mut self) {
        let number = self.stopping.pop_front().unwrap();
        // It is in the list twice if it has ended by itself after somebody above it.
        let has_thread = |program: &Program| program.thread.is_some();
        if self.programs.get(&number).is_some_and(has_thread) {
            self.stop(number);
        }
    }

    /// Destroys the Thread of a program. Those that it has created come next.
    fn stop(&mut self, number: u64) {
        self.events.push(Event::StopThread(number));
        let children = self.children(number);
        self.stopped.push(number);
        let program = self.at(number);
        program.thread = None;
        program.state = State::Ending(0);
        if self.does(Mistake::ServicesEndEarly) {
            self.at(number).services.clear();
        }
        // The page leaves the order open. Here, whoever was stopped last comes first, unless
        // another one is being cleaned up already.
        let is_busy = |last: &u64| self.programs[last].state != State::Ending(0);
        let place = self.cleaning.len() - usize::from(self.cleaning.back().is_some_and(is_busy));
        self.cleaning.insert(place, number);
        if !self.does(Mistake::GoneComesLate) {
            self.refuse_kept(number);
        }
        if self.does(Mistake::MissesNewPrograms) || self.does(Mistake::StopsFromBelow) {
            return;
        }
        for child in children {
            if self.does(Mistake::HandsOver) {
                self.at(child).creator = 1;
            } else if matches!(self.programs[&child].state, State::New | State::Running) {
                self.stopping.push_back(child);
            }
        }
    }

    /// Answers the kept request of a program that has ended.
    fn refuse_kept(&mut self, number: u64) {
        let forgets = self.does(Mistake::LeavesSomebodyWaiting)
            || (self.does(Mistake::InitLeavesOthers) && self.init_ending.is_some());
        if self.at(number).waits.take().is_some() && !forgets {
            self.answer(number, Err(Error::Gone));
        }
    }

    /// Takes back the next part of what a program has. Returns whether it has more.
    fn clean(&mut self, number: u64) -> bool {
        let State::Ending(stage) = self.programs[&number].state else {
            self.at(number).state = State::Ending(0);
            return true;
        };
        let swap = self.does(Mistake::WrongOrder);
        match stage {
            0 => self.take_capabilities(number),
            1 if !swap => self.take_endpoint(number),
            2 if swap => self.take_endpoint(number),
            1 | 2 => {
                if self.does(Mistake::TellsEarly) {
                    self.tell(number);
                }
                if !self.free_some(number) {
                    return true;
                }
            }
            _ => return self.tell(number),
        }
        self.at(number).state = State::Ending(stage + 1);
        true
    }

    fn take_capabilities(&mut self, number: u64) {
        let keeps_ports = self.does(Mistake::KeepsPorts);
        let keeps_interrupts = self.does(Mistake::KeepsInterrupts);
        let keeps_connections = self.does(Mistake::KeepsConnections);
        let program = self.at(number);
        program.has_root = false;
        let mut events = Vec::from([Event::TakeRoot(number)]);
        if !keeps_ports && program.ports.take().is_some() {
            events.push(Event::TakePorts(number));
        }
        if !keeps_interrupts {
            let interrupts = core::mem::take(&mut program.interrupts);
            events.extend(interrupts.iter().map(|_| Event::TakeInterrupt(number)));
        }
        if !keeps_connections {
            let servers = core::mem::take(&mut program.servers);
            events.extend(servers.iter().map(|_| Event::Disconnect(number)));
        }
        if program.notification.take().is_some() {
            events.push(Event::DropNotification(number));
        }
        self.events.extend(events);
    }

    fn take_endpoint(&mut self, number: u64) {
        let keeps_service = self.does(Mistake::KeepsService);
        let program = self.at(number);
        program.has_endpoint = false;
        program.objects.clear();
        if !keeps_service {
            program.services.clear();
        }
        for other in self.programs.values_mut() {
            other.servers.remove(&number);
        }
        let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
        self.revoked.extend(owned.map(|(number, _)| *number));
        self.events.push(Event::DestroyObjects(number));
        self.refuse_kept(number);
    }

    /// Ends the shares of a program, and frees some of its memory. Returns whether that was
    /// the last part.
    fn free_some(&mut self, number: u64) -> bool {
        self.end_shares(|share| share.owner == number || share.borrower == number);
        let part = if self.does(Mistake::StepIsLarge) {
            u64::MAX
        } else {
            256
        };
        let program = self.at(number);
        let rest = program.own() - program.freed;
        program.freed += rest.min(part);
        if rest > part {
            return false;
        }
        program.has_memory = false;
        if self.does(Mistake::LosesRam) {
            self.lost += 1;
        }
        if self.does(Mistake::FreesTwice) {
            self.computer.pages += 1;
        }
        self.events.push(Event::FreeMemory(number));
        true
    }

    /// Tells up to 64 programs of an end. Returns whether there are more.
    fn tell(&mut self, number: u64) -> bool {
        let watchers = self.programs.iter();
        let watchers = watchers.filter(|(_, program)| program.watched.contains(&number));
        let watchers: Vec<u64> = watchers.map(|(number, _)| *number).collect();
        for watcher in watchers.iter().take(64) {
            self.at(*watcher).watched.remove(&number);
            let is_first = self.programs[&number].ending.is_some();
            if is_first || !self.does(Mistake::TellsOnlyOfTheFirst) {
                self.at(*watcher).news.push_back(number);
                if self.does(Mistake::NewsByTheStop) {
                    let order = |gone: &u64| self.stopped.iter().position(|other| other == gone);
                    let mut news = self.programs[watcher].news.clone();
                    news.make_contiguous().sort_by_key(order);
                    self.at(*watcher).news = news;
                }
                if !self.does(Mistake::DoesNotSignal) {
                    self.signal(*watcher);
                }
            }
        }
        watchers.len() > 64
    }

    /// Notes that everything of a program is gone, and what follows for those above it.
    fn finish(&mut self, mut number: u64) {
        loop {
            let program = &self.programs[&number];
            let creator = program.creator;
            let is_clean = matches!(program.state, State::Ending(3)) && !program.has_memory;
            let is_clean = is_clean && !self.cleaning.contains(&number);
            let children = self.children(number);
            let is_empty = |child: &u64| self.programs[child].state == State::Ended;
            if !is_clean {
                return;
            }
            let is_first = program.ending.is_some();
            let is_early = self.does(Mistake::WaitIsEarly) && is_first;
            if !children.iter().all(is_empty) && !is_early {
                return;
            }
            // Nobody can ask for these results any more.
            if !is_early {
                for child in children {
                    self.programs.remove(&child);
                    self.ended.retain(|ended| *ended != child);
                }
            }
            let above = self.programs.get(&creator);
            if above.is_some_and(|above| above.thread.is_some()) && is_first {
                self.at(number).state = State::Ended;
                self.ended.push(number);
                if self.does(Mistake::WaitByTheStop) {
                    let order = |ended: &u64| self.stopped.iter().position(|other| other == ended);
                    let mut ended = self.ended.clone();
                    ended.sort_by_key(order);
                    self.ended = ended;
                }
                self.answer_wait(creator);
                return;
            }
            self.programs.remove(&number);
            if !self.programs.contains_key(&creator) {
                return;
            }
            number = creator;
        }
    }

    fn answer_wait(&mut self, creator: u64) {
        if self.does(Mistake::WaitForgets) {
            return;
        }
        if let Some(Waits::End(wanted)) = self.programs[&creator].waits
            && let Some(reply) = self.result(creator, wanted)
        {
            self.at(creator).waits = None;
            self.answer(creator, reply);
        }
    }

    /// Takes out the first result for `creator`, of this program or for 0 of any.
    fn result(&mut self, creator: u64, wanted: u64) -> Option<Reply> {
        let is_right = |number: &u64| {
            self.programs[number].creator == creator && (wanted == 0 || wanted == *number)
        };
        let index = if self.does(Mistake::WaitIsBackwards) {
            self.ended.iter().rposition(is_right)
        } else {
            self.ended.iter().position(is_right)
        };
        let number = self.ended.remove(index?);
        let ending = self.programs.remove(&number).unwrap().ending.unwrap();
        let [how, third, fourth] = ending.words();
        Some(Ok(([number, how, third, fourth], None)))
    }

    fn request(&mut self, who: u64, message: &Message, arrived: Option<Arrived>) -> Option<Reply> {
        // Nobody waits for the older request any more.
        if let Some(program) = self.programs.get_mut(&who) {
            program.waits = None;
        }
        let may_ask = match self.programs.get(&who).map(|program| program.state) {
            Some(State::Running) => true,
            Some(State::Ending(_)) => self.does(Mistake::AnswersTheDead),
            _ => false,
        };
        if !may_ask {
            return Some(Err(Error::Gone));
        }
        if message.label >> 16 == 1 {
            return Some(self.memory(who, message));
        }
        let request = match Request::decode(message) {
            Ok(request) => request,
            Err(error) => return Some(Err(error)),
        };
        self.carry_out(who, request, arrived).transpose()
    }

    /// Returns `None` if the answer comes later.
    fn carry_out(
        &mut self,
        who: u64,
        request: Request,
        arrived: Option<Arrived>,
    ) -> Result<Option<Words>, Error> {
        let nothing = Ok(Some(([0; 4], None)));
        match request {
            Request::Describe => Ok(Some(([2, 1, 0, 0], None))),
            Request::Create {
                limit,
                priority,
                avx512,
            } => {
                let own = self.programs[&who].thread.map_or(0, |own| own.priority);
                if priority.get() > own {
                    return Err(Error::NotAllowed);
                }
                if avx512 && !self.computer.avx512 {
                    return Err(Error::NotFound);
                }
                let mut places = self.computer.places;
                let mut used = length(self.programs.len());
                if self.does(Mistake::OnePlaceTooMany) {
                    places += 1;
                }
                if self.does(Mistake::ResultsTakeNoPlace) {
                    used -= length(self.ended.len());
                }
                if self.does(Mistake::PlaceIsFreeEarly) {
                    let programs = self.programs.values();
                    let ending = programs.filter(|own| matches!(own.state, State::Ending(_)));
                    used -= length(ending.count());
                }
                if used >= places {
                    return Err(Error::LimitReached);
                }
                let limit = limit.get();
                let more = limit + u64::from(self.does(Mistake::GivesTooLittle));
                if !self.may_have(who, more) && !self.does(Mistake::GivesTooMuch) {
                    return Err(Error::LimitReached);
                }
                if self.free() < 80 {
                    return Err(Error::OutOfMemory);
                }
                let thread = Thread {
                    priority: priority.get(),
                    avx512,
                    started: None,
                };
                Ok(Some(([self.add(who, limit, thread)?, 0, 0, 0], None)))
            }
            Request::Fill {
                program,
                target,
                source,
                access,
            } => {
                self.new_child(who, program)?;
                let range = target.get();
                let (first, count) = (range.address().get() / PAGE_SIZE, range.pages().get());
                let source = source.get() / PAGE_SIZE;
                let own = &self.programs[&who];
                if (source..source + count).any(|page| own.own_access(page).is_none()) {
                    return Err(Error::NotFound);
                }
                self.map(program, first, count, access)?;
                for page in 0..count {
                    let value = self.values.get(&(who, source + page)).copied();
                    let target = (program, first + page);
                    self.values.extend(value.map(|value| (target, value)));
                    self.at(program).touched.insert(first + page);
                }
                nothing
            }
            Request::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.map_or(0, |program| program.get());
                self.new_child(who, program)?;
                let connect = permission != Permission::Offer;
                let offer = permission != Permission::Connect;
                let name = name.as_str();
                let may_offer = self.may_offer(who, name);
                let may_connect = may_offer || self.may_connect(who, name);
                if (offer && !may_offer) || (connect && !may_connect) {
                    return Err(Error::NotAllowed);
                }
                let names = &mut self.at(program).names;
                if names.len() == 16 && !names.contains_key(name) {
                    return Err(Error::LimitReached);
                }
                let entry = names.entry(name.to_string()).or_default();
                *entry = (entry.0 || connect, entry.1 || offer);
                nothing
            }
            Request::GivePorts { program, ports } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesPorts) {
                    return Err(Error::NotAllowed);
                }
                let is_replaced = self.does(Mistake::PortsTwice);
                let entry = &mut self.at(program).ports;
                if entry.is_some() && !is_replaced {
                    return Err(Error::AlreadyExists);
                }
                *entry = Some((ports.first(), ports.count()));
                nothing
            }
            Request::GiveInterrupt { program, interrupt } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesInterrupts) {
                    return Err(Error::NotAllowed);
                }
                let is_twice = self.does(Mistake::InterruptTwice);
                let is_too_many = self.does(Mistake::FifthInterrupt);
                let is_backwards = self.does(Mistake::InterruptsAreBackwards);
                let interrupts = &mut self.at(program).interrupts;
                if interrupts.contains(&interrupt.get()) && !is_twice {
                    return Err(Error::AlreadyExists);
                }
                if interrupts.len() == 4 && !is_too_many {
                    return Err(Error::LimitReached);
                }
                let index = if is_backwards { 0 } else { interrupts.len() };
                interrupts.insert(index, interrupt.get());
                nothing
            }
            Request::Begin {
                program,
                start,
                argument,
            } => {
                self.new_child(who, program)?;
                let program = self.at(program);
                program.state = State::Running;
                let started = (start.get(), protocol::memory::STACK_END, argument);
                program.thread.as_mut().unwrap().started = Some(started);
                nothing
            }
            Request::Exit { code } => {
                self.end(who, Ending::Exited { code });
                Err(Error::Gone)
            }
            Request::Stop { program } => match self.new_child(who, program) {
                Err(Error::NotFound) => Err(Error::NotFound),
                _ => {
                    self.end(program, Ending::Stopped);
                    nothing
                }
            },
            Request::Wait { program } => {
                let wanted = program.map_or(0, core::num::NonZero::get);
                if wanted == 0 {
                    let children = self.children(who);
                    let is_new = |child: &u64| self.programs[child].state == State::New;
                    if children.iter().all(is_new) {
                        return Err(Error::NotFound);
                    }
                } else if self.new_child(who, wanted) != Err(Error::NotAllowed) {
                    self.new_child(who, wanted)?;
                    return Err(Error::NotAllowed);
                }
                let result = self.result(who, wanted);
                if result.is_none() {
                    self.at(who).waits = Some(Waits::End(wanted));
                }
                result.transpose()
            }
            Request::Make { kind } => {
                let objects = &mut self.at(who).objects;
                let (of, index) = (who, objects.len());
                if index == 32 {
                    return Err(Error::LimitReached);
                }
                objects.push(kind);
                let kind = kind.number();
                Ok(Some(([0; 4], Some(Given::Object { of, index, kind }))))
            }
            Request::Offer { name } => {
                let name = name.as_str();
                if !self.may_offer(who, name) {
                    return Err(Error::NotAllowed);
                }
                if self.server(name).is_some() {
                    return Err(Error::AlreadyExists);
                }
                if self.programs[&who].services.len() == 4 {
                    return Err(Error::LimitReached);
                }
                self.at(who).services.insert(name.to_string());
                self.answer_clients(name);
                Ok(Some(([0; 4], Some(Given::Endpoint { of: who }))))
            }
            Request::Connect { name } => self.connect(who, name.as_str()).map(Some),
            Request::ConnectLater { name } => match self.connect(who, name.as_str()) {
                Err(Error::NotFound) => {
                    let service = name.as_str().to_string();
                    self.at(who).waits = Some(Waits::Service(service));
                    Ok(None)
                }
                answer => answer.map(Some),
            },
            Request::Listen { .. } => match arrived {
                Some(Arrived::Notification(number)) if !self.revoked.contains(&number) => {
                    self.at(who).notification = Some(number);
                    self.signal(who);
                    nothing
                }
                _ => Err(Error::InvalidArgument(Argument::Capability)),
            },
            Request::Watch { program } => {
                if !self.knows(who, program) {
                    return Err(Error::NotFound);
                }
                let own = self.at(who);
                if !own.watched.contains(&program) && own.watched.len() + own.news.len() == 128 {
                    return Err(Error::LimitReached);
                }
                own.watched.insert(program);
                nothing
            }
            Request::Unwatch { program } => {
                let leaves_news = self.does(Mistake::UnwatchLeavesNews);
                let leaves_watch = self.does(Mistake::UnwatchLeavesWatch);
                let own = self.at(who);
                if !leaves_watch {
                    own.watched.remove(&program);
                }
                if !leaves_news {
                    own.news.retain(|news| *news != program);
                }
                nothing
            }
            Request::NextGone => {
                let is_backwards = self.does(Mistake::NewsAreBackwards);
                let news = &mut self.at(who).news;
                let next = if is_backwards {
                    news.pop_back()
                } else {
                    news.pop_front()
                };
                Ok(Some(([next.unwrap_or(0), 0, 0, 0], None)))
            }
        }
    }

    /// Answers those that wait for a service.
    ///
    /// These are 64 at a time. The others get their answers one step later, if the service is
    /// still there.
    fn answer_clients(&mut self, name: &str) {
        let clients: Vec<u64> = self.programs.keys().copied().collect();
        let mut count = 0;
        for client in clients {
            if count == 64 {
                self.late.push_back(name.to_string());
                return;
            }
            let waits = Some(Waits::Service(name.to_string()));
            if self.programs[&client].waits == waits {
                count += 1;
                self.at(client).waits = None;
                let reply = self.connect(client, name);
                self.answer(client, reply);
            }
        }
    }

    fn add(&mut self, creator: u64, limit: u64, thread: Thread) -> Result<u64, Error> {
        let number = protocol::ProgramNumber::new(self.next).ok_or(Error::LimitReached)?;
        // That one belongs to the root program.
        if number.get() == protocol::ProgramNumber::MAX {
            return Err(Error::LimitReached);
        }
        self.next += 1;
        let program = Program::new(creator, limit, thread);
        self.programs.insert(number.get(), program);
        Ok(number.get())
    }

    /// Ends some shares. Their ranges stay, without Pages.
    fn end_shares(&mut self, ends: impl Fn(&Share) -> bool) {
        let ended: BTreeSet<u64> = self
            .shares
            .iter()
            .filter(|(_, share)| ends(share))
            .map(|(number, _)| *number)
            .collect();
        self.shares.retain(|number, _| !ended.contains(number));
        for program in self.programs.values_mut() {
            for loan in &mut program.loans {
                if loan.share.is_some_and(|number| ended.contains(&number)) {
                    loan.share = None;
                    let pages = loan.first..loan.first + loan.count;
                    program.touched.retain(|page| !pages.contains(page));
                }
            }
        }
    }

    /// Makes a range of a program's own.
    fn map(&mut self, who: u64, first: u64, count: u64, access: Access) -> Result<(), Error> {
        if !self.programs[&who].is_free(first, count) {
            return Err(Error::AlreadyExists);
        }
        let pages = (first..first + count).map(|page| (page, access));
        self.change(who, |program| program.pages.extend(pages))
    }

    /// Changes the memory of a program, if its limit and the RAM allow that.
    fn change(&mut self, who: u64, change: impl FnOnce(&mut Program)) -> Result<(), Error> {
        let before = self.programs[&who].clone();
        let (own, free) = (before.own(), self.free());
        change(self.at(who));
        let more = self.programs[&who].own() - own;
        let result = if !self.may_have(who, 0) {
            Err(Error::LimitReached)
        } else if more > free {
            Err(Error::OutOfMemory)
        } else {
            Ok(())
        };
        if result.is_err() {
            self.programs.insert(who, before);
        }
        result
    }

    fn memory(&mut self, who: u64, message: &Message) -> Reply {
        match MemoryRequest::decode(message)? {
            MemoryRequest::Describe => Ok(([1, 1, 0, 0], None)),
            MemoryRequest::Usage => {
                let given = self.given(who);
                let used = self.programs[&who].own() + given;
                let mut third = given;
                if self.does(Mistake::UsageForgetsResults) {
                    let ended = self.ended.iter();
                    let own = ended.filter(|number| self.programs[number].creator == who);
                    third -= 80 * length(own.count());
                }
                Ok(([used, self.programs[&who].limit, third, 0], None))
            }
            MemoryRequest::Map { place, access } => {
                let (first, count) = match place {
                    Place::Any(pages) => (self.programs[&who].choose(pages.get()), pages.get()),
                    Place::At(range) => (range.address().get() / PAGE_SIZE, range.pages().get()),
                };
                self.map(who, first, count, access)?;
                Ok(([first * PAGE_SIZE, 0, 0, 0], None))
            }
            MemoryRequest::Unmap { range } => {
                let first = range.address().get() / PAGE_SIZE;
                let end = first + range.pages().get();
                self.end_shares(|share| {
                    share.owner == who && share.first < end && first < share.first + share.count
                });
                let program = self.at(who);
                program.pages.retain(|page, _| !(first..end).contains(page));
                program
                    .loans
                    .retain(|loan| loan.first >= end || loan.first + loan.count <= first);
                let is_gone = |home: &(u64, u64)| home.0 == who && (first..end).contains(&home.1);
                self.values.retain(|home, _| !is_gone(home));
                let program = self.at(who);
                let mut touched = core::mem::take(&mut program.touched);
                touched.retain(|page| !program.is_free(*page, 1));
                program.touched = touched;
                NOTHING
            }
            MemoryRequest::Share {
                range,
                access,
                program: borrower,
            } => {
                let (first, count) = (range.address().get() / PAGE_SIZE, range.pages().get());
                let own = &self.programs[&who];
                let access = Access::from(access);
                let pages = (first..first + count).map(|page| own.pages.get(&page));
                let pages: Option<Vec<&Access>> = pages.collect();
                let mut pages = pages.ok_or(Error::NotFound)?.into_iter();
                if access == Access::ReadWrite && !pages.all(|page| *page == access) {
                    return Err(Error::NotAllowed);
                }
                if !self.knows(who, borrower) {
                    return Err(Error::NotFound);
                }
                if self.shares.values().filter(|s| s.owner == who).count() == 128 {
                    return Err(Error::LimitReached);
                }
                let number = self.next_share;
                self.next_share += 1;
                let share = Share {
                    owner: who,
                    borrower,
                    first,
                    count,
                    access,
                };
                self.shares.insert(number, share);
                Ok(([number, 0, 0, 0], None))
            }
            MemoryRequest::MapShared { share, address } => self.map_shared(who, share, address),
        }
    }

    fn map_shared(
        &mut self,
        who: u64,
        number: u64,
        address: Option<protocol::memory::Address>,
    ) -> Reply {
        let share = self.shares.get(&number);
        let share = share.filter(|share| share.borrower == who).cloned();
        let share = share.ok_or(Error::NotFound)?;
        let program = &self.programs[&who];
        let first = match address {
            Some(address) => address.get() / PAGE_SIZE,
            None => program.choose(share.count),
        };
        if first + share.count > MAP_END / PAGE_SIZE {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let mut loans = program.loans.iter();
        if loans.any(|loan| loan.share == Some(number)) || !program.is_free(first, share.count) {
            return Err(Error::AlreadyExists);
        }
        if program.loans.len() == 32 {
            return Err(Error::LimitReached);
        }
        let loan = Loan {
            first,
            count: share.count,
            access: share.access,
            share: Some(number),
            replaced: BTreeSet::new(),
        };
        self.change(who, |program| program.loans.push(loan))?;
        let words = [first * PAGE_SIZE, share.count, share.access.bits(), 0];
        Ok((words, None))
    }

    /// Whose Page a program finds at a number, and the number there.
    fn home(&self, who: u64, page: u64) -> (u64, u64) {
        let loan = self.programs.get(&who).and_then(|own| own.loan(page));
        match loan {
            Some(loan) if !loan.replaced.contains(&page) => {
                let share = loan.share.and_then(|share| self.shares.get(&share));
                share.map_or((who, page), |share| {
                    (share.owner, share.first + page - loan.first)
                })
            }
            _ => (who, page),
        }
    }

    /// Whether a program goes on after it has tried to use an address.
    fn supply(&mut self, who: u64, page: u64, wanted: Access) -> bool {
        let program = &self.programs[&who];
        let allows = |access: Access| wanted.bits() & !access.bits() == 0;
        let is_allowed = if let Some(access) = program.own_access(page) {
            allows(access)
        } else if let Some(loan) = program.loan(page) {
            let first = loan.first;
            let is_there = loan.share.is_some() || loan.replaced.contains(&page);
            if !allows(loan.access) {
                false
            } else if is_there {
                true
            } else {
                let replace = |program: &mut Program| {
                    let mut loans = program.loans.iter_mut();
                    let loan = loans.find(|loan| loan.first == first).unwrap();
                    loan.replaced.insert(page);
                };
                wanted == Access::ReadWrite && self.change(who, replace).is_ok()
            }
        } else {
            false
        };
        if is_allowed {
            self.at(who).touched.insert(page);
        }
        is_allowed
    }
}

impl Subject for Tiny {
    fn create_init(&mut self, limit: u64, archive: u64) -> Result<(), Error> {
        if self.next != 1 {
            return Err(Error::AlreadyExists);
        }
        if self.free() < 80 {
            return Err(Error::OutOfMemory);
        }
        let pages = archive.div_ceil(PAGE_SIZE);
        if pages > limit {
            return Err(Error::LimitReached);
        }
        let thread = Thread {
            priority: 62,
            avx512: false,
            started: None,
        };
        self.add(0, limit, thread)?;
        self.change(1, |init| init.archive = pages)
    }

    fn begin_init(&mut self, start: u64, archive: u64) -> Result<(), Error> {
        let started = (start, protocol::memory::STACK_END, archive);
        match self.programs.get_mut(&1) {
            Some(init) if init.state == State::New => {
                init.state = State::Running;
                init.thread.as_mut().unwrap().started = Some(started);
                Ok(())
            }
            _ => Err(Error::NotAllowed),
        }
    }

    fn handle(&mut self, badge: Badge, message: &Message, arrived: Option<Arrived>) {
        match badge {
            Badge::Request(who) => {
                let reply = self.request(who.get(), message, arrived);
                if let Some(reply) = reply {
                    self.answer(who.get(), reply);
                }
            }
            Badge::Fault { program, .. } => {
                let who = program.get();
                let has_run =
                    |program: &Program| program.thread.is_some_and(|own| own.started.is_some());
                if !self.programs.get(&who).is_some_and(has_run) {
                    return;
                }
                let [fault, address, code, instruction] = message.words;
                let wanted = match code & 0b1_0010 {
                    0 => Access::Read,
                    0b10 => Access::ReadWrite,
                    _ => Access::ReadExecute,
                };
                if fault == 14 && self.supply(who, address / PAGE_SIZE, wanted) {
                    self.events.push(Event::Resume(who));
                    return;
                }
                let address = if fault == 14 { address } else { 0 };
                let fault = u8::try_from(fault).unwrap();
                let crash = Crash::new(fault, address, instruction).unwrap();
                self.end(who, Ending::Crashed(crash));
            }
        }
    }

    fn step(&mut self) -> bool {
        if self.does(Mistake::StepGivesUp) && self.stopping.is_empty() && !self.cleaning.is_empty()
        {
            // It has done nothing, and says that it is done.
            return false;
        }
        let is_early = self.does(Mistake::CleansBeforeAllAreStopped);
        if let Some(name) = self.late.pop_front() {
            if self
                .programs
                .values()
                .any(|own| own.services.contains(&name))
            {
                self.answer_clients(&name);
            }
        } else if !self.stopping.is_empty() && (!is_early || self.cleaning.is_empty()) {
            self.stop_one();
            if self.does(Mistake::StepStopsTwo) && !self.stopping.is_empty() {
                self.stop_one();
            }
        } else if let Some(number) = self.cleaning.back().copied()
            && !self.clean(number)
        {
            self.cleaning.pop_back();
            self.finish(number);
        }
        !self.stopping.is_empty() || !self.cleaning.is_empty() || !self.late.is_empty()
    }

    fn end_all(&mut self) -> Option<Ending> {
        while self.init_ending.is_some() && self.step() {}
        self.init_ending
    }

    fn work_priority(&self) -> Option<u64> {
        None
    }

    fn init_ending(&self) -> Option<Ending> {
        self.init_ending
    }

    fn events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    fn seen(&self) -> Seen {
        let mut seen = Seen {
            free: self.free(),
            // It hands out no pieces, so its Pages are never scattered.
            free_pieces: self.free() / 4,
            ..Seen::default()
        };
        for (number, program) in &self.programs {
            let number = *number;
            seen.threads
                .extend(program.thread.map(|thread| (number, thread)));
            seen.roots.extend(program.has_root.then_some(number));
            seen.endpoints
                .extend(program.has_endpoint.then_some(number));
            seen.memory.extend(program.has_memory.then_some(number));
            if !program.objects.is_empty() {
                seen.objects.insert(number, program.objects.clone());
            }
            let servers = program.servers.iter();
            seen.connections
                .extend(servers.map(|server| (number, *server)));
            seen.kept
                .extend(program.notification.map(|kept| (number, kept)));
            seen.ports
                .extend(program.ports.map(|ports| (number, ports)));
            if !program.interrupts.is_empty() {
                seen.interrupts.insert(number, program.interrupts.clone());
            }
        }
        seen
    }

    fn notes(&self) -> String {
        std::format!("{:?} {:?}", self.programs, self.shares)
    }

    fn check(&self, _: bool) {}

    fn own(&mut self, notification: u64, owner: u64) {
        self.owners.insert(notification, owner);
    }

    fn take_back(&mut self, notification: u64) {
        self.revoked.insert(notification);
    }

    fn can_reach(&self, program: u64, address: u64, access: Access) -> bool {
        let page = address / PAGE_SIZE;
        let Some(program) = self.programs.get(&program) else {
            return false;
        };
        let allowed = program.own_access(page);
        let allowed = allowed.or_else(|| program.loan(page).map(|loan| loan.access));
        let allows = |allowed: Access| access.bits() & !allowed.bits() == 0;
        program.touched.contains(&page) && allowed.is_some_and(allows)
    }

    fn write(&mut self, program: u64, address: u64, value: u64) -> bool {
        let can_write = self.can_reach(program, address, Access::ReadWrite);
        if can_write {
            let home = self.home(program, address / PAGE_SIZE);
            self.values.insert(home, value);
        }
        can_write
    }

    fn read(&self, program: u64, address: u64) -> Option<u64> {
        let home = self.home(program, address / PAGE_SIZE);
        let can_read = self.can_reach(program, address, Access::Read);
        can_read.then(|| self.values.get(&home).copied().unwrap_or(0))
    }

    fn set_next_number(&mut self, number: u64) {
        self.next = number;
    }
}
