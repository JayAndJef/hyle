//! What must be true whatever the network does and whoever ends. The rules look at the list of
//! all that has happened, and at nothing inside of `init`. Each comes from a sentence of
//! `docs/spec/init.md`, which stands above it in quotes, or from a page that it names.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use protocol::pci::Place;
use protocol::programs::{self, Permission, ProgramState};
use protocol::{ProgramNumber, log};
use runtime::either::Either;
use runtime::stand_in::root::RootStandIn;

use crate::computer::{Computer, DISK, Event, FILES, How, Setup, USELESS, areas};

/// Everybody who runs when nothing is missing, without devices and the network. The first four do
/// so without a screen too.
const ALWAYS: [&str; 15] = [
    "clock",
    "files",
    "log",
    "power",
    "pipes",
    "keyboard",
    "screen",
    "shell/1",
    "shell/2",
    "shell/3",
    "shell/4",
    "terminal/1",
    "terminal/2",
    "terminal/3",
    "terminal/4",
];

pub const CARD: &str = "virtio-net";

/// "The reset has 10 seconds instead of 30", and by how much `init` may miss that. It looks every
/// 10 ms.
const PATIENCE: u64 = 10_000;
const SLACK: u64 = 50;

/// "If a program crashes 5 times within one minute".
const MOST: usize = 5;
const MINUTE: u64 = 60_000;

/// "In this order": the priorities say nothing about it, but the table does.
const ORDER: [&str; 3] = FILES;

/// Those with which a program is stopped, from the table under "When a program ends".
fn causes(name: &str) -> Vec<String> {
    let (kind, number) = name.split_once('/').unwrap_or((name, ""));
    let mut causes = match kind {
        CARD | "usb" | "disk" => vec!["pci"],
        "screen" => vec!["keyboard"],
        "terminal" => vec!["keyboard", "screen"],
        "shell" => vec!["files", "pipes", "keyboard", "screen"],
        _ => Vec::new(),
    };
    let own = format!("terminal/{number}");
    if kind == "shell" {
        causes.push(&own);
    }
    causes.into_iter().map(str::to_owned).collect()
}

/// One thing that has happened.
#[derive(Clone, Debug)]
enum Step {
    Event(Event),
    Request(ProgramNumber, programs::Request),
}

/// Everything in its order. The requests of the tests themselves are left out.
fn steps(computer: &Computer) -> Vec<Step> {
    let notes = computer.notes.borrow();
    let root = computer.root.server();
    let mut events = notes.events.iter().peekable();
    let mut steps = Vec::new();
    for (index, (client, request)) in root.requests().iter().enumerate() {
        while let Some((_, event)) = events.next_if(|(at, _)| *at <= index) {
            steps.push(Step::Event(event.clone()));
        }
        if let Either::Second(request) = request {
            steps.push(Step::Request(*client, *request));
        }
    }
    steps.extend(events.map(|(_, event)| Step::Event(event.clone())));
    steps
}

/// One program that `init` has made.
#[derive(Clone, Debug, Default)]
struct Program {
    name: String,
    has_begun: bool,
    is_alive: bool,
    /// The code with which it has ended by itself.
    code: Option<u64>,
    /// Those that have ended since it has begun.
    ended_since: BTreeSet<String>,
    /// If it is a driver that has run, for what, and since when.
    how: Option<(How, u64)>,
    /// When the disk has ended during this reset, if `init` had to start it again.
    without_disk: Option<u64>,
}

/// What the rules know about the card.
#[derive(Clone, Debug, Default)]
struct Card {
    /// The drivers into whose RAM it can perhaps still write.
    risky: BTreeSet<ProgramNumber>,
    /// Whether it must be reset before a driver serves.
    needs_reset: bool,
    /// Whether the last reset has failed.
    has_failed: bool,
    /// Whether `init` has switched it off since the last end of a driver.
    is_back: bool,
    /// Whether its driver must stay stopped.
    is_over: bool,
    /// Whether nobody can say that, because two things have happened at once.
    is_unsure: bool,
    /// Who has it at `pci`.
    owner: Option<ProgramNumber>,
}

