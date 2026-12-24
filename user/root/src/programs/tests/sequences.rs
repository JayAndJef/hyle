//! Random sequences of requests, faults and ends from many programs. After each step, the
//! process server must have done what the model says, and no more.

use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

use proptest::prelude::*;
use protocol::programs::{ObjectKind, Permission, Request};
use protocol::{Badge, Message, Name, TypedRequest};

use super::fake::Arrived;
use super::model::{Effects, Life, Model};
use super::{EXIT, LISTEN, World, allow, begin, connect, connect_later, create, number, offer};
use super::{PAGES, wait};

/// One step: what happens, and random numbers that choose the details.
#[derive(Clone, Debug)]
struct Step {
    what: What,
    who: u8,
    dice: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
enum What {
    /// `create`, up to three times `allow`, and `begin`.
    Spawn,
    /// `create` alone, with random arguments.
    Create,
    Allow,
    Begin,
    Fill,
    Stop,
    Exit,
    Wait,
    WaitAny,
    Make,
    MakeMany,
    Offer,
    Connect,
    ConnectLater,
    Listen,
    TakeBack,
    Watch,
    NextGone,
    Print,
    Share,
    /// Any label and words.
    Anything,
    PageFault,
    Crash,
    EndInit,
}

fn steps(length: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Step>> {
    let what = prop_oneof![
        8 => Just(What::Spawn),
        4 => Just(What::Create),
        3 => Just(What::Allow),
        2 => Just(What::Begin),
        1 => Just(What::Fill),
        4 => Just(What::Stop),
        4 => Just(What::Exit),
        4 => Just(What::Wait),
        4 => Just(What::WaitAny),
        2 => Just(What::Make),
        1 => Just(What::MakeMany),
        8 => Just(What::Offer),
        8 => Just(What::Connect),
        5 => Just(What::ConnectLater),
        4 => Just(What::Listen),
        2 => Just(What::TakeBack),
        8 => Just(What::Watch),
        4 => Just(What::NextGone),
        1 => Just(What::Print),
        2 => Just(What::Share),
        3 => Just(What::Anything),
        1 => Just(What::PageFault),
        2 => Just(What::Crash),
    ];
    let what = prop_oneof![300 => what, 1 => Just(What::EndInit)];
    let step = (what, any::<u8>(), any::<[u8; 4]>());
    let step = step.prop_map(|(what, who, dice)| Step { what, who, dice });
    proptest::collection::vec(step, length)
}

/// The process server and its model, side by side.
struct Run {
    world: World,
    model: Model,
}

/// Picks one of these, if there is any.
fn one_of(from: &[u64], dice: u8) -> Option<u64> {
    from.get(usize::from(dice).checked_rem(from.len())?)
        .copied()
}

/// The names of real services that most steps are about.
const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];

const PERMISSIONS: [Permission; 3] = [
    Permission::Connect,
    Permission::Offer,
    Permission::ConnectAndOffer,
];

impl Run {
    fn new(free: u64, avx512: bool) -> Self {
        let mut world = World::empty(free, avx512);
        world.boot();
        let model = Model::new(free, avx512);
        Self { world, model }
    }

    /// Picks a program: mostly one that runs, and sometimes any number.
    fn any_program(&self, dice: u8) -> u64 {
        match one_of(&self.model.running(), dice) {
            Some(running) if dice < 224 => running,
            _ => u64::from(dice) % (self.model.next + 2),
        }
    }

    /// Picks a program that `who` can name in a request, and sometimes any other.
    fn child_of(&self, who: u64, dice: u8, life: Option<Life>) -> u64 {
        let mut children = self.model.children(who);
        if let Some(life) = life
            && dice.is_multiple_of(8)
        {
            children.retain(|child| self.model.programs[child].life == life);
        }
        match one_of(&children, dice / 2) {
            Some(child) if dice < 232 => child,
            _ => self.any_program(dice),
        }
    }

    fn name(&self, dice: u8) -> Name {
        let reserved = ["programs", "print"];
        let mut names = NAMES.into_iter().chain(reserved);
        let text = match names.nth(usize::from(dice % 10)) {
            Some(text) => String::from(text),
            None => {
                let owner = self.any_program(dice / 10);
                let start = ["", "", "", "+", "0"][usize::from(dice / 10 % 5)];
                format!("{start}{owner}/x")
            }
        };
        Name::new(&text).unwrap()
    }

