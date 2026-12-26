//! What must be true whatever the controllers do and whoever ends. The rules look at the list of
//! all that has happened, and at nothing inside of `init`. Each comes from a sentence of
//! `docs/spec/init.md`, which stands above it in quotes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use protocol::pci::Place;
use protocol::programs::{self, Permission};
use protocol::{ProgramNumber, log};
use runtime::either::Either;
use runtime::stand_in::root::RootStandIn;

use crate::computer::{Computer, Event, How, Setup, areas, number_of, place_of};

/// Everybody who runs when nothing is missing, without the drivers.
const ALWAYS: [&str; 15] = [
    "clock",
    "files",
    "keyboard",
    "log",
    "pipes",
    "power",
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

/// "The reset has 10 seconds instead of 30", and by how much `init` may miss that. It looks every
/// 10 ms.
const PATIENCE: u64 = 10_000;
const SLACK: u64 = 50;

/// "If a program crashes 5 times within one minute".
const MOST: usize = 5;
const MINUTE: u64 = 60_000;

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

/// One run of a driver.
#[derive(Clone, Debug)]
struct Run {
    /// `None` for the disk.
    controller: Option<usize>,
    how: How,
    /// When it began.
    since: u64,
    is_alive: bool,
    /// Whether `pci` has ended since it began.
    is_without_pci: bool,
    /// When the disk has ended since then, if `init` had to start that again.
    without_disk: Option<u64>,
}

/// What the rules know about one controller.
#[derive(Clone, Debug, Default)]
struct Controller {
    /// The drivers into whose RAM it can perhaps still write.
    risky: BTreeSet<ProgramNumber>,
    /// Whether it must be reset before anything else happens with it.
    needs_reset: bool,
    /// Whether it may be reset once more, because `init` cannot know that this is not needed.
    may_reset: bool,
    /// Whether `init` has switched it off since the last end of its driver.
    is_back: bool,
    /// Whether its driver must stay stopped.
    is_over: bool,
    /// Whether nobody can say that, because two things have happened at once.
    is_unsure: bool,
    /// When its driver has crashed.
    crashes: Vec<u64>,
    /// Those of them that `init` must have noticed. If `pci` has ended too, `init` can hear of
    /// that first, and stop the driver.
    noticed: Vec<u64>,
}

/// What the rules remember while they go through the list.
struct Judge<'a> {
    setup: &'a Setup,
    now: u64,
    pci: Option<ProgramNumber>,
    controllers: BTreeMap<usize, Controller>,
    /// Who has got which device.
    given: BTreeMap<ProgramNumber, Place>,
    /// Who has which device at `pci`.
    owners: BTreeMap<Place, ProgramNumber>,
    runs: BTreeMap<ProgramNumber, Run>,
    /// Whether `init` has let `stick` begin.
    has_begun_stick: bool,
    /// Every program that may offer the service `stick`.
    sticks: BTreeSet<ProgramNumber>,
    /// The drivers for USB that `init` has let begin, but that have not run yet.
    begun: BTreeMap<ProgramNumber, usize>,
    /// Whether `init` knows that the disk has no driver.
    misses_disk: bool,
    /// Whether the disk has had a driver.
    had_disk: bool,
    /// When that has ended.
    disk_ends: Vec<u64>,
    /// Whether it has no driver, also if `init` has not heard of that.
    has_lost_disk: bool,
    /// Whether `init` has asked `files` for something meanwhile.
    has_asked: bool,
    /// The drivers whose RAM must be free as soon as `init` has nothing to do.
    must_be_free: BTreeSet<ProgramNumber>,
    problems: Vec<String>,
}

impl<'a> Judge<'a> {
    fn new(setup: &'a Setup) -> Self {
        Self {
            setup,
            now: 0,
            pci: None,
            controllers: BTreeMap::new(),
            given: BTreeMap::new(),
            owners: BTreeMap::new(),
            runs: BTreeMap::new(),
            has_begun_stick: false,
            sticks: BTreeSet::new(),
            begun: BTreeMap::new(),
            misses_disk: false,
            had_disk: false,
            disk_ends: Vec::new(),
            has_lost_disk: false,
            has_asked: false,
            must_be_free: BTreeSet::new(),
            problems: Vec::new(),
        }
    }

    fn demand(&mut self, is_right: bool, rule: &str) {
        if !is_right {
            self.problems.push(format!("at {} ms: {rule}", self.now));
        }
    }

