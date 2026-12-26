//! What must be true whatever the disks do and whoever ends. The rules look at the list of all
//! that has happened, and at nothing inside of `init`. Each comes from a sentence of
//! `docs/spec/init.md`, which stands above it in quotes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use protocol::pci::Place;
use protocol::{ProgramNumber, disk, programs};
use runtime::either::Either;

use crate::computer::{
    BOOT_DISK, BOOT_WORD, Computer, Conf, Event, How, PARTITION, Setup, number_of, place_of,
};

/// Everybody who runs when nothing is missing, without the driver.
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

/// How long `init` waits for `nvme`, and by how much it may miss that. It looks every 10 ms.
const PATIENCE: u64 = 30_000;
const SLACK: u64 = 50;

/// Which disks may be tried, by the first rule that fits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tries {
    Nothing,
    /// This virtio disk.
    Virtio(usize),
    /// All NVMe disks, with this word on the start page.
    Nvme(String),
}

/// What stands for this disk on the start page. `process-server.md`: "The first byte of each half
/// is the lowest one of its word." `partitions.md` says how a number is written: the first three
/// groups have their lowest byte first.
pub fn boot_word(halves: [u64; 2]) -> String {
    let [first, second] = halves;
    let last = second
        .to_be_bytes()
        .iter()
        .rev()
        .fold(0, |sum, byte| (sum << 8) | u64::from(*byte));
    let word = format!(
        "boot-disk={:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        first & 0xffff_ffff,
        (first >> 32) & 0xffff,
        first >> 48,
        last >> 48,
        last & 0xffff_ffff_ffff,
    );
    // The example on the page.
    assert!(halves != BOOT_DISK || word == BOOT_WORD);
    word
}

/// "The first of these rules that fits decides", in the order of the table.
pub fn tries(setup: &Setup) -> Tries {
    let virtio = setup.disks.iter().position(|disk| disk.is_virtio);
    let virtio = virtio.map(|index| Tries::Virtio(index + 1));
    if !setup.has_area {
        return Tries::Nothing;
    }
    match &setup.conf {
        Conf::Names(_) => Tries::Nvme(format!("partition={PARTITION}")),
        Conf::Mistake(_) => Tries::Nothing,
        Conf::Unreadable(_) => virtio.unwrap_or(Tries::Nothing),
        Conf::Missing | Conf::Silent(_) if virtio.is_some() => virtio.unwrap(),
        Conf::Missing | Conf::Silent(_) if setup.boot_disk == [0, 0] => Tries::Nothing,
        Conf::Missing | Conf::Silent(_) => Tries::Nvme(boot_word(setup.boot_disk)),
    }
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

/// One run of a driver.
#[derive(Clone, Debug)]
struct Run {
    place: Place,
    how: How,
    /// When it began.
    since: u64,
    /// Whether it still runs.
    is_alive: bool,
    /// The code with which it has ended by itself.
    code: Option<u64>,
    has_offered: bool,
    /// Whether `init` has fetched its result, so it knows of the end.
    is_known: bool,
    /// Whether `pci` has ended since it began.
    is_without_pci: bool,
}

/// What the rules remember while they go through the list.
struct Judge<'a> {
    setup: &'a Setup,
    tries: Tries,
    now: u64,
    pci: Option<ProgramNumber>,
    /// Who is a driver, and at which place. `pci` need not have handed the disk over.
    given: BTreeMap<ProgramNumber, Place>,
    runs: BTreeMap<ProgramNumber, Run>,
    last: Option<ProgramNumber>,
    owners: BTreeMap<Place, ProgramNumber>,
    /// The drivers into whose RAM each disk can perhaps still write.
    risky: BTreeMap<Place, BTreeSet<ProgramNumber>>,
    /// The drivers whose RAM must be free as soon as `init` has nothing to do.
    must_be_free: BTreeSet<ProgramNumber>,
    /// Disks that must be reset before anything else happens with them.
    needs_reset: BTreeSet<Place>,
    /// Disks that `init` has switched off since the last end of a driver, at the present `pci`.
    is_back: BTreeSet<Place>,
    /// The disk to reset first at the new `pci`.
    interrupted: Option<Place>,
    /// The disk whose driver has offered its service, and `init` has seen it.
    bound: Option<Place>,
    /// Whether the driver must stay stopped.
    is_over: bool,
    /// What the present search has found out.
    looks: BTreeMap<Place, Option<u64>>,
    served: BTreeSet<Place>,
    resets: BTreeSet<Place>,
    searches: usize,
    is_searching: bool,
    /// How often in a row the driver has ended without a new offer.
    vain: usize,
    /// Whether `init` has asked `files` while no driver ran.
    has_asked_alone: bool,
    /// Whether the present file server uses the disk.
    files_use_disk: bool,
    problems: Vec<String>,
}