/// What the rules remember while they go through the list.
struct Judge<'a> {
    setup: &'a Setup,
    now: u64,
    programs: BTreeMap<ProgramNumber, Program>,
    /// The names of all that have ever begun.
    began: BTreeSet<String>,
    /// The last of [`ORDER`] that has begun since `init` has heard of an end.
    last_in_order: usize,
    card: Card,
    /// When programs have ended by themselves, by name. A driver counts only if it served.
    ends: BTreeMap<String, Vec<u64>>,
    /// Those that are crashes for sure, and of which `init` has heard, each with that time too.
    crashes: BTreeMap<String, Vec<(u64, u64)>>,
    /// The USB controllers that could not be reset.
    broken: BTreeSet<String>,
    /// Whether `random` has ended with the code 2, and whether `init` knows that.
    is_bad: bool,
    knows_bad: bool,
    /// Whether `init` knows that the disk has no driver.
    misses_disk: bool,
    /// The shells of which `init` knows that they do not run.
    missing_shells: BTreeSet<String>,
    must_be_free: BTreeSet<ProgramNumber>,
    problems: Vec<String>,
}

impl<'a> Judge<'a> {
    fn new(setup: &'a Setup) -> Self {
        Self {
            setup,
            now: 0,
            programs: BTreeMap::new(),
            began: BTreeSet::new(),
            last_in_order: 0,
            card: Card::default(),
            ends: BTreeMap::new(),
            crashes: BTreeMap::new(),
            broken: BTreeSet::new(),
            is_bad: false,
            knows_bad: false,
            misses_disk: false,
            missing_shells: BTreeSet::new(),
            must_be_free: BTreeSet::new(),
            problems: Vec::new(),
        }
    }

    fn demand(&mut self, is_right: bool, rule: &str) {
        if !is_right {
            self.problems.push(format!("at {} ms: {rule}", self.now));
        }
    }

    /// Whether so many of these times lie within one minute. `slack` makes the minute shorter or
    /// longer.
    fn are_many(times: &[u64], minute: u64) -> bool {
        let mut windows = times.windows(MOST);
        windows.any(|window| window[MOST - 1] - window[0] < minute)
    }

    /// Whether `init` may have left this program stopped, because it has ended too often.
    fn can_be_given_up(&self, name: &str) -> bool {
        let ends = self.ends.get(name);
        ends.is_some_and(|ends| Self::are_many(ends, MINUTE + SLACK))
            || causes(name)
                .iter()
                // "If `files` crashes too often with a disk, `init` starts it once more without
                // one. […] If `pipes` is left stopped, the shells go on".
                .any(|cause| cause != "pipes" && self.can_be_given_up(cause))
    }

    /// Whether `init` must have done so.
    fn must_be_given_up(&self, name: &str) -> bool {
        let Some(crashes) = self.crashes.get(name) else {
            return false;
        };
        let ended: Vec<_> = crashes.iter().map(|(ended, _)| *ended).collect();
        let heard: Vec<_> = crashes.iter().map(|(_, heard)| *heard).collect();
        // `init` can count from the end or from the moment in which it hears of it.
        [ended, heard]
            .iter()
            .all(|times| Self::are_many(times, MINUTE - SLACK))
    }

    fn go(&mut self, step: &Step) {
        match step {
            Step::Event(event) => self.event(event),
            Step::Request(client, request) if *client == ProgramNumber::INIT => {
                self.request(request);
            }
            Step::Request(client, programs::Request::Exit { code }) => self.exit(*client, *code),
            Step::Request(..) => {}
        }
    }