    fn controller(&mut self, number: usize) -> &mut Controller {
        self.controllers.entry(number).or_default()
    }

    fn go(&mut self, step: &Step) {
        match step {
            Step::Event(event) => self.event(event),
            Step::Request(client, request) if *client == ProgramNumber::INIT => {
                self.request(request);
            }
            Step::Request(client, programs::Request::Exit { code }) => self.exit(*client, *code),
            Step::Request(client, programs::Request::Offer { name }) if name.as_str() == "pci" => {
                self.pci = Some(*client);
            }
            Step::Request(..) => {}
        }
    }

    fn event(&mut self, event: &Event) {
        match event {
            Event::Time(now) => self.now = *now,
            Event::PciRuns => {
                // "`pci` | `disk` and all `usb`, because nobody can switch their devices off
                // otherwise".
                let is_quiet = self.runs.values().all(|run| !run.is_alive);
                self.demand(is_quiet, "a driver outlives `pci`");
                self.owners.clear();
                for controller in self.controllers.values_mut() {
                    controller.is_back = false;
                }
            }
            Event::HandOver(place, program) => {
                self.owners.insert(*place, *program);
                // "It uses the first ones […], as many as `usb.interrupts` has numbers", and in
                // `usb.md`: "The firmware does not imitate a PS/2 keyboard any more as soon as
                // `init` calls `hand_over`".
                let is_used = number_of(*place).is_none_or(|number| number <= self.setup.used());
                self.demand(
                    is_used,
                    "a controller that must be left alone is handed over",
                );
            }
            Event::TakeBack(place) => {
                self.owners.remove(place);
                if let Some(number) = number_of(*place) {
                    // `take_back` switches it off, so it is not left to the firmware either.
                    let is_used = number <= self.setup.used();
                    self.demand(
                        is_used,
                        "a controller that must be left alone is taken back",
                    );
                    self.controller(number).is_back = true;
                }
            }
            Event::DriverRuns {
                place,
                program,
                how,
                name,
                words,
            } => {
                let controller = number_of(*place);
                let is_without_disk = self.has_lost_disk && !self.is_disk_given_up();
                self.runs.insert(
                    *program,
                    Run {
                        controller,
                        how: *how,
                        since: self.now,
                        is_alive: true,
                        is_without_pci: self.pci.is_none(),
                        without_disk: is_without_disk.then_some(self.now),
                    },
                );
                if let Some(number) = controller {
                    self.usb_runs(number, *program, *how, name, words);
                }
            }
            Event::FilesRuns => {
                let has_stick = self.has_begun_stick || self.setup.refused.is_some();
                let is_right = has_stick || !self.setup.has_stick();
                self.demand(is_right, "`files` starts before `stick`");
                // "`init` starts them after the driver of the disk, and before `files`."
                let used = 1..=self.setup.used();
                let has_all = used.into_iter().all(|number| {
                    let is_missing = self.setup.not_handed_over.contains(&number)
                        || self.setup.refused.is_some()
                        || !self.setup.has_file;
                    let had_one = self.given.values().any(|place| *place == place_of(number));
                    is_missing || had_one
                });
                self.demand(has_all, "`files` starts before a driver for USB");
            }
            Event::FilesAsked => self.has_asked |= self.misses_disk,
        }
    }

    fn usb_runs(
        &mut self,
        number: usize,
        program: ProgramNumber,
        how: How,
        name: &str,
        words: &[String],
    ) {
        // "The first is called `usb/1`."
        let is_right = name == format!("usb/{number}");
        self.demand(is_right, "a driver has the name of another one");
        // "and the interrupt with the same position in `usb.interrupts`. It tells the driver both
        // numbers with `number` and `interrupt`".
        let (_, first) = self.setup.interrupts;
        let interrupt = first + u64::try_from(number).unwrap() - 1;
        let has = |word: &str| words.iter().filter(|other| *other == word).count() == 1;
        let count = |name: &str| words.iter().filter(|word| word.starts_with(name)).count();
        let has_number = has(&format!("number={number}")) && count("number=") == 1;
        self.demand(has_number, "a driver does not hear its number");
        if how == How::Serve {
            let is_right = has(&format!("interrupt={interrupt}")) && count("interrupt=") == 1;
            self.demand(is_right, "a driver does not hear its interrupt");
        }

        self.begun.remove(&program);
        // "A driver that never began has not used the controller […]. A reset is not needed then,
        // but `init` may do it".
        let never_ran = self.begun.values().any(|other| *other == number);
        let controller = self.controller(number);
        let before = std::mem::replace(
            controller,
            Controller {
                needs_reset: controller.needs_reset && how == How::Serve,
                is_back: false,
                may_reset: false,
                ..controller.clone()
            },
        );
        controller.risky.insert(program);
        self.demand(!before.is_over, "a driver starts that must stay stopped");
        match how {
            // "It starts `disk` with `reset=yes` […] and starts the real `disk`."
            How::Serve => self.demand(
                !before.needs_reset,
                "a driver starts at a controller that was not reset",
            ),
            // "`init` calls `take_back` at `pci`. If `pci` has ended too, it does so as soon as
            // the new one runs."
            How::Reset => {
                self.demand(before.is_back, "a reset without `take_back`");
                let has_reason = before.needs_reset || before.may_reset || never_ran;
                self.demand(has_reason, "a reset without a reason");
                self.begun.retain(|_, other| *other != number);
            }
        }
    }