impl<'a> Judge<'a> {
    fn new(setup: &'a Setup) -> Self {
        Self {
            setup,
            tries: tries(setup),
            now: 0,
            pci: None,
            given: BTreeMap::new(),
            runs: BTreeMap::new(),
            last: None,
            owners: BTreeMap::new(),
            risky: BTreeMap::new(),
            must_be_free: BTreeSet::new(),
            needs_reset: BTreeSet::new(),
            is_back: BTreeSet::new(),
            interrupted: None,
            bound: None,
            is_over: false,
            looks: BTreeMap::new(),
            served: BTreeSet::new(),
            resets: BTreeSet::new(),
            searches: 0,
            is_searching: false,
            vain: 0,
            has_asked_alone: false,
            files_use_disk: false,
            problems: Vec::new(),
        }
    }

    fn demand(&mut self, is_right: bool, rule: &str) {
        if !is_right {
            self.problems.push(format!("at {} ms: {rule}", self.now));
        }
    }

    fn alive(&self) -> Option<ProgramNumber> {
        let mut runs = self.runs.iter();
        runs.find(|(_, run)| run.is_alive)
            .map(|(number, _)| *number)
    }

    fn go(&mut self, step: &Step) {
        match step {
            Step::Event(event) => self.event(event),
            Step::Request(client, request) if *client == ProgramNumber::INIT => {
                self.request(request);
            }
            Step::Request(client, programs::Request::Exit { code }) => self.exit(*client, *code),
            Step::Request(client, programs::Request::Offer { name }) => {
                if name.as_str() == "pci" {
                    self.pci = Some(*client);
                }
                if name.as_str() == disk::SERVICE
                    && let Some(run) = self.runs.get_mut(client)
                {
                    run.has_offered = true;
                }
            }
            Step::Request(..) => {}
        }
    }

    fn event(&mut self, event: &Event) {
        match event {
            Event::Time(now) => self.now = *now,
            Event::PciRuns => {
                // "`pci` | `disk`, because nobody can switch it off otherwise".
                self.demand(self.alive().is_none(), "a driver outlives `pci`");
                self.owners.clear();
                self.is_back.clear();
                self.looks.clear();
                self.served.clear();
                self.resets.clear();
                self.is_searching = false;
            }
            Event::HandOver(place, program) => {
                // "`disk` and `nvme` never run at the same time".
                self.demand(self.owners.is_empty(), "two programs have a disk");
                self.owners.insert(*place, *program);
            }
            Event::TakeBack(place) => {
                self.owners.remove(place);
                self.is_back.insert(*place);
            }
            Event::DriverRuns {
                place,
                program,
                how,
                words,
            } => self.driver_runs(*place, *program, *how, words),
            Event::FilesRuns { has_disk } => {
                self.files_use_disk = *has_disk;
                if *has_disk {
                    // "`files` starts only when the service `disk` is there". For a virtio
                    // disk, `init` waits 5 seconds at most. `driver.rs` has a test about what
                    // comes after that.
                    let run = self.last.and_then(|last| self.runs.get(&last)).cloned();
                    let is_virtio = matches!(self.tries, Tries::Virtio(_));
                    let is_silent = run.as_ref().is_some_and(|run| {
                        is_virtio && !run.is_known && self.now >= run.since + 5_000
                    });
                    let is_right = self.bound.is_some() || is_silent;
                    self.demand(is_right, "`files` runs before the driver serves");
                    let is_there = run.is_some_and(|run| run.has_offered && !run.is_known);
                    let is_there = is_there || is_silent;
                    self.demand(
                        is_there,
                        "`files` runs with a driver that is known to be gone",
                    );
                    // "starts `files` with `disk=no` if it has not used the disk yet", and "It
                    // does the same if `files` must be started again while `disk` is left
                    // stopped".
                    self.demand(!self.is_over, "`files` runs with a disk that is given up");
                }
            }
            Event::FilesAsked => {
                let run = self.last.and_then(|last| self.runs.get(&last));
                let is_alone = run.is_some_and(|run| run.is_known);
                self.has_asked_alone |= is_alone && self.files_use_disk;
            }
        }
    }