    fn event(&mut self, event: &Event) {
        match event {
            Event::Time(now) => self.now = *now,
            Event::PciRuns => {
                // "`pci` | `disk`, `virtio-net` and all `usb`, because nobody can switch their
                // devices off otherwise".
                let mut programs = self.programs.values();
                let is_quiet = programs.all(|program| !program.is_alive || program.how.is_none());
                self.demand(is_quiet, "a driver outlives `pci`");
                self.card.owner = None;
                self.card.is_back = false;
            }
            Event::HandOver(place, program) if self.is_a_card(*place) => {
                let is_right = self.setup.used() == Some(*place);
                self.demand(is_right, "a card is handed over that Hyle must not use");
                self.card.owner = Some(*program);
            }
            Event::TakeBack(place) if self.is_a_card(*place) => {
                let is_right = self.setup.used() == Some(*place);
                self.demand(is_right, "a card is taken back that Hyle must not use");
                self.card.owner = None;
                self.card.is_back = true;
            }
            Event::DriverRuns {
                place,
                program,
                how,
                name,
                words,
            } => {
                let now = self.now;
                let entry = self.programs.entry(*program).or_default();
                entry.how = Some((*how, now));
                if self.is_a_card(*place) {
                    self.demand(name == CARD, "a card has the driver of something else");
                    self.driver_runs(*program, *how, words);
                }
            }
            Event::HandOver(..) | Event::TakeBack(_) | Event::FilesRuns => {}
            Event::Quiet => {
                // "`init` stops `net`, stops `virtio-net` and resets its card".
                let knows = self.knows_bad || !self.is_bad;
                self.demand(knows, "`init` has not heard of the code 2");
            }
        }
    }

    fn is_a_card(&self, place: Place) -> bool {
        self.setup.cards.iter().any(|card| card.place == place)
    }

    fn driver_runs(&mut self, program: ProgramNumber, how: How, words: &[String]) {
        let count = |name: &str| words.iter().filter(|word| word.starts_with(name)).count();
        let has = |word: &str| words.iter().any(|other| other == word);
        // network-cards.md: "`limited` | As for `disk`", which is "`yes`: an IOMMU translates
        // every address". And `no` is built in.
        let is_right = count("limited=") <= 1 && has("limited=yes") == self.setup.is_limited;
        self.demand(is_right, "the driver hears nothing true about the IOMMU");
        let before = self.card.clone();
        self.card.needs_reset &= how == How::Serve;
        self.card.has_failed = false;
        self.card.is_back = false;
        self.card.risky.insert(program);
        match how {
            How::Serve => {
                self.demand(!before.is_over, "the driver starts, but must stay stopped");
                self.demand(
                    !before.needs_reset,
                    "the driver starts at a card that was not reset",
                );
                self.demand(!self.knows_bad, "the driver starts without random numbers");
                // "`interrupt` | The number of its interrupt".
                let interrupt = self.setup.interrupt;
                // 137 is built in on both sides.
                let is_right = has(&format!("interrupt={interrupt}"))
                    || count("interrupt=") == 0 && interrupt == 137;
                self.demand(is_right, "the driver does not hear its interrupt");
            }
            // "`init` calls `take_back` at `pci`. If `pci` has ended too, it does so as soon as
            // the new one runs."
            How::Reset => self.demand(before.is_back, "a reset without `take_back`"),
        }
    }

    fn request(&mut self, request: &programs::Request) {
        let number = |program: u64| ProgramNumber::new(program).unwrap();
        match request {
            programs::Request::SetName { program, name } => {
                let entry = self.programs.entry(number(*program)).or_default();
                name.as_str().clone_into(&mut entry.name);
            }
            programs::Request::Begin { program, .. } => self.begin(number(*program)),
            programs::Request::Stop { program } => self.stopped(number(*program)),
            programs::Request::Wait {
                program: Some(program),
            } => self.heard(number(program.get())),
            programs::Request::DeviceIsOff { program } => self.is_off(number(*program)),
            // "`init` starts `random`, `net` and `virtio-net`, and waits for none of them […].
            // `init` also never asks `net` anything."
            programs::Request::Connect { name } | programs::Request::ConnectLater { name } => {
                let services = ["random", "network", "network-listen", "network-cards"];
                let is_right = !services.contains(&name.as_str());
                self.demand(is_right, "`init` asks for a service of the network");
            }
            _ => {}
        }
    }