    fn request(&mut self, request: &programs::Request) {
        let number = |program: u64| ProgramNumber::new(program).unwrap();
        match request {
            programs::Request::GiveDevice { program, place } => {
                self.given.insert(number(*program), *place);
            }
            programs::Request::Allow {
                program,
                permission,
                name,
            } if name.as_str() == "stick" && *permission != Permission::Connect => {
                self.sticks.extend(*program);
                // "If Hyle uses no USB controller, there is neither `usb` nor `stick`".
                let may_exist = self.setup.has_stick();
                self.demand(may_exist, "`stick` exists without a controller");
            }
            programs::Request::Begin { program, .. } => {
                self.has_begun_stick |= self.sticks.contains(&number(*program));
                let Some(place) = self.given.get(&number(*program)).copied() else {
                    return;
                };
                if let Some(controller) = number_of(place) {
                    self.begun.insert(number(*program), controller);
                    // "So it starts `disk` again before everything else, also before `usb`."
                    let misses_disk = self.misses_disk && !self.is_disk_given_up()
                        || self.setup.disk.is_some()
                            && !self.had_disk
                            && self.setup.refused.is_none();
                    self.demand(!misses_disk, "a driver for USB starts before `disk`");
                    return;
                }
                // "`init` never asks `files` for anything while `disk` is missing."
                let has_asked = std::mem::take(&mut self.has_asked);
                self.demand(!has_asked, "`init` has asked `files` without a disk");
                self.had_disk = true;
                self.has_lost_disk = false;
                self.misses_disk = false;
            }
            programs::Request::Stop { program } => self.stopped(number(*program)),
            programs::Request::Wait {
                program: Some(program),
            } => {
                let program = number(program.get());
                let is_disk = self.runs.get(&program);
                self.misses_disk |= is_disk.is_some_and(|run| run.controller.is_none());
            }
            programs::Request::DeviceIsOff { program } => self.is_off(number(*program)),
            _ => {}
        }
    }

    /// Whether the disk has crashed so often that `init` can leave it stopped.
    fn is_disk_given_up(&self) -> bool {
        let recent = self.disk_ends.iter().rev().nth(MOST - 1);
        recent.is_some_and(|first| self.now - first < MINUTE + SLACK)
    }

    /// `init` says that the device of this program writes to no RAM any more.
    fn is_off(&mut self, program: ProgramNumber) {
        let Some(place) = self.given.get(&program).copied() else {
            return self.demand(false, "`device_is_off` for somebody without a device");
        };
        let (Some(number), Some(run)) = (number_of(place), self.runs.get(&program)) else {
            return;
        };
        let is_alive = run.is_alive;
        self.demand(!is_alive, "`device_is_off` for a driver that runs");
        // "If the code is 0, it calls `device_is_off` […]. It also does that if an IOMMU limits
        // the disk, whatever the code is, because their RAM is free already."
        let is_risky = self.controller(number).risky.contains(&program);
        self.demand(
            self.setup.is_limited || !is_risky,
            "`device_is_off` while the controller can still write",
        );
        self.must_be_free.remove(&program);
    }

