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
//! | The answer to `device_is_off` | Only if the memory of all of the family is free | The Pages |
//! | Its device memory | Its own. As soon as its Pages are taken back, `init` may give it to others | Free |
//! | `next_program` | Ending, or Ended as soon as the memory of all of the family is free | Ended |

use std::collections::{BTreeMap, BTreeSet};
use std::string::{String, ToString};
use std::vec::Vec;

use protocol::memory::{ARCHIVE_START, DeviceAccess, MAP_END, PAGE_SIZE, PIECE_PAGES, Place};
use protocol::memory::{DEVICE_END, MAX_DEVICE_PAGES, MAX_DEVICE_PAGES_RANGES, MAX_DEVICE_RANGES};
use protocol::memory::{MAX_PIECES, MAX_RANGES, Request as MemoryRequest};
use protocol::programs::{
    DEVICE_COST, Ending, MAX_DEVICE_PROGRAMS, ObjectKind, Permission, Request,
};
use protocol::{Argument, Error, Message, Name, TypedRequest};

use super::subject::{Arrived, Computer, Event, Given, RamUse, Seen, Subject, message_for};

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

/// How many free pieces of 4 Pages are always enough for `device_pages`: one for the Pages, and
/// two for three PageTables.
const ENOUGH_TO_LEND: u64 = 3;

/// The same for `give_device`, if it takes RAM: one for the table with the slots, and two for the
/// DeviceSpace with three PageTables.
const ENOUGH_TO_LIMIT: u64 = 3;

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
    /// Whether it is Ended, or is about to be, so that its creator gets a signal.
    has_told: bool,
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
    more_ports: Vec<(u64, u64)>,
    /// In the order in which `init` has given them.
    pub(super) interrupts: Vec<u64>,
    notification: Option<u64>,
    /// The programs that it watches, and those that have ended and that it has not asked
    /// for yet.
    pub(super) watched: BTreeSet<u64>,
    /// How many signals still have to come, and how many more may.
    signals: (u64, u64),
    waits: Option<Waits>,
    /// Its name from `set_name`, as the words of an answer.
    name: [u64; 3],
    inspects: bool,
    is_untrusted: bool,
    /// Its own share of the processor's time: the amount, and how long it was used.
    time: Option<(u64, u64)>,
    /// Its ranges of device memory.
    devices: Vec<Device>,
    /// How many ranges it can have at most, of all kinds. Neighbours can be one.
    ranges: u64,
}

impl Program {
    /// Whether it runs, for itself and for all others. That is so until its Thread is
    /// destroyed.
    fn is_running(&self) -> bool {
        self.has_begun && self.rest == Rest::All
    }
}

/// A range of device memory in a program.
#[derive(Clone, Copy, Debug)]
struct Device {
    address: u64,
    pages: u64,
    physical: u64,
    kind: DeviceAccess,
}

impl Device {
    fn overlaps(&self, address: u64, pages: u64) -> bool {
        overlap((self.address, self.pages), (address, pages))
    }

    /// The numbers of the pieces in which its Pages lie.
    fn pieces(&self) -> impl Iterator<Item = u64> + use<> {
        let first = self.physical / PAGE_SIZE;
        first / PIECE_PAGES..=(first + self.pages - 1) / PIECE_PAGES
    }
}

/// Whether two ranges have a Page in common. Each is an address and a number of Pages.
fn overlap((a, a_pages): (u64, u64), (b, b_pages): (u64, u64)) -> bool {
    a < b + b_pages * PAGE_SIZE && b < a + a_pages * PAGE_SIZE
}

/// Permission to use device memory. It can be there a little longer than the program.
#[derive(Clone, Copy, Debug)]
struct Grant {
    program: u64,
    address: u64,
    pages: u64,
}

/// A range of RAM that a device can use.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lent {
    pub(super) address: u64,
    pub(super) pages: u64,
    /// Where the device finds it. If that is not limited, this is the physical address.
    device: u64,
    /// The physical address. The page promises that the Pages are neighbours only for the device,
    /// and the root program takes neighbours here too.
    physical: u64,
    /// Whether its program can still use it. It is not free in either case.
    pub(super) is_mapped: bool,
}

impl Lent {
    fn overlaps(&self, address: u64, pages: u64) -> bool {
        self.is_mapped && overlap((self.address, self.pages), (address, pages))
    }
}