    fn begin(&mut self, number: ProgramNumber) {
        let program = self.programs.entry(number).or_default();
        program.has_begun = true;
        program.is_alive = true;
        let name = program.name.clone();
        self.began.insert(name.clone());
        self.missing_shells.remove(&name);
        if name == "disk" {
            self.misses_disk = false;
        }
        let Some(place) = ORDER.iter().position(|other| *other == name) else {
            return;
        };
        let is_right = if name == "random" {
            self.setup.wants_random()
        } else {
            self.setup.used().is_some()
        };
        self.demand(is_right, &format!("`{name}` starts without a card"));
        // "As soon as the shells have started".
        let is_shell = |name: &String| name.starts_with("shell/");
        let shells = self.began.iter().filter(|name| is_shell(name)).count();
        let has_shells = shells == 4 || self.setup.refused.is_some();
        self.demand(has_shells, &format!("`{name}` starts before the shells"));
        // "Then `init` starts all of them again, in the order above." The driver counts only when
        // it serves, and not when it resets its card.
        self.demand(
            place >= self.last_in_order,
            &format!("`{name}` starts too late"),
        );
        // "So it starts `disk` again before everything else".
        let is_right = !self.misses_disk || self.can_be_given_up("disk");
        self.demand(is_right, &format!("`{name}` starts before `disk`"));
        if name != CARD || !self.card.needs_reset {
            self.last_in_order = place;
        }
        // The shells come before all three in this order.
        let missing = self.missing_shells.clone();
        let is_right = missing.iter().all(|shell| self.can_be_given_up(shell));
        self.demand(
            is_right || self.setup.refused.is_some(),
            &format!("`{name}` starts before {missing:?}"),
        );
        if name != CARD {
            // "leaves all three stopped until the computer restarts".
            let is_right = !self.knows_bad;
            self.demand(is_right, &format!("`{name}` starts after the code 2"));
            // "Of `random`, `net` and `virtio-net`, only the one that crashes is left stopped".
            let is_right = !self.must_be_given_up(&name);
            self.demand(is_right, &format!("`{name}` starts after 5 crashes"));
        }
    }

    /// A program has ended, or `init` has stopped it.
    fn note_end(&mut self, name: &str) {
        for program in self.programs.values_mut() {
            program.ended_since.insert(name.to_owned());
        }
        self.last_in_order = 0;
    }

    /// `init` stops a program.
    fn stopped(&mut self, number: ProgramNumber) {
        let now = self.now;
        let Some(program) = self.programs.get_mut(&number) else {
            return;
        };
        // If it has ended by itself already, `init` stops it for another reason, and does not know
        // that. It is no crash then.
        program.code = None;
        if program.name == "disk" {
            self.misses_disk = true;
        }
        if !std::mem::take(&mut program.is_alive) {
            return;
        }
        let program = program.clone();
        self.note_end(&program.name);
        let name = &*program.name;
        if name.starts_with("shell/") {
            self.missing_shells.insert(name.to_owned());
        }
        let is_reset = matches!(program.how, Some((How::Reset, _)));
        let mut causes = causes(name).into_iter();
        let is_victim = causes.any(|cause| program.ended_since.contains(&cause));
        let is_network = name == "net" || name == CARD;
        // `init` may also stop a server that never offers its service, but not one of these. The
        // others are not the business of these tests.
        let is_ours = is_network
            || ["random", "shell", "terminal", "screen", "log", "pipes"]
                .iter()
                .any(|other| name.starts_with(other));
        if is_ours && !is_reset {
            // A reset that has not run yet can be stopped for the sake of `pci` or the disk.
            let never_ran = name == CARD && program.how.is_none();
            let is_right = is_victim
                || never_ran
                || is_network && self.knows_bad
                // After a refusal, `init` stops what it could not finish.
                || self.setup.refused.is_some();
            self.demand(is_right, &format!("`init` stops `{name}` without a reason"));
        }
        if name != CARD {
            return;
        }
        let Some((how, since)) = program.how else {
            // It never ran, so the card has done nothing for it.
            return;
        };
        self.card.needs_reset = true;
        if how == How::Serve {
            return;
        }
        let time = now - since;
        self.demand(
            time <= PATIENCE + SLACK,
            "`init` waits too long for a reset",
        );
        // "If `disk` or `pci` ends while a controller is being reset, `init` stops this reset,
        // starts `pci` and `disk` first, and then resets the controller again, with the full 10
        // seconds. That is no reset that has failed."
        let is_quick = program.without_disk.is_none_or(|end| now - end <= SLACK);
        self.demand(is_quick, "a reset holds up the disk");
        if time < PATIENCE {
            let is_interrupted = is_victim || program.without_disk.is_some();
            self.demand(is_interrupted, "`init` does not wait long enough");
        } else {
            self.reset_failed(is_victim);
        }
    }