    /// Picks a name, mostly one for which `is_good` holds.
    fn good_name(&self, dice: u8, is_good: impl Fn(&str) -> bool) -> Name {
        let mut good = NAMES.into_iter().filter(|name| is_good(name));
        let count = good.clone().count();
        match usize::from(dice / 8).checked_rem(count) {
            Some(index) if !dice.is_multiple_of(8) => Name::new(good.nth(index).unwrap()).unwrap(),
            _ => self.name(dice),
        }
    }

    /// Picks who does this: mostly somebody for whom it can succeed.
    fn who(&self, step: &Step) -> u64 {
        let mut running = self.model.running();
        let can_connect = |who: &u64, is_offered: bool| {
            NAMES.iter().any(|name| {
                self.model.may_connect(*who, name)
                    && self.model.server(name).is_some() == is_offered
                    && self.model.server(name) != Some(*who)
            })
        };
        if !step.who.is_multiple_of(4) {
            running.retain(|who| match step.what {
                What::Spawn | What::Create => self.model.may_connect(*who, "programs"),
                What::Allow | What::Begin | What::Stop | What::Wait | What::WaitAny => {
                    !self.model.children(*who).is_empty()
                }
                // Half of those that end by themselves have created others.
                What::Exit | What::Crash => {
                    let has_children = !self.model.children(*who).is_empty();
                    *who != 1 && (has_children || step.who.is_multiple_of(2))
                }
                What::Connect => can_connect(who, true),
                What::ConnectLater => can_connect(who, false),
                _ => true,
            });
        }
        let who = one_of(&running, step.who / 4).filter(|_| step.who < 240);
        who.unwrap_or_else(|| self.any_program(step.who)).max(1)
    }

