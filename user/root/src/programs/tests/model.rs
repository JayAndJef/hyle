//! A model of `docs/spec/process-server.md`, for the random sequences.
//!
//! It names programs by their numbers and keeps lists of any length, so it shares no idea
//! with the real one. Reading requests is left to the crate `protocol`, which has its own
//! tests.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::string::{String, ToString};
use std::vec::Vec;

use protocol::memory::Request as MemoryRequest;
use protocol::programs::{Ending, ObjectKind, Permission, Request};
use protocol::{Argument, Error, Message, Name, TypedRequest};

use super::fake::{Arrived, FORBIDDEN, Given, NO_SOURCE};

/// An answer: words and capability, or an error.
pub(super) type Expected = Result<([u64; 4], Option<Given>), Error>;

/// All that a message leads to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Effects {
    /// Who gets which answer.
    pub(super) answers: BTreeMap<u64, Expected>,
    /// Which Notifications are signalled, from the lowest number to the highest.
    pub(super) signals: Vec<u64>,
    /// The Thread that continues after a fault.
    pub(super) resumed: Vec<u64>,
    pub(super) printed: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Life {
    New,
    Running,
    Ended(Ending),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Waits {
    /// For the end of this program, or of any for 0.
    End(u64),
    Service(String),
}

#[derive(Clone, Debug)]
pub(super) struct Program {
    /// 0 for `init`.
    pub(super) creator: u64,
    pub(super) life: Life,
    pub(super) limit: u64,
    priority: u64,
    /// The names from `allow`, with whether it may connect and offer.
    names: BTreeMap<String, (bool, bool)>,
    services: BTreeSet<String>,
    pub(super) servers: BTreeSet<u64>,
    objects: Vec<ObjectKind>,
    notification: Option<u64>,
    watched: BTreeSet<u64>,
    news: VecDeque<u64>,
    waits: Option<Waits>,
}

#[derive(Debug)]
pub(super) struct Model {
    pub(super) programs: BTreeMap<u64, Program>,
    /// All that have ended and still have a result, in the order in which they ended.
    ended: Vec<u64>,
    pub(super) next: u64,
    /// How many programs the RAM is enough for, or `None` with the real memory server. Its
    /// decisions about RAM are not a part of this model, so `memory_says` holds them.
    room: Option<usize>,
    /// The answer that the real process server has given to the request at hand.
    pub(super) memory_says: Option<Expected>,
    avx512: bool,
    pub(super) revoked: BTreeSet<u64>,
    owners: BTreeMap<u64, u64>,
    /// How `init` has ended.
    pub(super) init_ending: Option<Ending>,
}

impl Model {
    /// Starts with `init` running, and with the memory server on paper or the real one.
    pub(super) fn new(free: u64, avx512: bool, is_real: bool) -> Self {
        let mut model = Self {
            programs: BTreeMap::new(),
            ended: Vec::new(),
            next: 1,
            room: (!is_real).then(|| usize::try_from(free / 80).unwrap()),
            memory_says: None,
            avx512,
            revoked: BTreeSet::new(),
            owners: BTreeMap::new(),
            init_ending: None,
        };
        model.add(0, free, 62);
        model.program(1).life = Life::Running;
        model
    }

    fn add(&mut self, creator: u64, limit: u64, priority: u64) -> u64 {
        let number = self.next;
        self.next += 1;
        let program = Program {
            creator,
            life: Life::New,
            limit,
            priority,
            names: BTreeMap::new(),
            services: BTreeSet::new(),
            servers: BTreeSet::new(),
            objects: Vec::new(),
            notification: None,
            watched: BTreeSet::new(),
            news: VecDeque::new(),
            waits: None,
        };
        self.programs.insert(number, program);
        number
    }

    fn program(&mut self, number: u64) -> &mut Program {
        self.programs.get_mut(&number).unwrap()
    }

    /// Which programs run, from the lowest number to the highest.
    pub(super) fn running(&self) -> Vec<u64> {
        let programs = self.programs.iter();
        let running = programs.filter(|(_, program)| program.life == Life::Running);
        running.map(|(number, _)| *number).collect()
    }

    /// Who waits for an answer.
    pub(super) fn waiting(&self) -> BTreeSet<u64> {
        let programs = self.programs.iter();
        let waiting = programs.filter(|(_, program)| program.waits.is_some());
        waiting.map(|(number, _)| *number).collect()
    }

    /// Which program has a kept Notification, and which one.
    pub(super) fn notifications(&self) -> BTreeMap<u64, u64> {
        let programs = self.programs.iter();
        let kept = programs.filter_map(|(number, program)| {
            let notification = program.notification?;
            Some((*number, notification))
        });
        kept.collect()
    }

    /// How many objects each program has that lives.
    pub(super) fn objects(&self) -> BTreeMap<u64, usize> {
        let programs = self.programs.iter();
        let living = programs.filter(|(_, program)| !matches!(program.life, Life::Ended(_)));
        living
            .map(|(number, program)| (*number, program.objects.len()))
            .collect()
    }

    /// Notes to which program a Notification belongs.
    pub(super) fn own(&mut self, notification: u64, owner: u64) {
        self.owners.insert(notification, owner);
        if !self.running().contains(&owner) {
            self.revoked.insert(notification);
        }
    }

    pub(super) fn may_connect(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        who == 1 || names.get(name).is_some_and(|(connect, _)| *connect)
    }

    pub(super) fn may_offer(&self, who: u64, name: &str) -> bool {
        if name == "programs" || name == "print" {
            return false;
        }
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

    /// Whether `who` may watch `other`, and share memory with it.
    pub(super) fn knows(&self, who: u64, other: u64) -> bool {
        let Some(program) = self.programs.get(&other) else {
            return false;
        };
        program.life == Life::Running
            && (program.creator == who
                || program.servers.contains(&who)
                || self
                    .programs
                    .get(&who)
                    .is_some_and(|own| own.servers.contains(&other)))
    }

    fn signal(&mut self, who: u64, effects: &mut Effects) {
        if let Some(notification) = self.program(who).notification {
            if self.revoked.contains(&notification) {
                self.program(who).notification = None;
            } else {
                effects.signals.push(notification);
            }
        }
    }

    /// The first result for `creator`, of this program or for 0 of any.
    fn result(&mut self, creator: u64, wanted: u64) -> Option<Expected> {
        let position = self.ended.iter().position(|number| {
            let is_wanted = wanted == 0 || wanted == *number;
            is_wanted && self.programs[number].creator == creator
        })?;
        let number = self.ended.remove(position);
        let Life::Ended(ending) = self.programs.remove(&number).unwrap().life else {
            panic!("{number} has not ended");
        };
        let [how, third, fourth] = ending.words();
        Some(Ok(([number, how, third, fourth], None)))
    }

    /// Takes everything away from a program that lives.
    fn strip(&mut self, number: u64, effects: &mut Effects) {
        let program = self.program(number);
        let waited = program.waits.take();
        program.names.clear();
        program.services.clear();
        program.servers.clear();
        program.objects.clear();
        program.notification = None;
        program.watched.clear();
        program.news.clear();
        if waited.is_some() {
            effects.answers.insert(number, Err(Error::Gone));
        }
        for other in self.programs.values_mut() {
            other.servers.remove(&number);
        }
        let owners = self.owners.iter();
        let owned = owners.filter(|(_, owner)| **owner == number);
        self.revoked.extend(owned.map(|(number, _)| *number));
    }

    fn end(&mut self, number: u64, ending: Ending, effects: &mut Effects) {
        if matches!(self.programs[&number].life, Life::Ended(_)) {
            return;
        }
        if number == 1 {
            let living: Vec<u64> = self.objects().into_keys().collect();
            for other in living {
                self.strip(other, effects);
            }
            self.programs.clear();
            self.ended.clear();
            self.init_ending = Some(ending);
            return;
        }
        self.strip(number, effects);
        self.program(number).life = Life::Ended(ending);
        self.ended.push(number);

        let children: Vec<u64> = self.children(number);
        for child in children {
            if self.programs[&child].life == Life::New {
                self.strip(child, effects);
                self.programs.remove(&child);
            } else {
                self.program(child).creator = 1;
            }
        }
        for other in self.programs.keys().copied().collect::<Vec<_>>() {
            if self.program(other).watched.remove(&number) {
                self.program(other).news.push_back(number);
                self.signal(other, effects);
            }
        }
        for creator in [self.programs[&number].creator, 1] {
            if let Some(Waits::End(wanted)) = self.programs[&creator].waits
                && let Some(answer) = self.result(creator, wanted)
            {
                self.program(creator).waits = None;
                effects.answers.insert(creator, answer);
            }
            // `result` may have removed the program.
            if !self.programs.contains_key(&number) {
                break;
            }
        }
    }

    pub(super) fn children(&self, creator: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let children = programs.filter(|(_, program)| program.creator == creator);
        children.map(|(number, _)| *number).collect()
    }

    fn connect(&mut self, who: u64, name: &str) -> Expected {
        if !self.may_connect(who, name) || self.programs[&who].services.contains(name) {
            return Err(Error::NotAllowed);
        }
        let server = self.server(name).ok_or(Error::NotFound)?;
        let servers = &self.programs[&who].servers;
        if servers.len() == 32 && !servers.contains(&server) {
            return Err(Error::LimitReached);
        }
        self.program(who).servers.insert(server);
        let given = Given::Connection { server, badge: who };
        Ok(([server, 0, 0, 0], Some(given)))
    }

    /// Finds a new program of `who`.
    fn new_child(&self, who: u64, number: u64) -> Result<(), Error> {
        match self.programs.get(&number) {
            Some(program) if program.creator == who => match program.life {
                Life::New => Ok(()),
                _ => Err(Error::NotAllowed),
            },
            _ => Err(Error::NotFound),
        }
    }

    /// What a request leads to.
    pub(super) fn request(
        &mut self,
        who: u64,
        message: &Message,
        arrived: Option<Arrived>,
    ) -> Effects {
        let mut effects = Effects::default();
        let answer = if self.running().contains(&who) {
            self.program(who).waits = None;
            self.carry_out(who, message, arrived, &mut effects)
        } else {
            Some(Err(Error::Gone))
        };
        if let Some(answer) = answer {
            effects.answers.insert(who, answer);
        }
        effects.signals.sort_unstable();
        effects
    }

    /// Returns the answer to the request itself, or `None` if it is kept.
    fn carry_out(
        &mut self,
        who: u64,
        message: &Message,
        arrived: Option<Arrived>,
        effects: &mut Effects,
    ) -> Option<Expected> {
        if message.label >> 16 == 1 {
            return Some(self.memory(who, message));
        }
        let request = match Request::decode(message) {
            Ok(request) => request,
            Err(error) => return Some(Err(error)),
        };
        let nothing = Ok(([0; 4], None));
        let is_none = |name: &Name| name.as_str() == "programs" || name.as_str() == "print";
        Some(match request {
            Request::Describe => Ok(([2, 1, 0, 0], None)),
            Request::Create {
                limit,
                priority,
                avx512,
            } => {
                let own = &self.programs[&who];
                let (limit, priority) = (limit.get(), priority.get());
                let has_room = match self.room {
                    Some(room) => self.objects().len() < room,
                    None => self.memory_says != Some(Err(Error::OutOfMemory)),
                };
                if !self.may_connect(who, "programs")
                    || limit > own.limit
                    || priority > own.priority
                {
                    Err(Error::NotAllowed)
                } else if avx512 && !self.avx512 {
                    Err(Error::NotFound)
                } else if self.programs.len() == 128 {
                    Err(Error::LimitReached)
                } else if !has_room {
                    Err(Error::OutOfMemory)
                } else {
                    Ok(([self.add(who, limit, priority), 0, 0, 0], None))
                }
            }
            Request::Fill {
                program, source, ..
            } => self.new_child(who, program).and_then(|()| {
                if self.room.is_none() {
                    let answer = self.memory_says.expect("an answer");
                    // The other errors count before those of the memory server.
                    match answer {
                        Err(
                            Error::NotFound
                            | Error::AlreadyExists
                            | Error::LimitReached
                            | Error::OutOfMemory,
                        ) => {}
                        _ => assert_eq!(answer, nothing),
                    }
                    answer
                } else if source.get() == NO_SOURCE {
                    Err(Error::NotFound)
                } else {
                    nothing
                }
            }),
            Request::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.map_or(0, |program| program.get());
                let text = name.as_str();
                let connect = permission != Permission::Offer;
                let offer = permission != Permission::Connect;
                let may_offer = self.may_offer(who, text);
                let may_connect = may_offer || self.may_connect(who, text);
                if let Err(error) = self.new_child(who, program) {
                    Err(error)
                } else if (offer && !may_offer) || (connect && !may_connect) {
                    Err(Error::NotAllowed)
                } else {
                    let names = &mut self.program(program).names;
                    if names.len() == 16 && !names.contains_key(text) {
                        Err(Error::LimitReached)
                    } else {
                        let entry = names.entry(text.to_string()).or_default();
                        *entry = (entry.0 || connect, entry.1 || offer);
                        nothing
                    }
                }
            }
            Request::Begin { program, .. } => self.new_child(who, program).and_then(|()| {
                self.program(program).life = Life::Running;
                nothing
            }),
            Request::Exit { code } => {
                self.end(who, Ending::Exited { code }, effects);
                Err(Error::Gone)
            }
            Request::Stop { program } => match self.new_child(who, program) {
                Err(Error::NotFound) => Err(Error::NotFound),
                _ => {
                    self.end(program, Ending::Stopped, effects);
                    nothing
                }
            },
            Request::Wait { program } => {
                let program = program.map_or(0, core::num::NonZero::get);
                let children = self.children(who);
                if program == 0 {
                    let is_new = |child: &u64| self.programs[child].life == Life::New;
                    if children.iter().all(is_new) {
                        return Some(Err(Error::NotFound));
                    }
                } else if !children.contains(&program) {
                    return Some(Err(Error::NotFound));
                } else if self.programs[&program].life == Life::New {
                    return Some(Err(Error::NotAllowed));
                }
                let result = self.result(who, program);
                if result.is_none() {
                    self.program(who).waits = Some(Waits::End(program));
                }
                return result;
            }
            Request::Make { kind } => {
                let objects = &mut self.program(who).objects;
                let index = objects.len();
                if index == 32 {
                    Err(Error::LimitReached)
                } else {
                    objects.push(kind);
                    let kind = kind.number();
                    Ok((
                        [0; 4],
                        Some(Given::Object {
                            of: who,
                            index,
                            kind,
                        }),
                    ))
                }
            }
            Request::Offer { name } => {
                let text = name.as_str();
                if !self.may_offer(who, text) {
                    Err(Error::NotAllowed)
                } else if self.server(text).is_some() {
                    Err(Error::AlreadyExists)
                } else if self.programs[&who].services.len() == 4 {
                    Err(Error::LimitReached)
                } else {
                    self.program(who).services.insert(text.to_string());
                    for client in self.waiting() {
                        let waits = self.programs[&client].waits.clone();
                        if waits == Some(Waits::Service(text.to_string())) {
                            self.program(client).waits = None;
                            let answer = self.connect(client, text);
                            effects.answers.insert(client, answer);
                        }
                    }
                    Ok(([0; 4], Some(Given::Endpoint { of: who })))
                }
            }
            Request::Connect { name } => self.connect(who, name.as_str()),
            Request::ConnectLater { name } => match self.connect(who, name.as_str()) {
                Err(Error::NotFound) if !is_none(&name) => {
                    let service = Waits::Service(name.as_str().to_string());
                    self.program(who).waits = Some(service);
                    return None;
                }
                answer => answer,
            },
            Request::Listen { .. } => match arrived {
                Some(Arrived::Notification(number)) if !self.revoked.contains(&number) => {
                    self.program(who).notification = Some(number);
                    self.signal(who, effects);
                    nothing
                }
                _ => Err(Error::InvalidArgument(Argument::Capability)),
            },
            Request::Watch { program } => {
                let knows = self.knows(who, program);
                let own = self.program(who);
                if !knows {
                    Err(Error::NotFound)
                } else if !own.watched.contains(&program)
                    && own.watched.len() + own.news.len() == 128
                {
                    Err(Error::LimitReached)
                } else {
                    own.watched.insert(program);
                    nothing
                }
            }
            Request::NextGone => {
                let next = self.program(who).news.pop_front();
                Ok(([next.unwrap_or(0), 0, 0, 0], None))
            }
            Request::Print { text } => {
                if self.may_connect(who, "print") {
                    effects.printed.push_str(text.as_str());
                    nothing
                } else {
                    Err(Error::NotAllowed)
                }
            }
        })
    }

    /// What the memory server answers.
    fn memory(&self, who: u64, message: &Message) -> Expected {
        let request = MemoryRequest::decode(message)?;
        let limit = self.programs[&who].limit;
        if self.room.is_none() {
            let answer = self.memory_says.expect("an answer");
            match (request, answer) {
                (MemoryRequest::Share { program, .. }, Ok(_)) => {
                    assert!(self.knows(who, program), "{who} shares with {program}");
                }
                (MemoryRequest::Usage, _) => {
                    let used = answer.unwrap().0[0];
                    assert!((80..=limit).contains(&used));
                    assert_eq!(answer, Ok(([used, limit, 0, 0], None)));
                }
                _ => assert_ne!(answer, Err(Error::Gone)),
            }
            return answer;
        }
        match request {
            MemoryRequest::Describe => Ok(([1, 1, 0, 0], None)),
            MemoryRequest::Usage => Ok(([80, limit, 0, 0], None)),
            MemoryRequest::Share { program, .. } if self.knows(who, program) => {
                // The place of the other program, which the model does not know.
                Ok(([program, 0, 0, 0], None))
            }
            MemoryRequest::Share { .. } => Err(Error::NotFound),
            _ => Err(Error::LimitReached),
        }
    }

    /// What a fault leads to. `resumed` is whether the program really continues, which only
    /// the real memory server decides.
    pub(super) fn fault(&mut self, who: u64, words: [u64; 4], resumed: bool) -> Effects {
        let mut effects = Effects::default();
        let [fault, address, _, instruction] = words;
        if !self.running().contains(&who) {
            return effects;
        }
        let is_allowed = match self.room {
            Some(_) => address >= FORBIDDEN,
            None => resumed,
        };
        if fault == 14 && is_allowed {
            effects.resumed.push(who);
            return effects;
        }
        let address = if fault == 14 { address } else { 0 };
        let how = 2 + 256 * fault;
        let ending = Ending::from_words([how, address, instruction]).unwrap();
        self.end(who, ending, &mut effects);
        effects.signals.sort_unstable();
        effects
    }
}