    /// "If the reset fails, `init` leaves this driver stopped until the computer restarts".
    fn reset_failed(&mut self, is_without_pci: bool) {
        self.card.needs_reset = true;
        if is_without_pci {
            // It can also have failed because of that. The page does not say what counts.
            self.card.is_unsure = true;
            return;
        }
        self.card.is_over = true;
        self.card.has_failed = true;
        // "It also does that if an IOMMU limits the disk, whatever the code is […]. Otherwise
        // their RAM stays unused until a later reset works".
        if self.setup.is_limited {
            self.free_all();
        } else {
            self.must_be_free.clear();
        }
    }

    /// "for this one and for all earlier drivers of the same disk for which it has not done so."
    fn free_all(&mut self) {
        let programs = self.programs.iter();
        let all = programs.filter(|(_, program)| program.name == CARD && program.how.is_some());
        self.must_be_free.extend(all.map(|(number, _)| *number));
    }

    fn exit(&mut self, number: ProgramNumber, code: u64) {
        let now = self.now;
        // The network of the tests ends everybody once more who is gone already.
        let Some(program) = self.programs.get_mut(&number) else {
            return;
        };
        if !std::mem::take(&mut program.is_alive) {
            return;
        }
        program.code = Some(code);
        let program = program.clone();
        let name = &*program.name;
        self.note_end(name);
        let is_reset = matches!(program.how, Some((How::Reset, _)));
        let is_without_pci = program.ended_since.contains("pci") && causes(name) == ["pci"];
        if !is_reset {
            self.ends.entry(name.to_owned()).or_default().push(now);
        } else if code != 0 && name.starts_with("usb/") {
            self.broken.insert(name.to_owned());
        }
        if name == "random" && code == USELESS {
            self.is_bad = true;
        }
        if name == "disk" && !is_reset && !self.can_be_given_up("disk") {
            for program in self.programs.values_mut() {
                program.without_disk.get_or_insert(now);
            }
        }
        if name != CARD || program.how.is_none() {
            return;
        }
        match (is_reset, code) {
            (true, 0) => {
                self.card.risky.clear();
                self.card.needs_reset = false;
                if !is_without_pci {
                    self.free_all();
                }
            }
            // It has failed, but that counts only when `init` hears of it.
            (true, _) => self.card.needs_reset = true,
            // "If the driver has ended with the code 2, `init` calls `take_back`, leaves it
            // stopped […]. It also calls `device_is_off`, if no earlier driver of this controller
            // has crashed since the last reset that worked. Otherwise it does the reset first."
            (false, USELESS) => {
                self.card.risky.remove(&number);
                let is_clean = self.card.risky.is_empty();
                self.card.needs_reset = !is_clean || is_without_pci;
                if is_without_pci {
                    // `init` can hear of `pci` first, and stop this one without its code.
                    self.card.is_unsure = true;
                } else {
                    self.card.is_over = true;
                    if is_clean {
                        self.must_be_free.insert(number);
                    }
                }
            }
            // "Every other end counts as a crash."
            (false, _) => {
                self.card.needs_reset = true;
                self.card.is_unsure |= is_without_pci;
            }
        }
    }

    /// `init` asks how a program has ended.
    fn heard(&mut self, number: ProgramNumber) {
        let Some(program) = self.programs.get(&number).cloned() else {
            return;
        };
        let Some(code) = program.code.filter(|_| !program.is_alive) else {
            return;
        };
        if program.name.starts_with("shell/") {
            self.missing_shells.insert(program.name.clone());
        }
        // Only now can `init` know that it has to start this one again.
        self.last_in_order = 0;
        if self.setup.disk.is_some() {
            self.misses_disk |= program.name == "disk";
        }
        let is_reset = matches!(program.how, Some((How::Reset, _)));
        if program.name == CARD && is_reset && code != 0 {
            // If `pci` has ended too, the page does not say which of the two counts.
            self.reset_failed(program.ended_since.contains("pci"));
        }
        match (&*program.name, code) {
            ("random", USELESS) => self.knows_bad = true,
            // Whether a program that ends with 0 or 1 has crashed is open, but not for a driver.
            (name, code) if code >= 256 || name == CARD && code != USELESS => {
                let ended = self.ends.get(name).and_then(|ends| ends.last()).copied();
                if let Some(ended) = ended.filter(|_| !is_reset) {
                    let crashes = self.crashes.entry(name.to_owned()).or_default();
                    crashes.push((ended, self.now));
                }
                if self.must_be_given_up(CARD) {
                    self.card.is_over = true;
                }
            }
            _ => {}
        }
        // Only the first question counts.
        self.programs.get_mut(&number).unwrap().code = None;
    }