    fn step(&mut self, step: &Step) {
        let [first, second, third, fourth] = step.dice;
        let who = self.who(step);
        match step.what {
            What::Spawn => {
                // A child of a child needs a limit and a priority that are not above these.
                let limit = 80 + u64::from(second % 4) / 3;
                self.ask(who, &create(limit, u64::from(third % 4) / 3));
                let created = self.model.next - 1;
                let rounds = [(first, second), (second, third), (third, fourth)];
                for (what, dice) in rounds {
                    let what = PERMISSIONS[usize::from(what % 3)];
                    let name = self.name(dice);
                    self.ask(who, &allow(created, what, name.as_str()));
                }
                if first.is_multiple_of(2) {
                    self.ask(who, &allow(created, Permission::Connect, "programs"));
                }
                self.ask(who, &begin(created));
            }
            What::Create => {
                let mut request = match fourth % 4 {
                    0 => create(80 + u64::from(first), u64::from(second % 63)),
                    _ => create(80, 0),
                };
                if let Request::Create { avx512, .. } = &mut request {
                    *avx512 = third.is_multiple_of(4);
                }
                self.ask(who, &request);
            }
            What::Allow => {
                let child = self.child_of(who, first, Some(Life::New));
                let what = PERMISSIONS[usize::from(second % 3)];
                let name = self.name(third);
                self.ask(who, &allow(child, what, name.as_str()));
            }
            What::Begin => {
                let child = self.child_of(who, first, Some(Life::New));
                self.ask(who, &begin(child));
            }
            What::Fill => {
                let child = self.child_of(who, first, Some(Life::New));
                let source = 4096 * u64::from(second % 3);
                self.words(who, 0x2_0011, [child, 0x1_0000, source, 1 << 32 | 1]);
            }
            What::Stop => {
                let child = self.child_of(who, first, Some(Life::Running));
                self.ask(who, &Request::Stop { program: child });
            }
            What::Exit if who == 1 => {}
            What::Exit => self.ask(who, &Request::Exit { code: first.into() }),
            What::Wait => {
                let child = self.child_of(who, first, Some(Life::Running));
                self.ask(who, &wait(child));
            }
            // `init` waits often, so that it does when it gets the programs of another.
            What::WaitAny if step.who.is_multiple_of(2) => self.ask(1, &wait(0)),
            What::WaitAny => self.ask(who, &wait(0)),
            What::Make | What::MakeMany => {
                let count = match step.what {
                    What::MakeMany => 12,
                    _ => 1,
                };
                for index in 0..count {
                    let kind = match (first ^ index) % 2 {
                        0 => ObjectKind::Notification,
                        _ => ObjectKind::Reply,
                    };
                    self.ask(who, &Request::Make { kind });
                }
            }
            What::Offer => {
                let is_running = self.model.running().contains(&who);
                let name =
                    self.good_name(first, |name| is_running && self.model.may_offer(who, name));
                self.ask(who, &offer(name.as_str()));
            }
            What::Connect => {
                let is_running = self.model.running().contains(&who);
                let name = self.good_name(first, |name| {
                    let is_offered = self.model.server(name).is_some();
                    is_running && is_offered && self.model.may_connect(who, name)
                });
                self.ask(who, &connect(name.as_str()));
            }
            What::ConnectLater => {
                let is_running = self.model.running().contains(&who);
                let name = self.good_name(first, |name| {
                    let is_offered = self.model.server(name).is_some();
                    is_running && !is_offered && self.model.may_connect(who, name)
                });
                self.ask(who, &connect_later(name.as_str()));
            }
            What::Listen => {
                let arrived = match first % 8 {
                    0 => None,
                    1 => Some(Arrived::Useless),
                    _ => Some(self.notification(who, second)),
                };
                self.message(who, LISTEN.encode(), arrived);
            }
            What::TakeBack => {
                let kept = self.model.notifications();
                let kept: Vec<u64> = kept.into_values().collect();
                if let Some(notification) = one_of(&kept, first) {
                    self.model.revoked.insert(notification);
                    self.world.machine.revoked.insert(notification);
                }
            }
            What::Watch => {
                let servers = self.model.programs.get(&who).map(|own| &own.servers);
                let servers: Vec<u64> = servers.into_iter().flatten().copied().collect();
                let program = match first % 3 {
                    0 => one_of(&servers, second),
                    1 => Some(self.child_of(who, second, None)),
                    _ => None,
                };
                let program = program.unwrap_or_else(|| self.any_program(second));
                self.ask(who, &Request::Watch { program });
            }
            What::NextGone => self.ask(who, &Request::NextGone),
            What::Print => self.words(who, 0x2_001e, [u64::from(first), 0, 0, 0]),
            What::Share => {
                let program = self.any_program(first);
                self.words(who, 0x1_0012, [0x1_0000, 1 << 32 | 1, program, 0]);
            }
            What::Anything => {
                let protocol = u64::from(first % 4);
                let label = protocol << 16 | u64::from(second % 36);
                let words = [first, second, third, fourth].map(|dice| match dice % 4 {
                    0 | 1 => 0,
                    2 => u64::from(dice / 16),
                    _ => u64::MAX - u64::from(dice),
                });
                // Not the end of `init`, because the sequence would end with it.
                if label != 0x2_0014 || who != 1 {
                    let arrived = third.is_multiple_of(3).then_some(Arrived::Useless);
                    let words = Message {
                        label,
                        words,
                        capability: None,
                    };
                    self.message(who, words, arrived);
                }
            }
            What::PageFault => {
                let address = 0x1000 + u64::from(first);
                self.fault(who, [14, address, u64::from(second), 0x5000]);
            }
            What::Crash if who == 1 => {}
            What::Crash => {
                let fault = u64::from(first % 20);
                self.fault(who, [fault, u64::from(second), 0, third.into()]);
            }
            What::EndInit => self.ask(1, &EXIT),
        }
    }

    /// Makes a new Notification of `who`, or sometimes of another program.
    fn notification(&mut self, who: u64, dice: u8) -> Arrived {
        let owner = match dice % 4 {
            0 => self.any_program(dice),
            _ => who,
        };
        self.world.next_notification += 1;
        let notification = self.world.next_notification;
        self.world.machine.owners.insert(notification, owner);
        self.model.own(notification, owner);
        if self.model.revoked.contains(&notification) {
            self.world.machine.revoked.insert(notification);
        }
        Arrived::Notification(notification)
    }

    fn ask(&mut self, who: u64, request: &Request) {
        // Every fourth capability that nobody has asked for is one.
        let arrived = who.is_multiple_of(4).then_some(Arrived::Useless);
        self.message(who, request.encode(), arrived);
    }

    fn words(&mut self, who: u64, label: u64, words: [u64; 4]) {
        let message = Message {
            label,
            words,
            capability: None,
        };
        self.message(who, message, None);
    }

    fn message(&mut self, who: u64, mut message: Message, arrived: Option<Arrived>) {
        message.capability = arrived.map(|_| super::LAST_SLOT);
        let is_share = message.label == 0x1_0012;
        let mut expected = self.model.request(who, &message, arrived);
        self.world
            .handle(Badge::Request(number(who)), message, arrived);
        if is_share && let Some(Ok((words, _))) = expected.answers.get_mut(&who) {
            // The answer holds the place, which only the process server knows.
            let table = &self.world.programs.table;
            let place = table.running(words[0]).expect("a program");
            words[0] = u64::try_from(place.index()).unwrap();
        }
        self.compare(&expected);
    }