    fn driver_runs(&mut self, place: Place, program: ProgramNumber, how: How, words: &[String]) {
        let has = |word: &str| words.iter().any(|other| other == word);
        let is_virtio = self.setup.disks[number_of(place) - 1].is_virtio;
        self.demand(self.alive().is_none(), "two drivers run at once");
        // `disk.md`: a reset is all that such a program does, so it needs no interrupt.
        let has_interrupt = how == How::Reset || has("interrupt=128");
        self.demand(has_interrupt, "a driver without its interrupt");
        self.demand(!self.is_over, "a driver starts that must stay stopped");
        // "`init` never asks `files` for anything while `disk` is missing."
        let was_alone = std::mem::take(&mut self.has_asked_alone);
        self.demand(
            !was_alone,
            "`init` has asked `files` while the driver was missing",
        );

        // "So `init` starts the same program once with `reset=yes`, before the real one."
        if how != How::Reset {
            let is_clean = !self.needs_reset.contains(&place);
            self.demand(is_clean, "a driver starts at a disk that was not reset");
        }
        // "`init` stops the driver and resets its disk as soon as the new `pci` runs."
        if let Some(first) = self.interrupted.take() {
            let is_right = how == How::Reset && place == first;
            self.demand(is_right, "the interrupted disk is not reset first");
        }
        if how == How::Reset {
            // "Calls `take_back`", at the new `pci` "if `pci` has ended too".
            let is_back = self.is_back.contains(&place);
            self.demand(is_back, "a reset without `take_back`");
        }

        match self.tries.clone() {
            Tries::Nothing => self.demand(false, "a driver runs without a rule for it"),
            Tries::Virtio(number) => {
                let is_right = place == place_of(number) && how != How::Look;
                self.demand(is_right, "this is not the first virtio disk");
            }
            Tries::Nvme(word) => {
                let is_right = how == How::Reset || has(&word);
                self.demand(!is_virtio, "a virtio disk runs although NVMe is meant");
                self.demand(
                    is_right,
                    "the driver does not hear which partition is meant",
                );
                let mut wrong = words.iter().filter(|other| {
                    let names = ["partition=", "boot-disk="];
                    names.iter().any(|name| other.starts_with(name)) && **other != word
                });
                let has_wrong = wrong.next().is_some();
                self.demand(!has_wrong, "the driver hears of a wrong partition");
            }
        }
        if !is_virtio {
            self.check_search(place, how);
        }

        self.is_back.remove(&place);
        self.risky.entry(place).or_default().insert(program);
        if how == How::Reset {
            self.needs_reset.remove(&place);
        }
        self.last = Some(program);
        self.runs.insert(
            program,
            Run {
                place,
                how,
                since: self.now,
                is_alive: true,
                code: None,
                has_offered: false,
                is_known: false,
                is_without_pci: self.pci.is_none(),
            },
        );
    }