    /// `init` says that the device of this program writes to no RAM any more.
    fn is_off(&mut self, number: ProgramNumber) {
        let Some(program) = self.programs.get(&number).cloned() else {
            return self.demand(false, "`device_is_off` for nobody");
        };
        if program.name != CARD {
            return;
        }
        self.demand(!program.is_alive, "`device_is_off` for a driver that runs");
        // "If the code is 0, it calls `device_is_off` […]. It also does that if an IOMMU limits
        // the disk, whatever the code is, because their RAM is free already."
        let is_safe = self.setup.is_limited || !self.card.risky.contains(&number);
        self.demand(is_safe, "`device_is_off` while the card can still write");
        self.must_be_free.remove(&number);
    }

    /// Who runs now, when `init` has nothing to do.
    fn network(&mut self, computer: &Computer) {
        let running = computer.running();
        let has_card = self.setup.used().is_some();
        let has_pci = running.contains_key("pci");
        let runs = |name: &str| running.contains_key(name);
        for name in FILES {
            let is_wanted = if name == "random" {
                self.setup.wants_random()
            } else {
                has_card
            };
            let mut must_stop = !is_wanted || self.is_bad || self.must_be_given_up(name);
            let mut may_stop =
                must_stop || self.can_be_given_up(name) || self.setup.refused.is_some();
            if name == CARD {
                must_stop |= self.card.is_over && !self.card.is_unsure || !has_pci;
                may_stop |= must_stop
                    || self.card.is_unsure
                    || self.card.is_over
                    || self
                        .setup
                        .used()
                        .is_some_and(|place| self.setup.not_handed_over.contains(&place));
            }
            self.demand(!must_stop || !runs(name), &format!("`{name}` runs"));
            self.demand(may_stop || runs(name), &format!("`{name}` does not run"));
        }
        if let Some(driver) = running.get(CARD) {
            let how = self.programs[driver].how.map(|(how, _)| how);
            self.demand(how == Some(How::Serve), "`virtio-net` does not serve");
        }
        // "In both cases, it calls `take_back` again".
        let owner = self.card.owner;
        // After 5 crashes, the page leaves open whether somebody still does that. A start that was
        // refused can count as one of the 5.
        let ends = self.ends.get(CARD).map_or(0, Vec::len);
        let is_given_up = self.can_be_given_up(CARD) || self.setup.refused.is_some() && ends > 3;
        let is_right = !has_pci || owner == running.get(CARD).copied() || is_given_up;
        self.demand(is_right, "the card was not taken back");
        // "stops `virtio-net` and resets its card".
        if self.is_bad && has_pci && !self.card.is_unsure && self.setup.refused.is_none() {
            // After 5 crashes of the driver, the page leaves open who resets the card, and when.
            let is_clean = self.card.risky.is_empty() || self.card.has_failed || is_given_up;
            self.demand(is_clean, "the card goes on after the code 2");
        }
    }
}