    fn fault(&mut self, who: u64, words: [u64; 4]) {
        let expected = self.model.fault(who, words);
        self.world.fault(who, words);
        self.compare(&expected);
    }

    /// Compares what has happened, and what is left.
    fn compare(&self, expected: &Effects) {
        let world = &self.world;
        let answers = world.last.iter().map(|(who, (message, given))| {
            let answer = match protocol::Error::decode(message) {
                Some(error) => Err(error),
                None => {
                    assert_eq!(message.label, 0);
                    Ok((message.words, *given))
                }
            };
            (*who, answer)
        });
        let mut signals = world.machine.signals.clone();
        signals.sort_unstable();
        let effects = Effects {
            answers: answers.collect(),
            signals,
            resumed: world.answers.resumed.clone(),
            printed: world.machine.printed.clone(),
        };
        assert_eq!(effects, *expected);
        assert_eq!(world.answers.open, self.model.waiting());
        assert_eq!(world.programs.init_ending(), self.model.init_ending);

        // The kernel has what the model says, and nothing else.
        let machine = &world.machine;
        let mut objects = self.model.objects();
        for (place, _) in machine.objects.keys() {
            *objects.get_mut(&machine.endpoints[place]).unwrap() -= 1;
        }
        assert!(objects.values().all(|count| *count == 0));
        let threads: BTreeSet<u64> = machine
            .threads
            .values()
            .map(|thread| thread.new.number.get())
            .collect();
        assert!(objects.keys().eq(threads.iter()));
        let connections = machine.connections.values();
        let connections = connections.map(|(server, badge)| (*badge, machine.endpoints[server]));
        let connections: BTreeSet<(u64, u64)> = connections.collect();
        let programs = self.model.programs.iter();
        let wanted = programs.flat_map(|(client, program)| {
            let servers = program.servers.iter();
            servers.map(|server| (*client, *server))
        });
        assert_eq!(connections, wanted.collect::<BTreeSet<_>>());
        let kept = machine.kept.iter();
        let kept = kept.map(|(place, number)| (machine.endpoints[place], *number));
        assert_eq!(kept.collect::<BTreeMap<_, _>>(), self.model.notifications());
    }

    /// Ends `init`, if it still runs. Then nothing may be left.
    fn finish(mut self, free: u64) {
        if !self.world.programs.is_over() {
            self.ask(1, &EXIT);
        }
        assert!(self.world.programs.is_over());
        assert_eq!(self.world.memory.free, free);
        let machine = &self.world.machine;
        assert!(machine.threads.is_empty() && machine.roots.is_empty());
        assert!(machine.endpoints.is_empty() && machine.objects.is_empty());
        assert!(machine.connections.is_empty() && machine.kept.is_empty());
        assert!(self.world.answers.open.is_empty());
        // Whoever still asks gets `Gone`.
        self.ask(1, &EXIT);
        self.ask(self.model.next, &Request::NextGone);
    }
}

/// How often a test runs. `ROOT_CASES` can ask for more.
fn cases(default: u32) -> ProptestConfig {
    let wanted = std::env::var("ROOT_CASES").ok();
    let cases = wanted.and_then(|wanted| wanted.parse().ok());
    ProptestConfig {
        cases: cases.unwrap_or(default),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(cases(400))]

    /// Little RAM makes `create` fail with `OutOfMemory`.
    #[test]
    fn few_programs_behave_like_the_model(
        steps in steps(1..150),
        room in 4_u64..20,
        avx512: bool,
    ) {
        let free = room * 80 + 7;
        let mut run = Run::new(free, avx512);
        for step in &steps {
            run.step(step);
        }
        run.finish(free);
    }
}

proptest! {
    #![proptest_config(cases(20))]

    /// With nearly 128 programs at the start, the table is often full.
    #[test]
    fn many_programs_behave_like_the_model(steps in steps(1..100), crowd in 118_u64..128) {
        let mut run = Run::new(PAGES, false);
        for index in 0..crowd {
            run.ask(1, &create(100, 5));
            if index % 8 != 0 {
                let number = run.model.next - 1;
                run.ask(1, &allow(number, Permission::ConnectAndOffer, "a"));
                run.ask(1, &begin(number));
            }
        }
        for step in &steps {
            run.step(step);
        }
        run.finish(PAGES);
    }
}