    /// `init` stops a program.
    fn stopped(&mut self, program: ProgramNumber) {
        let Some(run) = self.runs.get_mut(&program).filter(|run| run.is_alive) else {
            return;
        };
        run.is_alive = false;
        let run = run.clone();
        let Some(number) = run.controller else {
            return;
        };
        if run.how == How::Serve {
            // "Nobody waits for them."
            self.demand(run.is_without_pci, "`init` stops a driver without a reason");
            self.controller(number).needs_reset = true;
            return;
        }
        let time = self.now - run.since;
        self.demand(time <= PATIENCE + SLACK, "`init` waits too long");
        // "If `disk` or `pci` ends while a controller is being reset, `init` stops this reset,
        // starts `pci` and `disk` first, and then resets the controller again, with the full 10
        // seconds. That is no reset that has failed."
        let is_quick = run.without_disk.is_none_or(|end| self.now - end <= SLACK);
        self.demand(is_quick, "a reset holds up the disk");
        if time < PATIENCE {
            let is_interrupted = run.is_without_pci || run.without_disk.is_some();
            self.demand(is_interrupted, "`init` does not wait long enough");
            self.controller(number).needs_reset = true;
            return;
        }
        self.reset_failed(number, &run);
    }

    /// "If the reset fails, `init` leaves this driver stopped until the computer restarts".
    fn reset_failed(&mut self, number: usize, run: &Run) {
        let is_limited = self.setup.is_limited;
        let controller = self.controller(number);
        controller.needs_reset = true;
        if run.is_without_pci {
            // It can also have failed because of that. The page does not say what counts.
            controller.is_unsure = true;
        } else {
            controller.is_over = true;
        }
        if is_limited && !run.is_without_pci {
            self.free_all(number);
        }
    }

    /// "for this one and for all earlier drivers of the same disk for which it has not done so."
    fn free_all(&mut self, number: usize) {
        let runs = self.runs.iter();
        let all = runs.filter(|(_, run)| run.controller == Some(number));
        self.must_be_free.extend(all.map(|(program, _)| *program));
    }

    fn exit(&mut self, program: ProgramNumber, code: u64) {
        if self.pci == Some(program) {
            self.pci = None;
            for run in self.runs.values_mut().filter(|run| run.is_alive) {
                run.is_without_pci = true;
            }
            return;
        }
        // The network ends everybody once more who is gone already.
        let Some(run) = self.runs.get_mut(&program).filter(|run| run.is_alive) else {
            return;
        };
        run.is_alive = false;
        let run = run.clone();
        let now = self.now;
        let Some(number) = run.controller else {
            if run.how == How::Reset {
                return;
            }
            self.disk_ends.push(now);
            self.has_lost_disk = true;
            if !self.is_disk_given_up() {
                for run in self.runs.values_mut().filter(|run| run.is_alive) {
                    run.without_disk.get_or_insert(now);
                }
            }
            return;
        };
        match (run.how, code) {
            (How::Reset, 0) => {
                let controller = self.controller(number);
                controller.risky.clear();
                // `init` can hear of `pci` first. Then it does not know that this has worked.
                controller.may_reset = run.is_without_pci;
                if !run.is_without_pci {
                    self.free_all(number);
                }
            }
            (How::Reset, _) => self.reset_failed(number, &run),
            // "If the driver has ended with the code 2, `init` calls `take_back`, leaves it
            // stopped […]. It also calls `device_is_off`, if no earlier driver of this controller
            // has crashed since the last reset that worked."
            (How::Serve, 2) => {
                let controller = self.controller(number);
                controller.risky.remove(&program);
                let is_clean = controller.risky.is_empty();
                controller.needs_reset = !is_clean;
                if run.is_without_pci {
                    // `init` can hear of `pci` first. Then it stops this one, and does not know
                    // the code. The next one finds the same.
                    controller.is_unsure = true;
                    controller.needs_reset = true;
                } else {
                    controller.is_over = is_clean;
                    if is_clean {
                        self.must_be_free.insert(program);
                    }
                }
            }
            // "Every other end counts as a crash."
            (How::Serve, _) => {
                let controller = self.controller(number);
                controller.needs_reset = true;
                controller.crashes.push(now);
                if !run.is_without_pci {
                    controller.noticed.push(now);
                }
                let recent = |crashes: &[u64]| crashes.iter().rev().nth(MOST - 1).copied();
                if let Some(first) = recent(&controller.noticed) {
                    controller.is_over |= now - first + SLACK < MINUTE;
                }
                if let Some(first) = recent(&controller.crashes) {
                    controller.is_unsure |= now - first < MINUTE + SLACK;
                }
                controller.is_unsure |= run.is_without_pci;
            }
        }
    }
}