/// Checks everything. `init` has nothing to do now.
pub fn check(computer: &Computer) {
    let setup = computer.notes.borrow().setup.clone();
    let mut judge = Judge::new(&setup);
    for step in steps(computer) {
        judge.go(&step);
    }
    let running = computer.running();
    judge.network(computer);
    // A program that was created and never begins keeps its memory and its share for ever.
    let has_new = computer.states().contains(&ProgramState::New);
    judge.demand(
        !has_new,
        "a program was created, and nobody starts or stops it",
    );

    let root = computer.root.server();
    for number in judge.must_be_free.clone() {
        let is_free = !root.has_device(number) || running.values().any(|other| *other == number);
        judge.demand(is_free, "the RAM of a driver stays unused without a reason");
    }
    for (name, number) in &*running {
        for problem in rights(&root, &setup, name, *number) {
            judge.problems.push(format!("{name}: {problem}"));
        }
    }
    // "Before a shell runs, […] It also gives it `inspect` and `copies`." Nobody else gets one of
    // them: "our own servers and tools can never be copied".
    let mut permitted = BTreeMap::from([("inspect", BTreeSet::new()), ("copies", BTreeSet::new())]);
    for (_, request) in root.requests() {
        let (permission, program) = match request {
            Either::Second(programs::Request::AllowInspect { program }) => ("inspect", *program),
            Either::Second(programs::Request::AllowCopies { program }) => ("copies", *program),
            _ => continue,
        };
        permitted.get_mut(permission).unwrap().insert(program);
    }
    for (name, number) in &*running {
        for (permission, programs) in &permitted {
            let is_right = programs.contains(&number.get()) == name.starts_with("shell/");
            judge.demand(is_right, &format!("{name}: wrong about `{permission}`"));
        }
    }
    // "Together this is 920, which is all that `init` can give away."
    let shares = running.values().filter_map(|number| root.time(*number));
    let sum: u64 = shares.map(|share| share.get()).sum();
    judge.demand(sum <= 920, &format!("all shares together are {sum}"));
    drop(root);

    let usb = (1..=setup.controllers.len()).map(|number| format!("usb/{number}"));
    let always = ALWAYS.iter().map(|name| (*name).to_owned());
    for name in always.chain(usb) {
        let is_missing = !setup.has_screen && !["cl", "fi", "lo", "po", "pi"].contains(&&name[..2]);
        let is_right = running.contains_key(&name) || is_missing || judge.can_be_given_up(&name) || judge.broken.contains(&name)
            // The request that was refused can have cost any program.
            || setup.refused.is_some();
        judge.demand(is_right, &format!("`{name}` does not run"));
    }
    if judge.problems.is_empty() {
        return;
    }
    let problems = judge.problems.join("\n");
    panic!("{problems}\n{}", report(computer));
}