    /// The rules for the NVMe disks until one is used, and after that.
    fn check_search(&mut self, place: Place, how: How) {
        if let Some(bound) = self.bound {
            // "Once `files` has used a disk, `init` never changes to another one."
            let is_right = place == bound && how != How::Look;
            return self.demand(is_right, "`init` changes to another disk");
        }
        if how != How::Reset && !std::mem::replace(&mut self.is_searching, true) {
            self.searches += 1;
            // Before the search, the disk of the last driver was reset at the new `pci`.
            self.resets.clear();
            // "Then the whole search begins again, at most 5 times."
            self.demand(self.searches <= 6, "the search begins too often");
        }
        let disks = (1..).zip(&self.setup.disks);
        let nvme = disks.filter(|(_, disk)| !disk.is_virtio);
        let nvme: Vec<_> = nvme.map(|(number, _)| place_of(number)).collect();
        // "until a driver has offered the service `disk` for the first time, nothing is tried
        // twice".
        match how {
            How::Look => {
                self.demand(nvme.len() > 1, "a look at the only disk");
                // "one after another in the order of their places".
                let has_refusal = self.setup.refused.is_some();
                let is_next = nvme.iter().all(|other| {
                    let is_seen = self.looks.contains_key(other);
                    (*other < place) == is_seen
                        || has_refusal && !is_seen
                        || self.setup.not_handed_over.contains(&number_of(*other))
                });
                self.demand(is_next, "a look in the wrong order, or a second one");
                self.demand(self.served.is_empty(), "a look after the choice");
                self.looks.insert(place, None);
            }
            How::Serve => {
                let is_first = self.served.insert(place) && self.served.len() == 1;
                self.demand(is_first, "a second try to serve");
                // "If the code is 0 for exactly one and 2 for all others".
                let is_right = nvme.iter().all(|other| {
                    let code = self.looks.get(other).copied().flatten();
                    code == Some(if *other == place { 0 } else { 2 })
                });
                self.demand(nvme.len() == 1 || is_right, "this disk must not be used");
            }
            How::Reset => {
                let is_first = self.resets.insert(place);
                self.demand(is_first, "a second reset");
            }
        }
    }

    fn request(&mut self, request: &programs::Request) {
        match request {
            programs::Request::GiveDevice { program, place } => {
                self.given
                    .insert(ProgramNumber::new(*program).unwrap(), *place);
            }
            programs::Request::Connect { name } if name.as_str() == disk::SERVICE => {
                // "An offer counts from the moment at which `init` has seen it."
                if let Some(alive) = self.alive()
                    && self.runs[&alive].has_offered
                {
                    self.bound = Some(self.runs[&alive].place);
                    self.vain = 0;
                }
            }
            programs::Request::Stop { program } => {
                let program = ProgramNumber::new(*program).unwrap();
                if self.runs.get(&program).is_some_and(|run| run.is_alive) {
                    self.stopped(program);
                }
            }
            programs::Request::Wait {
                program: Some(program),
            } => {
                let program = ProgramNumber::new(program.get()).unwrap();
                if let Some(run) = self.runs.get_mut(&program) {
                    run.is_known = true;
                }
            }
            programs::Request::DeviceIsOff { program } => {
                let program = ProgramNumber::new(*program).unwrap();
                self.is_off(program);
            }
            _ => {}
        }
    }

    /// `init` says that the device of this program writes to no RAM any more.
    fn is_off(&mut self, program: ProgramNumber) {
        let Some(place) = self.given.get(&program) else {
            return self.demand(false, "`device_is_off` for somebody without a device");
        };
        let Some(run) = self.runs.get(&program) else {
            // It has never run. "calls `device_is_off` if only `hand_over` has failed".
            return;
        };
        let (place, is_alive, how) = (*place, run.is_alive, run.how);
        self.demand(!is_alive, "`device_is_off` for a driver that runs");
        // "If the code is 0, it calls `device_is_off` […]. It also does that if an IOMMU limits
        // the disk, whatever the code is, because their RAM is free already."
        let is_safe = self.setup.is_limited || !self.risky[&place].contains(&program);
        self.demand(is_safe, "`device_is_off` while the disk can still write");
        // "Calls `take_back` and `device_is_off`".
        let is_back = how == How::Reset || self.owners.get(&place) != Some(&program);
        self.demand(
            is_back || self.pci.is_none(),
            "`device_is_off` before `take_back`",
        );
        self.must_be_free.remove(&program);
    }