/// Checks everything. `init` has nothing to do now.
pub fn check(computer: &Computer) {
    let notes = computer.notes.borrow();
    let setup = notes.setup.clone();
    drop(notes);
    let mut judge = Judge::new(&setup);
    for step in steps(computer) {
        judge.go(&step);
    }
    let running = computer.running();
    let root = computer.root.server();
    for (program, run) in judge.runs.clone() {
        let still_has_ram = !run.is_alive && root.has_device(program);
        let is_wrong = still_has_ram && judge.must_be_free.contains(&program);
        judge.demand(
            !is_wrong,
            "the RAM of a driver stays unused without a reason",
        );
    }

    let has_pci = running.contains_key("pci");
    for number in 1..=setup.controllers.len() {
        let name = format!("usb/{number}");
        let program = running.get(&name).copied();
        let controller = judge.controller(number).clone();
        let is_used = number <= setup.used();
        let can_start =
            setup.has_file && setup.refused.is_none() && !setup.not_handed_over.contains(&number);
        // `init` must not give up a driver without a reason, and not go on without one.
        let must_run = is_used && has_pci && can_start && !controller.is_over;
        let is_right = program.is_some() || !must_run || controller.is_unsure;
        judge.demand(is_right, &format!("{name} does not run"));
        if !is_used || controller.is_over {
            judge.demand(program.is_none(), &format!("{name} runs"));
        }
        // "In both cases, it calls `take_back` again".
        let owner = judge.owners.get(&place_of(number)).copied();
        let is_right = !has_pci || owner == program || controller.crashes.len() >= MOST;
        judge.demand(
            is_right,
            &format!("the controller {number} was not taken back"),
        );
        if let Some(program) = program {
            let how = judge.runs.get(&program).map(|run| run.how);
            judge.demand(how == Some(How::Serve), &format!("{name} does not serve"));
            for problem in rights(&root, &setup, number, program) {
                judge.problems.push(format!("{name}: {problem}"));
            }
        }
    }
    let is_other = |name: &&String| {
        let number = name.strip_prefix("usb/").and_then(|name| name.parse().ok());
        name.starts_with("usb") && number.is_none_or(|number: usize| number > setup.used())
    };
    judge.demand(
        !running.keys().any(|name| is_other(&name)),
        "there is one more",
    );

    // "`stick`, if there is a USB controller".
    if let Some(program) = running.get("stick").copied() {
        judge.demand(setup.has_stick(), "`stick` runs without a controller");
        // "May connect to: `log`, `clock`", and it has no devices. It offers both services.
        let expected = [
            ("clock", false),
            (log::SERVICE, false),
            ("stick", true),
            ("usb-devices", true),
        ];
        let names = names(&root, program);
        let is_right = names == expected.map(|(name, can_offer)| (name.to_owned(), can_offer));
        judge.demand(is_right, &format!("`stick` may use {names:?}"));
        let has_nothing = root.devices(program).is_empty()
            && !root.has_device(program)
            && root.interrupts(program).is_empty()
            && root.ports(program).is_none();
        judge.demand(has_nothing, "`stick` has a device");
    } else {
        let is_missing = !setup.has_stick() || setup.refused.is_some();
        judge.demand(is_missing, "`stick` does not run");
    }
    if let Some(files) = running.get("files") {
        let may_connect = names(&root, *files).contains(&("stick".to_owned(), false));
        judge.demand(may_connect, "`files` cannot connect to `stick`");
    }
    drop(root);

    // `check` is only for ends that are never too many for these. `pci` and the disk can be
    // missing.
    for name in ALWAYS {
        let needs_screen = ["key", "scr", "ter", "she"].contains(&&name[..3]);
        if setup.has_screen || !needs_screen {
            judge.demand(running.contains_key(name), &format!("{name} does not run"));
        }
    }
    if judge.problems.is_empty() {
        return;
    }
    let problems = judge.problems.join("\n");
    panic!("{problems}\n{}", report(computer));
}