/// A program with a device, until somebody has said that it is off.
#[derive(Clone, Debug)]
pub(super) struct Driver {
    /// Where its device is.
    pub(super) device: u16,
    /// All ranges of RAM that the device can still use. If it is not limited, these are all that
    /// there have been.
    pub(super) ranges: Vec<Lent>,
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
    grants: Vec<Grant>,
    /// The programs with a device.
    pub(super) drivers: BTreeMap<u64, Driver>,
    /// How many Pages of devices were mapped at the end of the last message or step, for each
    /// program that had any.
    device_pages: BTreeMap<u64, u64>,
    /// In which pieces of 1 MiB they lay.
    device_pieces: BTreeSet<u64>,
    /// What each limited device reaches now, by its PCI place.
    reached: BTreeMap<u16, BTreeMap<u64, u64>>,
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
            grants: Vec::new(),
            drivers: BTreeMap::new(),
            device_pages: BTreeMap::new(),
            device_pieces: BTreeSet::new(),
            reached: BTreeMap::new(),
        };
        model.add(0, computer.given, 62);
        let init = model.program(1);
        init.has_begun = true;
        init.name = Name::new("init").unwrap().words();
        init.inspects = true;
        init.time = Some((20, 0));
        init.own = Own {
            least: super::INIT_PAGES,
            most: super::INIT_PAGES,
        };
        model
    }

    fn add(&mut self, creator: u64, limit: u64, priority: u64) -> u64 {
        let number = self.next;
        self.next += 1;
        let above = self.programs.get(&creator);
        let is_untrusted = above.is_some_and(|above| above.is_untrusted);
        let program = Program {
            creator,
            limit,
            priority,
            has_begun: false,
            ending: None,
            rest: Rest::All,
            is_ended: false,
            has_told: false,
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
            more_ports: Vec::new(),
            interrupts: Vec::new(),
            notification: None,
            watched: BTreeSet::new(),
            signals: (0, 0),
            waits: None,
            name: [0; 3],
            inspects: false,
            is_untrusted,
            time: None,
            devices: Vec::new(),
            ranges: 0,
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

    /// Whether `who` may share memory with `other` and watch it, if that one runs.
    fn is_partner(&self, who: u64, other: u64) -> bool {
        self.programs.get(&other).is_some_and(|program| {
            program.creator == who
                || program.servers.contains(&who)
                || self.programs[&who].servers.contains(&other)
        })
    }

    /// Whether `who` may share memory with `other`. It may watch it too.
    pub(super) fn knows(&self, who: u64, other: u64) -> bool {
        self.programs.contains_key(&who)
            && self.is_partner(who, other)
            && self.programs[&other].is_running()
    }

    /// Whether `who` may watch `other`. That can also be a program of a client, from its
    /// `create` on.
    pub(super) fn may_watch(&self, who: u64, other: u64) -> bool {
        let of_client = self.programs.get(&other).is_some_and(|program| {
            let creator = self.programs.get(&program.creator);
            program.rest == Rest::All && creator.is_some_and(|own| own.servers.contains(&who))
        });
        self.knows(who, other) || (of_client && self.programs.contains_key(&who))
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
        self.reached = seen.reached.clone();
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
        if let (0x2_002d, Some(Ok(([pages, ..], _)))) = (message.label, reply) {
            // The root program hands out RAM in pieces of 4 Pages, so more can become free.
            let freed = seen.free - self.free;
            assert!(
                pages <= freed,
                "{pages} are free again, but only {freed} more"
            );
            assert!(
                freed <= pages * MAX_DEVICE_PAGES,
                "{freed} instead of {pages}"
            );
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
        let mapped: u64 = self.device_pages.values().sum();
        self.follow(Cause::Step, &answers_in(events), events, seen);
        self.signals(events, None);
        assert!(seen.free >= free, "a step takes RAM");
        let freed = seen.free - free;
        let unmapped = mapped - self.device_pages.values().sum::<u64>();
        assert!(
            freed + unmapped <= STEP_PAGES,
            "a step frees {freed} and unmaps {unmapped}: {events:?}"
        );
        if !has_more {
            self.settle();
        }
        self.compare(seen);
    }

    /// No step is left. So everything that could take a while has happened.
    fn settle(&mut self) {
        self.settled = self.now;
        let gone = &self.gone;
        self.grants
            .retain(|grant| !gone.contains_key(&grant.program));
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
            Request::Describe => Self::check(reply, &[Some(Ok(([2, 10, 0, 0], None)))]),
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
                program,
                target,
                source,
                ..
            } => match self.new_child(who, program) {
                Ok(()) if self.has_device(who, source.get(), target.get().pages().get()) => {
                    Self::check(reply, &[fails(Error::NotFound)]);
                }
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
                        self.program(program).ranges += 1;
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
            Request::GiveMorePorts { program, ports } => {
                let ports = (ports.first(), ports.count());
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if who != 1 => fails(Error::NotAllowed),
                    Ok(()) if self.programs[&program].ports.is_none() => fails(Error::NotFound),
                    Ok(()) if self.programs[&program].more_ports.len() == 3 => {
                        fails(Error::LimitReached)
                    }
                    Ok(()) => done,
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).more_ports.push(ports);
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
                    // The same goes for a program of its own that is about to be Ended.
                    let children = self.children(who).into_iter();
                    let ends = children
                        .filter(|child| self.programs[child].has_told)
                        .count();
                    let news = news + ends;
                    let program = self.program(who);
                    program.notification = Some(number);
                    let older = program.signals.0 + program.signals.1;
                    program.signals = (0, older.max(u64::try_from(news).unwrap()));
                }
                _ => Self::check(reply, &[invalid(Argument::Capability)]),
            },
            Request::Watch { program } => {
                let own = &self.programs[&who];
                let is_full = own.watched.len() >= 256 && !own.watched.contains(&program);
                let expected = if !self.may_watch(who, program) {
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
            Request::Screen => {
                let screen = self.computer.screen;
                let expected = match who {
                    1 => Ok((screen.map_or([0; 4], |screen| screen.words()), None)),
                    _ => Err(Error::NotAllowed),
                };
                Self::check(reply, &[Some(expected)]);
            }
            Request::GiveMemory { program, range } => {
                let grant = Grant {
                    program,
                    address: range.address().get(),
                    pages: range.pages(),
                };
                self.give_memory(who, grant, reply);
            }
            Request::SetName { program, name } => {
                let expected = self.new_child(who, program).err().map_or(done, fails);
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).name = name.words();
                }
            }
            Request::AllowInspect { program } => {
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if !self.programs[&who].inspects => fails(Error::NotAllowed),
                    Ok(()) => done,
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).inspects = true;
                }
            }
            Request::MarkUntrusted { program } => {
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if !self.computer.protects => fails(Error::NotFound),
                    Ok(()) => done,
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).is_untrusted = true;
                }
            }
            Request::NextProgram { .. }
            | Request::NameOf { .. }
            | Request::IsUntrusted { .. }
            | Request::Memory
                if !self.programs[&who].inspects =>
            {
                Self::check(reply, &[fails(Error::NotAllowed)]);
            }
            Request::NextProgram { after } => {
                let Some(Ok((words, None))) = reply else {
                    panic!("{reply:?} is no answer to `next_program`");
                };
                self.next_program(after, words);
            }
            Request::NameOf { program } => {
                let name = self.programs.get(&program).map(|program| {
                    let [first, second, third] = program.name;
                    Some(Ok(([first, second, third, 0], None)))
                });
                let mut allowed = Vec::from([name.unwrap_or(fails(Error::NotFound))]);
                if !self.is_certain(program) {
                    allowed.push(fails(Error::NotFound));
                }
                Self::check(reply, &allowed);
            }
            Request::IsUntrusted { program } => {
                let mark = self.programs.get(&program).map(|program| {
                    let words = [program.is_untrusted.into(), 0, 0, 0];
                    Some(Ok((words, None)))
                });
                let mut allowed = Vec::from([mark.unwrap_or(fails(Error::NotFound))]);
                if !self.is_certain(program) {
                    allowed.push(fails(Error::NotFound));
                }
                Self::check(reply, &allowed);
            }
            Request::Memory => {
                let Some(Ok(([given, free, programs, places], None))) = reply else {
                    panic!("{reply:?} is no answer to `memory`");
                };
                assert_eq!((given, places), (self.computer.given, self.computer.places));
                assert_eq!(free, self.free, "the number of free Pages");
                let all = self.programs.keys();
                let certain = all.clone().filter(|number| self.is_certain(**number));
                let (least, most) = (certain.count(), all.count());
                let count = usize::try_from(programs).unwrap();
                assert!(
                    (least..=most).contains(&count),
                    "there are {least}..={most}"
                );
            }
            Request::AllowCopies { .. }
            | Request::CreateHere { .. }
            | Request::Copy { .. }
            | Request::Become { .. }
            | Request::WaitNow { .. }
            | Request::Handle { .. }
            | Request::SendSignal { .. }
            | Request::NextSignal { .. }
            | Request::SetGroup { .. }
            | Request::GroupOf { .. } => panic!("no test here sends {request:?}"),
            Request::ClockRate => {
                let clock = self.computer.clock;
                let words = [clock.per_second, clock.is_steady.into(), 0, 0];
                Self::check(reply, &[Some(Ok((words, None)))]);
            }
            Request::PciArea => {
                let area = self.computer.pci;
                let expected = match who {
                    1 => Ok((area.map_or([0; 4], |area| area.words()), None)),
                    _ => Err(Error::NotAllowed),
                };
                Self::check(reply, &[Some(expected)]);
            }
            Request::PowerOff => {
                let own = self.computer.power_off;
                let expected = match who {
                    1 => Ok((own.map_or([0; 4], |own| own.words()), None)),
                    _ => Err(Error::NotAllowed),
                };
                Self::check(reply, &[Some(expected)]);
            }
            Request::BootDisk => {
                let [first, second] = self.computer.boot_disk;
                let expected = match who {
                    1 => Ok(([first, second, 0, 0], None)),
                    _ => Err(Error::NotAllowed),
                };
                Self::check(reply, &[Some(expected)]);
            }
            Request::KernelText { place } => {
                let place = usize::try_from(place).unwrap();
                assert!(place <= 2_048, "this counts before everything else");
                let rest = self.computer.kernel_text.iter().skip(place).take(24);
                let mut words = [0; 4];
                for (index, byte) in rest.enumerate() {
                    words[0] += 1;
                    words[1 + index / 8] |= u64::from(*byte) << (index % 8 * 8);
                }
                let expected = match who {
                    1 => Ok((words, None)),
                    _ => Err(Error::NotAllowed),
                };
                Self::check(reply, &[Some(expected)]);
            }
            Request::GiveDevice { program, place } => {
                self.give_device(who, program, place.0, reply);
            }
            Request::InterruptMessage { interrupt } => {
                let interrupt = interrupt.get().get();
                let has_it = self.programs[&who].interrupts.contains(&interrupt);
                let driver = self.drivers.get(&who).filter(|_| has_it);
                let expected = driver.map_or(fails(Error::NotAllowed), |driver| {
                    let (address, value) = message_for(interrupt, driver.device);
                    Some(Ok(([address, value, 0, 0], None)))
                });
                Self::check(reply, &[expected]);
            }
            Request::DeviceIsOff { program } => self.device_is_off(who, program, reply),
            Request::GiveShare { program, amount } => {
                let shares = self.given_amounts();
                let sum: u64 = shares.iter().sum::<u64>() + amount.get();
                let expected = match self.new_child(who, program) {
                    Err(error) => fails(error),
                    Ok(()) if who != 1 => fails(Error::NotAllowed),
                    Ok(()) if self.programs[&program].time.is_some() => fails(Error::AlreadyExists),
                    Ok(()) if sum > 920 || shares.len() == 62 => fails(Error::LimitReached),
                    Ok(()) => done,
                };
                Self::check(reply, &[expected]);
                if reply == done {
                    self.program(program).time = Some((amount.get(), 0));
                }
            }
            Request::TimeOf { .. } if !self.programs[&who].inspects => {
                Self::check(reply, &[fails(Error::NotAllowed)]);
            }
            Request::TimeOf { program } => {
                let mut allowed = Vec::new();
                if self.programs.contains_key(&program) {
                    let words = self.owner_of_time(program).map_or([0; 4], |owner| {
                        let (amount, used) = self.programs[&owner].time.unwrap();
                        [owner, amount, used, 0]
                    });
                    allowed.push(Some(Ok((words, None))));
                }
                if !self.is_certain(program) {
                    allowed.push(fails(Error::NotFound));
                }
                Self::check(reply, &allowed);
            }
            Request::Creator { program } => {
                let client = self.programs.get(&program);
                let client = client.filter(|own| own.is_running() && own.servers.contains(&who));
                let expected = client.map_or(fails(Error::NotFound), |client| {
                    Some(Ok(([client.creator, 0, 0, 0], None)))
                });
                Self::check(reply, &[expected]);
            }
            Request::MayConnect { program, name } => {
                let client = self.programs.get(&program);
                let client = client.filter(|own| own.is_running() && own.servers.contains(&who));
                let expected = if !self.may_offer(who, name.as_str()) {
                    fails(Error::NotAllowed)
                } else if client.is_none() {
                    fails(Error::NotFound)
                } else {
                    let is_allowed = self.may_connect(program, name.as_str());
                    Some(Ok(([is_allowed.into(), 0, 0, 0], None)))
                };
                Self::check(reply, &[expected]);
            }
        }
        None
    }

    /// The amounts that programs have from `init`. Each one counts until its program is
    /// cleaned up.
    fn given_amounts(&self) -> Vec<u64> {
        let programs = self.programs.iter().filter(|(number, _)| **number != 1);
        let living = programs.filter(|(_, program)| program.rest != Rest::Nothing);
        living
            .filter_map(|(_, program)| Some(program.time?.0))
            .collect()
    }

    /// Whose share of the time a program uses: its own one, or that of the next program above
    /// it that has got one. `None` if this program, or that one, is cleaned up.
    fn owner_of_time(&self, program: u64) -> Option<u64> {
        if self.programs[&program].rest == Rest::Nothing {
            return None;
        }
        let mut owner = program;
        while self.programs[&owner].time.is_none() {
            owner = self.programs[&owner].creator;
        }
        (self.programs[&owner].rest != Rest::Nothing).then_some(owner)
    }

    /// Notes that the Thread of a program has run for so many nanoseconds.
    pub(super) fn run(&mut self, program: u64, nanoseconds: u64) {
        let owner = self.owner_of_time(program).unwrap();
        self.program(owner).time.as_mut().unwrap().1 += nanoseconds;
    }

    /// Checks who uses which share of the processor's time.
    fn check_time(&self, seen: &Seen) {
        let mut given = self.given_amounts();
        let all: u64 = given.iter().sum();
        assert!(all <= 920 && given.len() <= 62, "{given:?} are given");
        let init = self.programs.get(&1);
        given.extend(init.filter(|init| init.rest != Rest::Nothing).map(|_| 20));
        given.sort_unstable();
        let mut amounts: Vec<u64> = seen.amounts.values().copied().collect();
        amounts.sort_unstable();
        assert_eq!(amounts, given, "all amounts");
        // Every number belongs to one program, and every program has one number.
        let (mut owners, mut numbers) = (BTreeMap::new(), BTreeMap::new());
        for (number, program) in &self.programs {
            if !program.is_running() {
                continue;
            }
            let share = seen.threads[number].share.expect("a share");
            let owner = self.owner_of_time(*number).unwrap();
            assert_eq!(*owners.entry(share).or_insert(owner), owner);
            assert_eq!(*numbers.entry(owner).or_insert(share), share);
            let (amount, _) = self.programs[&owner].time.unwrap();
            assert_eq!(seen.amounts.get(&share), Some(&amount), "{number}");
        }
    }

    /// Whether a program is certainly there. Those of an ending family disappear one by one,
    /// or together.
    fn is_certain(&self, number: u64) -> bool {
        self.programs.get(&number).is_some_and(|program| {
            let creator = self.programs.get(&program.creator);
            let has_creator = creator.is_none_or(|creator| creator.rest == Rest::All);
            has_creator || !(program.is_ended || program.rest == Rest::Nothing)
        })
    }

    /// Whether one of these Pages in `who` is device memory, or RAM for a device.
    fn has_device(&self, who: u64, address: u64, pages: u64) -> bool {
        let mut devices = self.programs[&who].devices.iter();
        let mut lent = self.lent_of(who);
        // The addresses of other Pages can be so high that the end is no number.
        address < MAP_END.max(ARCHIVE_START)
            && (devices.any(|device| device.overlaps(address, pages))
                || lent.any(|lent| lent.overlaps(address, pages)))
    }

    /// All ranges of RAM for its device that a program has had.
    fn lent_of(&self, who: u64) -> impl Iterator<Item = &Lent> {
        let driver = self.drivers.get(&who).into_iter();
        driver.flat_map(|driver| &driver.ranges)
    }

    fn has_iommu(&self) -> bool {
        self.computer.iommu.is_some()
    }

    /// Checks the answer to `give_device`.
    fn give_device(&mut self, who: u64, program: u64, device: u16, reply: Option<Reply>) {
        let fails = |error| Some(Err(error));
        // Whether the device is limited then.
        let given: Option<Reply> = Some(Ok(([u64::from(self.has_iommu()), 0, 0, 0], None)));
        if let Err(error) = self.new_child(who, program) {
            return Self::check(reply, &[fails(error)]);
        }
        if who != 1 {
            return Self::check(reply, &[fails(Error::NotAllowed)]);
        }
        if self.drivers.contains_key(&program) {
            return Self::check(reply, &[fails(Error::AlreadyExists)]);
        }
        // Those whose result is gone too have ended for certain.
        let others = self.drivers.iter();
        let others = others.filter(|(_, driver)| driver.device == device);
        let others: Vec<u64> = others
            .map(|(number, _)| *number)
            .filter(|number| self.programs.contains_key(number))
            .collect();
        let mut allowed = Vec::new();
        if others.iter().any(|other| !self.programs[other].is_ended) {
            allowed.push(fails(Error::AlreadyExists));
        }
        if others.iter().all(|other| self.may_have_ended(*other)) {
            let own = self.programs[&program].own;
            let limit = self.programs[&program].limit;
            let is_full = self.drivers.len() == MAX_DEVICE_PROGRAMS;
            if is_full || own.most + DEVICE_COST > limit {
                allowed.push(fails(Error::LimitReached));
            }
            let refused = self.computer.iommu.unwrap_or_default();
            if is_full || own.least + DEVICE_COST > limit {
                // Nothing else is right.
            } else if refused.contains(&device) {
                allowed.push(fails(Error::NotAllowed));
            } else {
                allowed.push(given);
                if self.has_iommu() && self.free_pieces < ENOUGH_TO_LIMIT {
                    allowed.push(fails(Error::OutOfMemory));
                }
            }
        }
        Self::check(reply, &allowed);
        if let Some(Ok(_)) = reply {
            let own = &mut self.program(program).own;
            own.least += DEVICE_COST;
            own.most += DEVICE_COST;
            let ranges = Vec::new();
            self.drivers.insert(program, Driver { device, ranges });
        }
    }

    /// Checks the answer to `device_is_off`, and forgets the RAM that is free again.
    fn device_is_off(&mut self, who: u64, program: u64, reply: Option<Reply>) {
        let fails = |error| Some(Err(error));
        if who != 1 {
            return Self::check(reply, &[fails(Error::NotAllowed)]);
        }
        let Some(driver) = self.drivers.get(&program) else {
            return Self::check(reply, &[fails(Error::NotFound)]);
        };
        // Nobody can name it any more after `wait`, but its device can still write.
        let own = self.programs.get(&program);
        let mut allowed = Vec::new();
        if own.is_none() || self.may_have_ended(program) {
            // None are left if the device was limited.
            let pages = driver.ranges.iter().map(|lent| lent.pages).sum();
            allowed.push(Some(Ok(([pages, 0, 0, 0], None))));
        }
        if own.is_some_and(|own| !own.is_ended) {
            allowed.push(fails(Error::NotAllowed));
        }
        Self::check(reply, &allowed);
        if let Some(Ok(_)) = reply {
            self.drivers.remove(&program);
        }
    }

    /// Checks the answer to `device_pages`.
    fn device_pages(&mut self, who: u64, place: Place, reply: Reply) {
        let Some(driver) = self.drivers.get(&who) else {
            return assert_eq!(reply, Err(Error::NotAllowed));
        };
        let pages = pages_of(place);
        let wanted = match place {
            Place::Any(_) => None,
            Place::At(range) => Some(range.address().get()),
        };
        if wanted.is_some_and(|at| self.has_device(who, at, pages)) {
            return assert_eq!(reply, Err(Error::AlreadyExists));
        }
        let is_full = u64::try_from(driver.ranges.len()).unwrap() == MAX_DEVICE_PAGES_RANGES;
        let given = self.given(who);
        let program = &self.programs[&who];
        let most = program.own.most + given.last().unwrap() + pages + MOST_TABLES;
        let least = program.own.least + given.first().unwrap() + pages;
        match reply {
            Ok(([address, there, 0, 0], None)) => {
                assert!(!is_full, "{who} has too many ranges for a device");
                assert!(least <= program.limit, "{who} has not enough left");
                assert!(wanted.is_none_or(|wanted| wanted == address));
                assert!(!self.has_device(who, address, pages), "it is in use");
                assert!(there.is_multiple_of(PAGE_SIZE), "{there:#x}");
                let physical = if self.has_iommu() {
                    assert!(there + pages * PAGE_SIZE <= 1 << 39, "{there:#x}");
                    let mut others = driver.ranges.iter();
                    let is_twice =
                        others.any(|old| overlap((old.device, old.pages), (there, pages)));
                    assert!(!is_twice, "the device has something else at {there:#x}");
                    let reached = self.reached.get(&driver.device);
                    let physical = reached.and_then(|reached| reached.get(&there));
                    *physical.expect("the device does not reach the range")
                } else {
                    there
                };
                assert!(physical + pages * PAGE_SIZE <= DEVICE_END);
                // A limited device that is gone reaches nothing, so its RAM is free already.
                let is_gone = |driver: &&Driver| {
                    self.has_iommu() && !self.reached.contains_key(&driver.device)
                };
                let others = self.drivers.values().filter(|driver| !is_gone(driver));
                for other in others.flat_map(|driver| &driver.ranges) {
                    let is_apart = !overlap((other.physical, other.pages), (physical, pages));
                    assert!(is_apart, "a device can still use {physical:#x}: {other:?}");
                }
                let own = self.program(who);
                own.own.least += pages;
                own.own.most += pages + MOST_TABLES;
                own.ranges += 1;
                self.drivers.get_mut(&who).unwrap().ranges.push(Lent {
                    address,
                    pages,
                    device: there,
                    physical,
                    is_mapped: true,
                });
            }
            // Something else may be there.
            Err(Error::AlreadyExists) => assert!(wanted.is_some(), "the server has chosen"),
            Err(Error::LimitReached) => {
                let is_right = is_full || most > program.limit || program.ranges >= MAX_RANGES;
                assert!(is_right, "no limit is reached");
            }
            Err(Error::OutOfMemory) => {
                assert!(!is_full, "a limit counts first");
                assert!(self.free_pieces < ENOUGH_TO_LEND, "there is enough RAM");
            }
            _ => panic!("{reply:?} is no answer to `device_pages`"),
        }
    }

    /// Checks what becomes of the RAM that devices can use: only the program that has asked for
    /// it can use it too, and it is not made into anything else.
    pub(super) fn check_lent(&self, subject: &dyn Subject) {
        for (number, driver) in &self.drivers {
            let rest = self.programs.get(number).map(|program| program.rest);
            if self.has_iommu() && !self.reached.contains_key(&driver.device) {
                // The device is gone, so others can have this RAM already.
                assert!(rest.is_none_or(|rest| rest >= Rest::NoEndpoint));
                continue;
            }
            for lent in &driver.ranges {
                for offset in (0..lent.pages).map(|page| page * PAGE_SIZE) {
                    let found = subject.ram_at(lent.physical + offset);
                    let own = RamUse::Mapped(Vec::from([(*number, lent.address + offset)]));
                    let is_right = match rest {
                        _ if !lent.is_mapped => found == RamUse::Unmapped,
                        Some(rest) if rest < Rest::NoEndpoint => found == own,
                        // It is being taken back.
                        Some(Rest::NoEndpoint) => found == own || found == RamUse::Unmapped,
                        _ => found == RamUse::Unmapped,
                    };
                    assert!(is_right, "{number} had {lent:?}, and it is {found:?}");
                }
            }
        }
    }

    /// Forgets the ranges that a program does not have any more, if its device is limited. Their
    /// RAM is free.
    fn forget_limited(&mut self, who: u64) {
        let driver = self.drivers.get_mut(&who);
        if let (Some(_), Some(driver)) = (self.computer.iommu, driver) {
            driver.ranges.retain(|lent| lent.is_mapped);
        }
    }

    /// Checks what limited devices reach: exactly the ranges of their drivers.
    fn check_reached(&self, seen: &Seen) {
        let mut connected = BTreeSet::new();
        for (number, driver) in self.drivers.iter().filter(|_| self.has_iommu()) {
            let program = self.programs.get(number);
            let rest = program.map_or(Rest::Nothing, |program| program.rest);
            let found = seen.reached.get(&driver.device);
            // While the memory is being freed, the device can be gone already.
            if rest == Rest::Nothing || rest == Rest::NoEndpoint && found.is_none() {
                continue;
            }
            let expected = driver.ranges.iter().flat_map(|lent| {
                let offsets = (0..lent.pages).map(|page| page * PAGE_SIZE);
                offsets.map(|at| (lent.device + at, lent.physical + at))
            });
            let expected: BTreeMap<u64, u64> = expected.collect();
            assert_eq!(
                found,
                Some(&expected),
                "what the device of {number} reaches"
            );
            connected.insert(driver.device);
        }
        let found: BTreeSet<u16> = seen.reached.keys().copied().collect();
        assert_eq!(found, connected, "a device still reaches something");
    }

    /// How many Pages are not free only because a device can still use them: at least, and at
    /// most. The rest of a piece of 4 Pages is no use to anybody else.
    pub(super) fn withheld(&self) -> (u64, u64) {
        let (mut least, mut most) = (0, 0);
        for (number, driver) in &self.drivers {
            let rest = self.programs.get(number).map(|program| program.rest);
            for lent in &driver.ranges {
                // It is in what counts for the program.
                let counts = lent.is_mapped && rest.is_some_and(|rest| rest != Rest::Nothing);
                most += MAX_DEVICE_PAGES - if counts { lent.pages } else { 0 };
                // If the device is limited, this can be free already.
                let is_open = self.has_iommu() && rest >= Some(Rest::NoEndpoint);
                if !is_open && (!lent.is_mapped || rest != Some(Rest::All)) {
                    least += lent.pages;
                }
            }
        }
        (least, most)
    }

    fn give_memory(&mut self, who: u64, new: Grant, reply: Option<Reply>) {
        let fails = |error| Some(Err(error));
        if let Err(error) = self.new_child(who, new.program) {
            return Self::check(reply, &[fails(error)]);
        }
        if who != 1 {
            return Self::check(reply, &[fails(Error::NotAllowed)]);
        }
        let devices = self.computer.devices.iter();
        let is_there = |page: u64| {
            let mut devices = devices.clone();
            devices.any(|(start, size)| (*start..start + (1 << size)).contains(&page))
        };
        // Each Untyped has at least one Page, so its first one and the one behind it are all
        // places where something can change.
        let end = new.address + new.pages * PAGE_SIZE;
        let changes = devices.clone().map(|(start, size)| start + (1 << size));
        let mut changes = changes.filter(|at| (new.address..end).contains(at));
        if !is_there(new.address) || !changes.all(is_there) {
            return Self::check(reply, &[fails(Error::NotFound)]);
        }
        let pages = (new.address, new.pages);
        let is_other = |grant: &Grant| !overlap((grant.address, grant.pages), pages);
        let in_use = self.grants.iter().filter(|grant| !is_other(grant));
        let in_use: Vec<u64> = in_use.map(|grant| grant.program).collect();
        // The permission ends after the Pages have been taken back.
        let is_sure = |program: &u64| {
            let own = self.programs.get(program);
            let has_pages = self.device_pages.contains_key(program);
            has_pages || own.is_some_and(|own| own.rest < Rest::NoEndpoint)
        };
        let of_program = |grant: &&Grant| grant.program == new.program;
        let is_full = self.grants.iter().filter(of_program).count() == 8;
        let mut allowed = Vec::new();
        if !in_use.is_empty() {
            allowed.push(fails(Error::AlreadyExists));
        }
        if !in_use.iter().any(is_sure) {
            allowed.push(if is_full {
                fails(Error::LimitReached)
            } else {
                Some(NOTHING)
            });
        }
        Self::check(reply, &allowed);
        if reply == Some(NOTHING) {
            self.grants.retain(is_other);
            self.grants.push(new);
        }
    }

    /// Checks the answer to `next_program`.
    fn next_program(&self, after: u64, words: [u64; 4]) {
        let [number, state, pages, creator] = words;
        let mut higher = self.programs.keys().filter(|other| **other > after);
        let first = higher.find(|other| self.is_certain(**other)).copied();
        if number == 0 {
            assert_eq!(words, [0; 4]);
            assert_eq!(first, None, "a program is missing");
            return;
        }
        assert!(number > after, "{number} is not higher than {after}");
        assert!(
            first.is_none_or(|first| number <= first),
            "{first:?} is missing"
        );
        let program = self.programs.get(&number).expect("a program");
        assert_eq!(creator, program.creator, "the creator of {number}");
        let states = match program.rest {
            Rest::All if program.has_begun => 2..=2,
            Rest::All => 1..=1,
            Rest::Nothing if program.is_ended => 4..=4,
            // The page does not say when a program further down has ended.
            Rest::Nothing if program.ending.is_none() || self.is_clear(number) => 3..=4,
            _ => 3..=3,
        };
        assert!(
            states.contains(&state),
            "{number} has the state {state}, not {states:?}"
        );
        if program.is_ended {
            assert_eq!(pages, 80, "a result counts 80");
        } else if state == 4 {
            assert!([0, 80].contains(&pages), "{number} has ended with {pages}");
        } else if program.rest == Rest::All {
            let Own { least, most } = program.own;
            let mut given = self.given(number).into_iter();
            let is_right = given.any(|given| (least + given..=most + given).contains(&pages));
            assert!(
                is_right,
                "{pages} count for {number}, not {:?}",
                program.own
            );
        }
        assert!(pages <= program.limit, "{number} has {pages}");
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
        let certain = self.programs.keys();
        let certain = certain.filter(|number| self.is_certain(**number)).count();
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
        match request {
            // Nothing else can be wrong before that.
            MemoryRequest::Share { range, .. }
                if self.has_device(who, range.address().get(), range.pages().get()) =>
            {
                return assert_eq!(reply, Err(Error::NotFound), "device memory is shared");
            }
            MemoryRequest::MapDevice {
                device,
                access,
                place,
            } => {
                let new = Device {
                    address: 0,
                    pages: pages_of(place),
                    physical: device.get(),
                    kind: access,
                };
                return self.map_device(who, new, place, reply);
            }
            MemoryRequest::DevicePages { place } => return self.device_pages(who, place, reply),
            _ => {}
        }
        // What is new does not lie where device memory is.
        let new = match (request, reply) {
            (MemoryRequest::Map { place, .. }, Ok(([at, ..], _))) => Some((at, pages_of(place))),
            (MemoryRequest::MapShared { .. }, Ok(([at, pages, ..], _))) => Some((at, pages)),
            _ => None,
        };
        let is_free = new.is_none_or(|(at, pages)| !self.has_device(who, at, pages));
        assert!(is_free, "{who} has a device at {new:?}");
        let has_driver = self.drivers.contains_key(&who);
        let program = self.program(who);
        let own = &mut program.own;
        match (request, reply) {
            (MemoryRequest::Describe, _) => assert_eq!(reply, Ok(([1, 3, 0, 0], None))),
            (MemoryRequest::Usage, Ok(([used, of, third, 0], None))) => {
                assert_eq!(of, limit);
                assert!(used <= limit, "{who} has {used} of {limit}");
                assert!(given.contains(&third), "{who} gives {third}, not {given:?}");
                let count = used - third;
                assert!((own.least..=own.most).contains(&count), "{count}, {own:?}");
                (own.least, own.most) = (count, count);
            }
            (MemoryRequest::Map { place, .. }, Ok(_)) => {
                let pages = pages_of(place);
                own.least += pages;
                own.most += pages + MOST_TABLES;
                program.ranges += 1;
            }
            (MemoryRequest::Map { .. }, Err(Error::LimitReached)) => {
                let most = own.most + given.last().unwrap() + 256 + MOST_TABLES;
                let is_right = most > limit || program.ranges >= MAX_RANGES;
                assert!(is_right, "{who} has enough left");
            }
            (MemoryRequest::MapShared { .. }, Ok(([_, pages, _, 0], None))) => {
                let rooms = 2 * pages.div_ceil(127);
                own.least += rooms;
                own.most += rooms + MOST_TABLES;
                program.rooms += rooms;
                program.ranges += 1;
            }
            (MemoryRequest::Unmap { range }, Ok(_)) => {
                own.least = if has_driver { 80 + DEVICE_COST } else { 80 };
                let (address, pages) = (range.address().get(), range.pages().get());
                let devices = &mut program.devices;
                devices.retain(|device| !device.overlaps(address, pages));
                // One range can become two.
                program.ranges += 1;
                let driver = self.drivers.get_mut(&who).into_iter();
                for lent in driver.flat_map(|driver| &mut driver.ranges) {
                    if lent.overlaps(address, pages) {
                        // The device can still use it, so it is not free.
                        lent.is_mapped = false;
                    }
                }
                self.forget_limited(who);
            }
            (MemoryRequest::Share { .. }, Ok(_)) => {
                assert!(may_share, "{who} shares with a stranger");
            }
            (_, Err(error)) => assert_ne!(error, Error::Gone),
            _ => panic!("{reply:?} is no answer to {request:?}"),
        }
    }

    /// Checks the answer to `map_device`. `new` has no address yet.
    fn map_device(&mut self, who: u64, mut new: Device, place: Place, reply: Reply) {
        let mut grants = self.grants.iter().filter(|grant| grant.program == who);
        let end = new.physical + new.pages * PAGE_SIZE;
        let may_use = grants.any(|grant| {
            grant.address <= new.physical && end <= grant.address + grant.pages * PAGE_SIZE
        });
        if !may_use {
            return assert_eq!(reply, Err(Error::NotAllowed));
        }
        let program = &self.programs[&who];
        let pages = (new.physical, new.pages);
        let mut devices = program.devices.iter();
        let is_mapped = devices.any(|old| overlap((old.physical, old.pages), pages));
        let wanted = match place {
            Place::Any(_) => None,
            Place::At(range) => Some(range.address().get()),
        };
        let is_in_use = wanted.is_some_and(|at| self.has_device(who, at, new.pages));
        if is_mapped || is_in_use {
            return assert_eq!(reply, Err(Error::AlreadyExists));
        }
        let needs = |used: BTreeSet<u64>| {
            let all: BTreeSet<u64> = used.into_iter().chain(new.pieces()).collect();
            let extent = all.last().unwrap() - all.first().unwrap() + 1;
            (u64::try_from(all.len()).unwrap(), extent)
        };
        // A program that ends can keep its pieces until all of its Pages are gone.
        let programs = self.programs.values();
        let living = programs.filter(|program| program.rest != Rest::Nothing);
        let devices = living.flat_map(|program| &program.devices);
        let (_, extent) = needs(devices.flat_map(Device::pieces).collect());
        let (count, _) = needs(self.device_pieces.clone());
        let is_full = program.devices.len() == usize::try_from(MAX_DEVICE_RANGES).unwrap();
        let given = self.given(who);
        let most = program.own.most + given.last().unwrap() + MOST_TABLES;
        match reply {
            Ok(([address, 0, 0, 0], None)) => {
                assert!(!is_full, "{who} has too many ranges");
                assert!(count <= MAX_PIECES, "there are {count} pieces");
                assert!(wanted.is_none_or(|wanted| wanted == address));
                assert!(!self.has_device(who, address, new.pages), "it is in use");
                new.address = address;
                let program = self.program(who);
                program.devices.push(new);
                program.own.most += MOST_TABLES;
                program.ranges += 1;
            }
            // Something else may be there.
            Err(Error::AlreadyExists) => assert!(wanted.is_some(), "the server has chosen"),
            Err(Error::LimitReached) => {
                let has_most = program.ranges >= MAX_RANGES;
                let is_right = is_full || has_most || extent > MAX_PIECES || most > program.limit;
                assert!(is_right, "no limit is reached");
            }
            Err(Error::OutOfMemory) => {
                assert!(!is_full && count <= MAX_PIECES, "a limit counts first");
                assert!(self.free_pieces < ENOUGH, "there is enough RAM");
            }
            _ => panic!("{reply:?} is no answer to `map_device`"),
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
        self.tell_creators();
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
        let devices = seen.devices.iter();
        let count = |pages: &Vec<_>| u64::try_from(pages.len()).unwrap();
        self.device_pages = devices.map(|(own, pages)| (*own, count(pages))).collect();
        let pages = seen.devices.values().flatten();
        let pieces = pages.map(|(_, physical, _)| physical / (PIECE_PAGES * PAGE_SIZE));
        self.device_pieces = pieces.collect();
    }

    /// The creator of a program gets a signal when that is Ended. This comes with or soon after
    /// the step that frees the last memory of the family.
    fn tell_creators(&mut self) {
        for number in self.programs.keys().copied().collect::<Vec<_>>() {
            let program = &self.programs[&number];
            let is_first = program.ending.is_some() && !program.has_told && number != 1;
            if !is_first || !self.is_clear(number) {
                continue;
            }
            let creator = program.creator;
            self.program(number).has_told = true;
            let creator = self.program(creator);
            let runs = creator.rest == Rest::All;
            if runs && creator.notification.is_some() {
                creator.signals.0 += 1;
            }
        }
        self.forget_revoked();
    }

    /// Nobody can signal those any more whose owner is gone.
    fn forget_revoked(&mut self) {
        for program in self.programs.values_mut() {
            if program
                .notification
                .is_some_and(|kept| self.revoked.contains(&kept))
            {
                program.signals = (0, 0);
            }
        }
    }

    /// How much of a program the kernel has.
    fn rest_of(&self, number: u64, program: &Program, seen: &Seen) -> Rest {
        let is_kept = |kept: &u64| !self.revoked.contains(kept);
        if seen.threads.contains_key(&number) {
            Rest::All
        } else if seen.roots.contains(&number)
            || seen.ports.contains_key(&number)
            || seen.more_ports.contains_key(&number)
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
                | Event::TakeMorePorts(number)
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
        // The one more is for the creator, if the program is Ended with this step.
        assert!(signals <= STEP_PROGRAMS + 1, "one step tells too many");
    }

    /// Notes what a program has lost.
    fn lose(&mut self, number: u64, rest: Rest) {
        self.program(number).rest = rest;
        if rest >= Rest::NoCapabilities {
            let program = self.program(number);
            program.names.clear();
            program.servers.clear();
            program.ports = None;
            program.more_ports.clear();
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
            self.program(number).devices.clear();
            let driver = self.drivers.get_mut(&number).into_iter();
            for lent in driver.flat_map(|driver| &mut driver.ranges) {
                lent.is_mapped = false;
            }
            self.forget_limited(number);
            self.gone.insert(number, self.now);
            for watcher in self.programs.values_mut() {
                if watcher.watched.contains(&number) && watcher.notification.is_some() {
                    watcher.signals.0 += 1;
                }
            }
        }
        self.forget_revoked();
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
            let mark = (thread.is_untrusted, program.is_untrusted);
            assert_eq!(mark.0, mark.1, "the mark of {number}");
            let objects = seen.objects.get(number);
            assert_eq!(objects.map_or(&[][..], |objects| objects), program.objects);
            assert_eq!(seen.ports.get(number), program.ports.as_ref());
            let more = seen.more_ports.get(number);
            assert_eq!(more.map_or(&[][..], |more| more), program.more_ports);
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
        self.check_devices(seen);
        self.check_reached(seen);
        self.check_time(seen);

        // No RAM is lost. What a program has is in what counts for it.
        let living = self.programs.values();
        let living = living.filter(|program| program.rest != Rest::Nothing);
        let used: u64 = living.map(|program| program.own.most).sum();
        let (least, most) = self.withheld();
        assert!(
            seen.free + used + most >= self.computer.pages,
            "RAM is lost"
        );
        let sum: u64 = self
            .programs
            .values()
            .filter(|program| program.rest == Rest::All)
            .map(|program| program.own.least)
            .sum();
        // Two Pages of each stand for slots, the rooms of a share that has ended count on, and
        // a device counts without any RAM if nothing limits it. So this is only a lower limit.
        let rooms: u64 = self.programs.values().map(|program| program.rooms).sum();
        let devices = if self.has_iommu() {
            0
        } else {
            DEVICE_COST * u64::try_from(self.drivers.len()).unwrap()
        };
        let slack = 2 * u64::try_from(self.programs.len()).unwrap() + rooms + devices;
        assert!(
            seen.free + sum + least <= self.computer.pages + slack,
            "RAM is there twice"
        );
    }

    /// Checks that each program has the Pages of its device ranges, and nobody any other one.
    fn check_devices(&self, seen: &Seen) {
        let pieces = u64::try_from(self.device_pieces.len()).unwrap();
        assert_eq!(seen.device_pieces, pieces, "a piece is lost, or missing");
        assert!(pieces <= MAX_PIECES, "there are {pieces} pieces");
        let mut physical = BTreeSet::new();
        let owners = seen.devices.keys();
        assert!(
            owners
                .into_iter()
                .all(|owner| self.programs.contains_key(owner))
        );
        for (number, program) in &self.programs {
            let pages = seen.devices.get(number).map_or(&[][..], |pages| pages);
            let wanted = program.devices.iter().flat_map(|device| {
                let offsets = (0..device.pages).map(|page| page * PAGE_SIZE);
                offsets.map(|at| (device.address + at, (device.physical + at, device.kind)))
            });
            let wanted: BTreeMap<u64, _> = wanted.collect();
            for (address, page, kind) in pages {
                assert_eq!(
                    wanted.get(address),
                    Some(&(*page, *kind)),
                    "{number}: {address:#x}"
                );
                assert!(physical.insert(*page), "{page:#x} is mapped twice");
            }
            // They are taken back together with the memory.
            if program.rest < Rest::NoEndpoint {
                assert_eq!(pages.len(), wanted.len(), "{number} misses a Page");
            }
        }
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

fn pages_of(place: Place) -> u64 {
    match place {
        Place::Any(pages) => pages.get(),
        Place::At(range) => range.pages().get(),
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