    /// `init` has stopped a driver that ran.
    fn stopped(&mut self, program: ProgramNumber) {
        let run = self.runs.get_mut(&program).unwrap();
        run.is_alive = false;
        let run = run.clone();
        // "or has not ended or offered its service after 30 seconds".
        let time = self.now - run.since;
        let is_nvme = !self.setup.disks[number_of(run.place) - 1].is_virtio;
        if is_nvme && !run.has_offered {
            self.demand(time <= PATIENCE + SLACK, "`init` waits too long");
            let is_patient = run.is_without_pci || time >= PATIENCE;
            self.demand(is_patient, "`init` does not wait long enough");
        }
        self.ended(&run);
    }

    fn exit(&mut self, program: ProgramNumber, code: u64) {
        if self.pci == Some(program) {
            self.pci = None;
            if let Some(alive) = self.alive() {
                let run = self.runs.get_mut(&alive).unwrap();
                run.is_without_pci = true;
            }
            return;
        }
        // The network ends everybody once more who is gone already.
        let run = self.runs.get_mut(&program).filter(|run| run.is_alive);
        let Some(run) = run else {
            return;
        };
        run.is_alive = false;
        run.code = Some(code);
        let run = run.clone();
        // The table "How a disk server ends" in `disk.md`: only after 0 and 2, the disk can not
        // write to RAM any more. 0 means that `reset=yes` or `look=yes` has succeeded, and 2 is
        // no answer to `reset=yes`.
        let is_reset = match run.how {
            How::Look => [0, 2].contains(&code),
            How::Serve => code == 2 && !self.setup.disks[number_of(run.place) - 1].is_virtio,
            How::Reset => code == 0,
        };
        if is_reset {
            self.risky.entry(run.place).or_default().clear();
        }
        // If `pci` has ended too, `init` can hear of that first. Then it stops this program, and
        // does not know the code.
        if !run.is_without_pci {
            if run.how == How::Reset && (is_reset || self.setup.is_limited) {
                // "for this one and for all earlier drivers of the same disk for which it has
                // not done so. It also does that if an IOMMU limits the disk".
                let runs = self.runs.iter();
                let earlier = runs.filter(|(_, other)| other.place == run.place);
                self.must_be_free.extend(earlier.map(|(number, _)| *number));
            } else if is_reset && self.bound.is_none() {
                self.must_be_free.insert(program);
            }
        }
        if let Some(looked) = self.looks.get_mut(&run.place)
            && run.how == How::Look
        {
            *looked = Some(code);
        }
        if is_reset && run.how != How::Reset {
            // "If `nvme` ends with the code 2 after its first offer, the disk has changed. Then
            // `init` leaves the driver stopped". If `pci` has ended too, `init` can hear of that
            // first, and the next driver finds the same.
            self.is_over |= self.bound.is_some() && !run.is_without_pci;
            return;
        }
        self.ended(&run);
    }