/// Returns the services that a program may use, and whether it may offer them.
fn names(root: &RootStandIn, program: ProgramNumber) -> Vec<(String, bool)> {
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

/// Checks what a driver that serves has got.
fn rights(root: &RootStandIn, setup: &Setup, number: usize, program: ProgramNumber) -> Vec<String> {
    let mut problems = Vec::new();
    // "`init` gives it the registers and the device as the driver of a disk gets them", and
    // "`init` permits the driver to use all areas of the device."
    let given = root.devices(program).iter();
    let mut given: Vec<_> = given
        .map(|range| (range.address().get(), range.pages() * 0x1000))
        .collect();
    given.sort_unstable();
    let expected: Vec<_> = areas(place_of(number)).into_iter().flatten().collect();
    if given != expected {
        problems.push(format!("the areas are {given:x?}, not {expected:x?}"));
    }
    if !root.has_device(program) {
        problems.push("it has no device".to_owned());
    }
    let (_, first) = setup.interrupts;
    let interrupts = root.interrupts(program).iter();
    let interrupts: Vec<u64> = interrupts.map(|interrupt| interrupt.get()).collect();
    if interrupts != [first + u64::try_from(number).unwrap() - 1] {
        problems.push(format!("the interrupts are {interrupts:?}"));
    }
    if root.ports(program).is_some() {
        problems.push("it has ports".to_owned());
    }
    // "May connect to: `log`, `clock`, `pci`, `keyboard`, `usb-devices`".
    let names = names(root, program);
    let expected = ["clock", "keyboard", log::SERVICE, "pci", "usb-devices"];
    if names != expected.map(|name| (name.to_owned(), false)) {
        problems.push(format!("it may use {names:?}"));
    }
    problems
}

/// What has happened to the devices, one line for each step:
///
/// | Line | Means |
/// |---|---|
/// | `serve 2`, `reset 2` | A driver begins at the controller with this number |
/// | `end 2 101` | It ends with this code |
/// | `stop 2` | `init` stops it |
/// | `back 2` | `take_back` |
/// | `off serve 2` | `device_is_off` for the driver that was started for this |
/// | `pci`, `pci ends`, `files` | `pci` begins or ends, and `files` begins |
///
/// The number 0 stands for the disk.
pub fn story(computer: &Computer) -> Vec<String> {
    let mut lines = Vec::new();
    let mut names: BTreeMap<ProgramNumber, String> = BTreeMap::new();
    let mut gone = BTreeSet::new();
    let number = |place| number_of(place).unwrap_or(0);
    for step in steps(computer) {
        lines.push(match step {
            Step::Event(Event::PciRuns) => "pci".to_owned(),
            Step::Event(Event::FilesRuns) => "files".to_owned(),
            Step::Event(Event::TakeBack(place)) => format!("back {}", number(place)),
            Step::Event(Event::DriverRuns {
                place,
                program,
                how,
                ..
            }) => {
                let how = format!("{how:?}").to_lowercase();
                let line = format!("{how} {}", number(place));
                names.insert(program, line.clone());
                line
            }
            Step::Event(_) => continue,
            Step::Request(client, programs::Request::Exit { code }) => {
                // The network ends everybody once more who is gone already.
                let name = names.get(&client).filter(|_| gone.insert(client));
                match name.map(|name| name.split(' ').next_back().unwrap()) {
                    None => continue,
                    Some("pci") => "pci ends".to_owned(),
                    Some(number) => format!("end {number} {code}"),
                }
            }
            Step::Request(client, programs::Request::Offer { name }) if name.as_str() == "pci" => {
                names.insert(client, "pci".to_owned());
                continue;
            }
            Step::Request(ProgramNumber::INIT, programs::Request::Stop { program }) => {
                let program = ProgramNumber::new(program).unwrap();
                let name = names.get(&program).filter(|_| gone.insert(program));
                match name.map(|name| name.split(' ').next_back().unwrap()) {
                    None => continue,
                    Some("pci") => "pci ends".to_owned(),
                    Some(number) => format!("stop {number}"),
                }
            }
            Step::Request(_, programs::Request::DeviceIsOff { program }) => {
                let program = ProgramNumber::new(program).unwrap();
                let name = names.get(&program);
                format!("off {}", name.map_or("nobody", |name| name))
            }
            Step::Request(..) => continue,
        });
    }
    lines
}

/// The story and the log.
pub fn report(computer: &Computer) -> String {
    let mut text = String::new();
    let story = story(computer).join(", ");
    let notes = computer.notes.borrow();
    writeln!(text, "{:?}", notes.setup).unwrap();
    writeln!(text, "story: {story}").unwrap();
    writeln!(text, "log:\n{}", notes.log).unwrap();
    text
}