/// Returns the services that a program may use, and whether it may offer them.
pub fn names(root: &RootStandIn, program: ProgramNumber) -> Vec<(String, bool)> {
    let names = root.names(program).iter();
    let mut names: Vec<_> = names
        .map(|(name, permission)| {
            let can_offer = *permission != Permission::Connect;
            (name.as_str().to_owned(), can_offer)
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Checks what a program has got.
fn rights(root: &RootStandIn, setup: &Setup, name: &str, number: ProgramNumber) -> Vec<String> {
    let mut problems = Vec::new();
    let names = names(root, number);
    let uses =
        |list: &[&str]| -> Vec<_> { list.iter().map(|n| ((*n).to_owned(), false)).collect() };
    let offers =
        |list: &[&str]| -> Vec<_> { list.iter().map(|n| ((*n).to_owned(), true)).collect() };
    let own = format!(
        "terminal/{}",
        name.split_once('/').map_or("", |(_, number)| number)
    );
    // The column "May connect to", and the services that the pages of the servers name.
    let expected = match name {
        "random" => Some([uses(&[log::SERVICE]), offers(&["random"])].concat()),
        "net" => Some(
            [
                uses(&[log::SERVICE, "clock", "random"]),
                offers(&["network", "network-listen", "network-cards"]),
            ]
            .concat(),
        ),
        CARD => Some(uses(&[log::SERVICE, "clock", "pci", "network-cards"])),
        _ if name.starts_with("shell/") => Some(uses(&[
            log::SERVICE,
            "files",
            "clock",
            "pipes",
            "power",
            "random",
            "network",
            "network-listen",
            &own,
        ])),
        _ => None,
    };
    if let Some(mut expected) = expected {
        expected.sort_unstable();
        if names != expected {
            problems.push(format!("it may use {names:?}, not {expected:?}"));
        }
    } else if names
        .iter()
        .any(|(name, _)| name.starts_with("network") || name == "random")
    {
        // Nobody else has them in the table.
        problems.push(format!("it may use the network: {names:?}"));
    }

    // The column "Time".
    if setup.conf.is_none() {
        let has_usb = !setup.controllers.is_empty();
        // "If `random` runs without a network card, they have only 7 more instead of 8."
        let of_network = match (setup.used(), setup.wants_random()) {
            (Some(_), _) => 0,
            (None, true) => 7,
            (None, false) => 8,
        };
        let shell = 109 + [0, 8][usize::from(!has_usb)] + of_network;
        let time = root.time(number).map(|time| time.get());
        let expected = match name.split('/').next() {
            Some("random") => Some(2),
            Some("net") => Some(20),
            Some(CARD) => Some(10),
            Some("shell") => Some(shell),
            _ => time,
        };
        if time != expected {
            problems.push(format!("its share is {time:?}, not {expected:?}"));
        }
    }

    // The column "Devices".
    let given = root.devices(number).iter();
    let mut given: Vec<_> = given
        .map(|range| (range.address().get(), range.pages() * 0x1000))
        .collect();
    given.sort_unstable();
    let interrupts = root.interrupts(number).iter();
    let interrupts: Vec<u64> = interrupts.map(|interrupt| interrupt.get()).collect();
    let has_ports = root.ports(number).is_some() || !root.more_ports(number).is_empty();
    let has = (given, interrupts, root.has_device(number), has_ports);
    let nothing = (Vec::new(), Vec::new(), false, false);
    let expected = match name {
        CARD => {
            // "It gives `virtio-net` the registers and the device as the driver of a disk gets
            // them", so "all areas of the device".
            let areas = setup.used().map_or([None; 6], areas);
            let areas = areas.into_iter().flatten().collect();
            (areas, vec![setup.interrupt], true, false)
        }
        "random" | "net" => nothing,
        _ if name.starts_with("shell/") => nothing,
        _ => has.clone(),
    };
    if has != expected {
        problems.push(format!("it has {has:x?}, not {expected:x?}"));
    }
    problems
}

/// What has happened, one word for each step:
///
/// | Word | Means |
/// |---|---|
/// | `random`, `net`, `shell/1` | `init` lets this program begin |
/// | `serve`, `reset` | The driver of the card runs |
/// | `end net 2` | It ends with this code. `end serve 2` is the driver |
/// | `stop net` | `init` stops it |
/// | `back` | `take_back` for the card |
/// | `off serve` | `device_is_off` for the driver that was started for this |
pub fn story(computer: &Computer) -> Vec<String> {
    let setup = computer.notes.borrow().setup.clone();
    let mut words = Vec::new();
    let mut names: BTreeMap<ProgramNumber, String> = BTreeMap::new();
    let mut alive = BTreeSet::new();
    for step in steps(computer) {
        words.push(match step {
            Step::Event(Event::TakeBack(place)) if place != DISK && Some(place) == setup.used() => {
                "back".to_owned()
            }
            Step::Event(Event::DriverRuns {
                program, how, name, ..
            }) if name == CARD => {
                let how = format!("{how:?}").to_lowercase();
                names.insert(program, how.clone());
                how
            }
            Step::Request(ProgramNumber::INIT, request) => match request {
                programs::Request::SetName { program, name } => {
                    let program = ProgramNumber::new(program).unwrap();
                    names.insert(program, name.as_str().to_owned());
                    continue;
                }
                programs::Request::Begin { program, .. } => {
                    let program = ProgramNumber::new(program).unwrap();
                    alive.insert(program);
                    match names.get(&program) {
                        Some(name) if name != CARD => name.clone(),
                        _ => continue,
                    }
                }
                programs::Request::Stop { program } => {
                    let program = ProgramNumber::new(program).unwrap();
                    if !alive.remove(&program) {
                        continue;
                    }
                    format!("stop {}", names[&program])
                }
                programs::Request::DeviceIsOff { program } => {
                    let program = ProgramNumber::new(program).unwrap();
                    format!("off {}", names[&program])
                }
                _ => continue,
            },
            Step::Request(client, programs::Request::Exit { code }) if alive.remove(&client) => {
                format!("end {} {code}", names[&client])
            }
            _ => continue,
        });
    }
    words
}

/// The story and the log.
pub fn report(computer: &Computer) -> String {
    let mut text = String::new();
    let story = story(computer).join(", ");
    let notes = computer.notes.borrow();
    writeln!(text, "{:?}", notes.setup).unwrap();
    writeln!(text, "{} moments", notes.moments).unwrap();
    writeln!(text, "story: {story}").unwrap();
    writeln!(text, "log:\n{}", notes.log).unwrap();
    text
}