    /// What follows if nobody knows what the disk still does.
    fn ended(&mut self, run: &Run) {
        if run.how == How::Reset {
            if run.is_without_pci && run.code.is_none() && self.bound.is_none() {
                self.interrupted = Some(run.place);
            }
            return;
        }
        self.needs_reset.insert(run.place);
        if run.is_without_pci && self.bound.is_none() {
            self.interrupted = Some(run.place);
        }
        if self.bound.is_some() && !run.has_offered && !run.is_without_pci {
            // "If `nvme` ends 5 times in a row without a new offer, it is left stopped too".
            self.vain += 1;
            let is_nvme = !self.setup.disks[number_of(run.place) - 1].is_virtio;
            self.is_over |= is_nvme && self.vain >= 5;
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
    drop(root);
    let owners = judge.owners.clone();
    for (place, program) in owners {
        let is_used = judge.runs.get(&program).is_some_and(|run| run.is_alive);
        // The table of the search is for `nvme` alone. A driver that is left stopped after its
        // first offer has no such rule.
        let is_searched = !setup.disks[number_of(place) - 1].is_virtio && judge.bound.is_none();
        judge.demand(is_used || !is_searched, "a disk was never taken back");
    }
    // `check` is only for ends that are never too many for these. The driver can be missing, and
    // `pci` too if it has ended too often.
    for name in ALWAYS {
        judge.demand(running.contains_key(name), &format!("{name} does not run"));
    }
    if judge.problems.is_empty() {
        return;
    }
    let problems = judge.problems.join("\n");
    panic!("{problems}\n{}", report(computer));
}

/// What has happened to the disks, one line for each step:
///
/// | Line | Means |
/// |---|---|
/// | `look 2`, `serve 2`, `reset 2` | A driver begins at the disk with this number |
/// | `offer 2` | It offers its service |
/// | `end 1` | It ends with this code |
/// | `stop` | `init` stops it |
/// | `back 2` | `take_back` |
/// | `off look 2` | `device_is_off` for the driver that was started for this |
/// | `pci`, `pci ends` | `pci` begins or ends |
/// | `ask` | `init` asks `files` for something, and no driver runs |
/// | `files yes`, `files no`, `files ends` | A file server begins, with or without a disk, or ends |
pub fn story(computer: &Computer) -> Vec<String> {
    let mut lines = Vec::new();
    let mut names: BTreeMap<ProgramNumber, String> = BTreeMap::new();
    let mut gone = BTreeSet::new();
    // Whether the last driver is gone, as `init` knows.
    let mut is_alone = false;
    let mut files_use_disk = false;
    for step in steps(computer) {
        let line = match step {
            Step::Event(Event::PciRuns) => "pci".to_owned(),
            Step::Event(Event::TakeBack(place)) => format!("back {}", number_of(place)),
            Step::Event(Event::DriverRuns {
                place,
                program,
                how,
                ..
            }) => {
                let how = format!("{how:?}").to_lowercase();
                let line = format!("{how} {}", number_of(place));
                names.insert(program, line.clone());
                is_alone = false;
                line
            }
            Step::Event(Event::FilesRuns { has_disk }) => {
                files_use_disk = has_disk;
                if has_disk { "files yes" } else { "files no" }.to_owned()
            }
            Step::Event(Event::FilesAsked) if is_alone && files_use_disk => "ask".to_owned(),
            Step::Event(_) => continue,
            Step::Request(
                ProgramNumber::INIT,
                programs::Request::Wait {
                    program: Some(program),
                },
            ) => {
                let program = ProgramNumber::new(program.get()).unwrap();
                is_alone |= names.get(&program).is_some_and(|name| name.contains(' '));
                continue;
            }
            Step::Request(client, programs::Request::Exit { code }) => {
                // The network ends everybody once more who is gone already.
                let name = names.get(&client).filter(|_| gone.insert(client));
                match name.map(String::as_str) {
                    None => continue,
                    Some("files") => "files ends".to_owned(),
                    Some("pci") => "pci ends".to_owned(),
                    Some(_) => format!("end {code}"),
                }
            }
            Step::Request(client, programs::Request::Offer { name }) => match name.as_str() {
                "disk" => {
                    let run = &names[&client];
                    format!("offer {}", run.split(' ').next_back().unwrap())
                }
                "pci" | "files" => {
                    names.insert(client, name.as_str().to_owned());
                    continue;
                }
                _ => continue,
            },
            Step::Request(ProgramNumber::INIT, programs::Request::Stop { program }) => {
                let program = ProgramNumber::new(program).unwrap();
                let name = names.get(&program).filter(|_| gone.insert(program));
                match name.map(String::as_str) {
                    None => continue,
                    Some("files") => "files ends".to_owned(),
                    Some("pci") => "pci ends".to_owned(),
                    Some(_) => "stop".to_owned(),
                }
            }
            Step::Request(_, programs::Request::DeviceIsOff { program }) => {
                let program = ProgramNumber::new(program).unwrap();
                let name = names.get(&program);
                format!("off {}", name.map_or("nobody", |name| name))
            }
            Step::Request(..) => continue,
        };
        if line != "ask" || lines.last() != Some(&line) {
            lines.push(line);
        }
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
