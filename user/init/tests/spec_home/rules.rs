//! What must be true whatever the computer is like and whoever ends. The rules look at the list
//! of all that has happened, and at nothing inside of `init`. Each comes from a sentence of
//! `docs/spec/init.md`, which stands above it in quotes.

use std::collections::{BTreeMap, BTreeSet};

use protocol::programs::Permission;
use protocol::{ProgramNumber, disk, log, usb_devices};
use runtime::stand_in::root::RootStandIn;

use crate::computer::{
    At, BOOT_DISK, BOOT_WORD, Conf, PARTITION_WORD, Setup, Started, at, disk_place, usb_place,
};
use crate::history::{History, What};

/// "It waits until that offers `usb-disks`, for 5 seconds at most."
pub const FOR_USB_DISKS: u64 = 5_000;
/// "It waits until `stick-disk` offers `disk` or ends, for 35 seconds at most, counted from the
/// start of the last of these drivers."
pub const FOR_DISK: u64 = 35_000;
/// By how much `init` may miss a time. It looks every 10 ms.
pub const SLACK: u64 = 50;
/// The line of step 1.
pub const LOOKING: &str = "init: looking for /home on a USB stick";
/// "If a program crashes 5 times within one minute, `init` leaves it".
const MOST: usize = 5;

/// Everybody who runs when nothing is missing, apart from `pci`, `stick` and the drivers.
const ALWAYS: [&str; 5] = ["clock", "files", "log", "pipes", "power"];
const WITH_SCREEN: [&str; 10] = [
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

/// What stands for this disk on the start page. `partitions.md`: "the bytes of the first three
/// groups are in reverse order", and `process-server.md`: "The first byte of each half is the lowest
/// one of its word."
fn boot_word(halves: [u64; 2]) -> String {
    let [first, second] = halves;
    let last = second.swap_bytes();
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

/// The word that says which partition is meant, if `init` may use anything but a virtio disk.
pub fn meant(setup: &Setup) -> Option<String> {
    match setup.conf {
        Conf::Names => Some(PARTITION_WORD.to_owned()),
        Conf::Silent if setup.boot_disk != [0, 0] => Some(boot_word(setup.boot_disk)),
        // "After a mistake there, Hyle uses no stick either", and "`system.conf` could be read".
        Conf::Silent | Conf::Mistake(_) | Conf::Unreadable => None,
    }
}

/// The conditions for the search that nobody can change while Hyle runs. What the NVMe disks say
/// is missing here.
pub fn may_search(setup: &Setup) -> bool {
    let has_virtio = setup.disks.iter().any(|disk| disk.is_virtio);
    meant(setup).is_some()
        && (!has_virtio || setup.conf == Conf::Names)
        && setup.used() > 0
        // "Hyle uses all of them".
        && setup.used() == setup.controllers.len()
        && !setup.missing.contains(&"stick-disk")
        && setup.has_screen
}

/// Checks what a program has got, as soon as it runs for the first time.
pub fn rights(
    root: &RootStandIn,
    name: &str,
    program: ProgramNumber,
    words: &[String],
) -> Vec<String> {
    let mut problems = Vec::new();
    let names = root.names(program).iter();
    let mut names: Vec<_> = names
        .map(|(name, permission)| (name.as_str(), *permission != Permission::Connect))
        .collect();
    names.sort_unstable();
    names.dedup();
    let has = |word: &str| words.iter().filter(|other| *other == word).count() == 1;
    let count = |name: &str| words.iter().filter(|word| word.starts_with(name)).count();
    let has_nothing = root.devices(program).is_empty()
        && !root.has_device(program)
        && root.interrupts(program).is_empty()
        && root.ports(program).is_none();

    if name == "stick-disk" {
        // "May connect to: `log`, `clock`. Devices:" none. `stick-disk.md` says what it offers.
        let expected = [
            ("clock", false),
            (disk::SERVICE, true),
            (log::SERVICE, false),
            (usb_devices::DISKS_SERVICE, true),
        ];
        if names != expected {
            problems.push(format!("it may use {names:?}"));
        }
        if !has_nothing {
            problems.push("it has a device".to_owned());
        }
        return problems;
    }
    if name.starts_with("usb/") {
        // "`log`, `clock`, `pci`, `keyboard`, `usb-devices`, and `usb-disks` if it gets
        // `disks=yes`".
        let mut expected = vec![
            ("clock", false),
            ("keyboard", false),
            (log::SERVICE, false),
            ("pci", false),
            (usb_devices::SERVICE, false),
        ];
        expected.extend(has("disks=yes").then_some((usb_devices::DISKS_SERVICE, false)));
        if names != expected {
            problems.push(format!("it may use {names:?} with {words:?}"));
        }
        // "`usb` gets `disks=no`, or no such word, which means the same".
        if count("disks=") > 1 || count("disks=") == 1 && !has("disks=yes") && !has("disks=no") {
            problems.push(format!("wrong words: {words:?}"));
        }
        if !root.has_device(program) {
            problems.push("it has no device".to_owned());
        }
        return problems;
    }
    // "Only `usb` may connect to them", and only with `disks=yes`.
    if names
        .iter()
        .any(|(name, _)| *name == usb_devices::DISKS_SERVICE)
    {
        problems.push("it may use `usb-disks`".to_owned());
    }
    // `disk.md`: "Whoever may connect to the name `disk`, which is only `files`."
    let wanted = match name {
        "files" if has("disk=yes") => vec![(disk::SERVICE, false)],
        "disk" | "nvme" => vec![(disk::SERVICE, true)],
        _ => Vec::new(),
    };
    let on_disk = names.iter().filter(|(name, _)| *name == disk::SERVICE);
    let on_disk: Vec<_> = on_disk.copied().collect();
    // With `disk=no`, the table permits it all the same, and it does no harm.
    let is_harmless = name == "files" && on_disk == [(disk::SERVICE, false)];
    if on_disk != wanted && !is_harmless {
        problems.push(format!("it may use {names:?}"));
    }
    if name == "stick" && !has_nothing {
        problems.push("it has a device".to_owned());
    }
    problems
}

/// One run of a program.
#[derive(Clone, Debug)]
struct Run {
    name: String,
    words: Vec<String>,
    since: u64,
    is_alive: bool,
    /// Whether `init` has asked for its result.
    is_known: bool,
    offers: BTreeSet<String>,
}

impl Run {
    fn has(&self, word: &str) -> bool {
        self.words.iter().any(|other| other == word)
    }

    fn is_disk_server(&self) -> bool {
        ["disk", "nvme", "stick-disk"].contains(&self.name.as_str())
    }
}

/// What the rules know about one controller.
#[derive(Clone, Debug, Default)]
struct Controller {
    has_served: bool,
    needs_reset: bool,
    /// Whether its driver must stay stopped.
    is_over: bool,
    /// Whether two things have happened at once, so that nobody can say that.
    is_unsure: bool,
    crashes: usize,
}

/// What the rules remember while they go through the list.
struct Judge<'a> {
    setup: &'a Setup,
    now: u64,
    runs: BTreeMap<ProgramNumber, Run>,
    controllers: BTreeMap<usize, Controller>,
    given: BTreeMap<ProgramNumber, At>,
    /// The last code of the look or the start of each NVMe disk.
    codes: BTreeMap<usize, Option<u64>>,
    /// The run of `stick-disk`.
    stick_disk: Option<ProgramNumber>,
    /// Whether the line of step 1 is in the log.
    lines: usize,
    /// When the last driver with `disks=yes` has begun.
    last_yes: Option<u64>,
    /// Whether `pci` has ended since `stick-disk` began.
    is_without_pci: bool,
    /// Whether `init` has let `files` begin on the stick.
    is_bound: bool,
    /// The last disk server that `files` was told to use.
    used: Option<ProgramNumber>,
    /// Whether `files` was ever told to use none.
    is_in_ram: bool,
    has_files: bool,
    has_asked_alone: bool,
    /// How often `files` has crashed.
    file_crashes: usize,
    pci_crashes: usize,
    problems: Vec<String>,
}

impl Judge<'_> {
    fn demand(&mut self, is_right: bool, rule: &str) {
        if !is_right {
            self.problems.push(format!("at {} ms: {rule}", self.now));
        }
    }

    fn go(&mut self, what: &What, names: impl Fn(ProgramNumber) -> String) {
        match what {
            What::Begins(program, words) => {
                self.begins(*program, names(*program), words.clone());
            }
            What::Ends(program, code) => self.ends(*program, Some(*code)),
            What::Stops(program) => {
                self.stops(*program);
                self.ends(*program, None);
            }
            What::Known(program) => {
                if let Some(run) = self.runs.get_mut(program) {
                    run.is_known = true;
                }
            }
            What::Offers(program, service) => {
                if let Some(run) = self.runs.get_mut(program) {
                    run.offers.insert(service.clone());
                }
            }
            What::HandOver(place, program) => {
                self.given.insert(*program, at(*place));
            }
            What::FilesAsked => {
                // "`init` never asks `files` for anything while `disk` is missing." If a disk
                // server is left stopped, that is no reason to wait. So this counts only if
                // `init` starts it again afterwards.
                let run = self.used.and_then(|used| self.runs.get(&used));
                self.has_asked_alone |= run.is_some_and(|run| run.is_known);
            }
            What::Log(text) => self.lines += text.matches(LOOKING).count(),
            What::PciRuns
            | What::TakeBack(_)
            | What::Off(_)
            | What::Connects(_)
            | What::Refused(_) => {}
        }
    }

    fn begins(&mut self, program: ProgramNumber, name: String, words: Vec<String>) {
        let run = Run {
            name: name.clone(),
            words,
            since: self.now,
            is_alive: true,
            is_known: false,
            offers: BTreeSet::new(),
        };
        if run.is_disk_server() {
            // "`disk` and `nvme` never run at the same time", and `stick-disk` is "instead of
            // `disk`".
            let is_alone = !self
                .runs
                .values()
                .any(|run| run.is_alive && run.is_disk_server());
            self.demand(is_alone, "two disk servers run at once");
        }
        match name.as_str() {
            "stick-disk" => self.stick_disk_begins(program, &run),
            "disk" | "nvme" => {
                // "`init` looks at those first", and "once `files` has used a disk, `init` never
                // changes to another one."
                let is_first = self.stick_disk.is_none();
                self.demand(is_first, "a disk is tried after `stick-disk`");
                let has_asked = std::mem::take(&mut self.has_asked_alone);
                self.demand(!has_asked, "`init` has asked `files` without a disk");
                if self.used.is_some() && !run.has("reset=yes") {
                    self.used = Some(program);
                }
                if let Some(At::Disk(number)) = self.given.get(&program)
                    && !run.has("reset=yes")
                {
                    self.codes.insert(*number, None);
                }
            }
            "files" => self.files_begin(&run),
            "stick" => {}
            _ if name.starts_with("usb/") => self.usb_begins(program, &run),
            _ => {}
        }
        self.runs.insert(program, run);
    }

    fn stick_disk_begins(&mut self, program: ProgramNumber, run: &Run) {
        self.demand(
            may_search(self.setup),
            "`stick-disk` starts without a reason",
        );
        // "After step 5, `init` never looks again", and "if `stick-disk` ends later, `init`
        // leaves it stopped".
        let is_first = self.stick_disk.replace(program).is_none();
        self.demand(is_first, "`stick-disk` starts a second time");
        // "There is no NVMe disk, or every one of them has ended with the code 2 after a look or
        // a start."
        let disks = (1..).zip(&self.setup.disks);
        let mut nvme = disks.filter(|(_, disk)| !disk.is_virtio);
        let is_free = nvme.all(|(number, _)| self.codes.get(&number) == Some(&Some(2)));
        self.demand(is_free, "`stick-disk` starts although an NVMe disk can fit");
        // The numbers of the steps, and the order of the table.
        let mut begun = self.runs.values();
        let is_early = !begun
            .any(|run| run.name == "files" || run.name == "stick" || run.name.starts_with("usb/"));
        self.demand(is_early, "`stick-disk` starts too late");
        // The first two steps.
        if self.setup.faults.is_empty() && self.setup.refused.is_none() {
            self.demand(self.lines == 1, "no line about the search before it");
        }
        // "It starts `stick-disk` with `partition=` or `boot-disk=`, as it would start `nvme`, and
        // with `drivers=` and the number of drivers for USB."
        let mut expected = vec![
            "stick-disk".to_owned(),
            meant(self.setup).unwrap_or_default(),
            format!("drivers={}", self.setup.used()),
        ];
        let mut words = run.words.clone();
        // `init` has stopped it before anybody could read its words.
        if words.is_empty() && self.setup.refused.is_some() {
            return;
        }
        expected[1..].sort_unstable();
        words[1..].sort_unstable();
        self.demand(
            words == expected,
            &format!("`stick-disk` has {words:?} and not {expected:?}"),
        );
    }

    /// Whether `stick-disk` runs or `init` has not heard of its end, and what it offers.
    fn known_stick_disk(&self) -> Option<&Run> {
        let run = self.runs.get(&self.stick_disk?)?;
        (!run.is_known).then_some(run)
    }

    fn usb_begins(&mut self, program: ProgramNumber, run: &Run) {
        let Some(At::Controller(number)) = self.given.get(&program).copied() else {
            return self.demand(false, "a driver for USB begins without its controller");
        };
        let is_named = run.name == format!("usb/{number}") && number <= self.setup.used();
        self.demand(is_named, "a driver has the wrong controller");
        let is_reset = run.has("reset=yes");
        let has_offer = self
            .known_stick_disk()
            .is_some_and(|run| run.offers.contains(usb_devices::DISKS_SERVICE));
        let is_searching = has_offer && !self.has_files;
        let is_alive = self
            .stick_disk
            .is_some_and(|number| self.runs[&number].is_alive);
        let controller = self.controllers.entry(number).or_default();
        let before = controller.clone();
        if is_reset {
            controller.needs_reset = false;
        } else {
            controller.has_served = true;
        }
        self.demand(!before.is_over, "a driver starts that must stay stopped");
        if run.has("disks=yes") {
            self.last_yes = Some(self.now);
            // "It starts the drivers for USB with `disks=yes`", but only in step 3. All that is
            // started again gets `disks=no`.
            self.demand(is_searching, "`disks=yes` outside of the search");
            self.demand(
                !before.has_served && !is_reset,
                "`disks=yes` for a driver that is started again",
            );
        } else if is_searching && is_alive && !is_reset {
            // "Or it cannot be started: […] the driver starts again as usual, with `disks=no`."
            let is_right = before.has_served || self.is_without_pci || self.setup.refused.is_some();
            self.demand(is_right, "a driver without `disks=yes` during the search");
        }
        if !is_reset {
            // "It starts `disk` with `reset=yes` […] and starts the real `disk`."
            let is_clean = !before.needs_reset;
            self.demand(
                is_clean,
                "a driver starts at a controller that needs a reset",
            );
        }
        // "In this order": `stick` is above `usb`.
        let has_stick = self.runs.values().any(|run| run.name == "stick");
        let is_right = has_stick || self.setup.refused.is_some();
        self.demand(is_right, "a driver for USB starts before `stick`");
        // Step 2 comes before step 3.
        let is_late = self
            .known_stick_disk()
            .is_none_or(|run| run.offers.contains(usb_devices::DISKS_SERVICE) || !run.is_alive);
        self.demand(
            is_late,
            "a driver for USB starts before `usb-disks` is there",
        );
    }

    fn files_begin(&mut self, run: &Run) {
        // `files.md`: without the setting, it is `no`.
        let yes = run.has("disk=yes");
        let is_clear = !yes || !run.has("disk=no");
        self.demand(is_clear, "`files` hears two things about the disk");
        // "`init` starts them after the driver of the disk, and before `files`."
        for number in 1..=self.setup.used() {
            let can_start = !self.setup.broken.contains(&"usb")
                && !self.setup.not_handed_over.contains(&usb_place(number))
                && self.setup.refused.is_none();
            let has_begun = self.controllers.contains_key(&number);
            self.demand(
                has_begun || !can_start,
                "`files` starts before the drivers for USB",
            );
        }
        self.has_files = true;
        let last = self.runs.iter().rev();
        let mut last = last.filter(|(_, run)| run.is_disk_server());
        let last = last.next().map(|(number, run)| (*number, run.clone()));
        if yes {
            let is_there = last
                .as_ref()
                .is_some_and(|(_, run)| run.offers.contains(disk::SERVICE) && !run.is_known);
            self.demand(is_there, "`files` starts with a disk that is not there");
            // "Otherwise it […] tells `files` to use RAM", and nobody looks again.
            self.demand(!self.is_in_ram, "`files` gets a disk after it had none");
            self.used = last.as_ref().map(|(number, _)| *number);
            let is_stick = last.is_some_and(|(_, run)| run.name == "stick-disk");
            self.is_bound |= is_stick;
            return;
        }
        self.is_in_ram = true;
        self.used = None;
        // Step 4 has to end before step 5 begins.
        if let Some((_, run)) = &last
            && run.name == "stick-disk"
        {
            let is_over = !run.is_alive || self.file_crashes >= 2;
            self.demand(is_over, "`files` does not wait for `stick-disk`");
        }
    }

    fn stops(&mut self, program: ProgramNumber) {
        let Some(run) = self.runs.get(&program).cloned() else {
            return;
        };
        if run.name.starts_with("usb/") && !run.has("reset=yes") {
            // "The drivers for USB go on in both cases."
            let has_reason = self.is_without_pci || !self.has_pci();
            self.demand(has_reason, "`init` stops a driver for USB without a reason");
        }
        if run.name != "stick-disk" {
            return;
        }
        // "`pci`: 'not found'."
        if self.is_bound {
            return self.demand(false, "`init` stops a `stick-disk` that `files` uses");
        }
        // A refused request means that it "cannot be started".
        if self.is_without_pci || self.setup.refused.is_some() {
            return;
        }
        let has = |service: &str| run.offers.contains(service);
        if has(disk::SERVICE) {
            return self.demand(false, "`init` stops a `stick-disk` that has found `/home`");
        }
        let (since, most) = if has(usb_devices::DISKS_SERVICE) {
            (self.last_yes.unwrap_or(run.since), FOR_DISK)
        } else {
            (run.since, FOR_USB_DISKS)
        };
        let time = self.now - since;
        let text = format!("`init` waits for {time} ms and not for {most} ms");
        self.demand((most..=most + SLACK).contains(&time), &text);
    }

    fn has_pci(&self) -> bool {
        let mut runs = self.runs.values();
        runs.any(|run| run.name == "pci" && run.is_alive)
    }

    fn ends(&mut self, program: ProgramNumber, code: Option<u64>) {
        let has_pci = self.has_pci();
        let Some(run) = self.runs.get_mut(&program) else {
            return;
        };
        run.is_alive = false;
        let run = run.clone();
        if run.name == "pci" {
            self.pci_crashes += 1;
            self.is_without_pci |= self.stick_disk.is_some();
        }
        if run.name == "files" {
            self.file_crashes += 1;
        }
        let is_reset = run.has("reset=yes");
        match self.given.get(&program).copied() {
            Some(At::Disk(number)) if !is_reset => {
                self.codes.insert(number, code);
            }
            Some(At::Controller(number)) => {
                let controller = self.controllers.entry(number).or_default();
                match (is_reset, code) {
                    (true, Some(0)) => {}
                    (true, _) => {
                        controller.needs_reset = true;
                        // "If the reset fails, `init` leaves this driver stopped". If `pci` has
                        // ended or `init` has stopped the reset, it can be tried again.
                        controller.is_unsure = true;
                    }
                    (false, Some(2)) if has_pci && !controller.needs_reset => {
                        controller.is_over = true;
                    }
                    (false, Some(2)) => controller.is_unsure = true,
                    (false, _) => {
                        controller.needs_reset = true;
                        controller.crashes += 1;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Goes through the list.
fn judge<'a>(setup: &'a Setup, history: &History) -> Judge<'a> {
    let mut judge = Judge {
        setup,
        now: 0,
        runs: BTreeMap::new(),
        controllers: BTreeMap::new(),
        given: BTreeMap::new(),
        codes: BTreeMap::new(),
        stick_disk: None,
        lines: 0,
        last_yes: None,
        is_without_pci: false,
        is_bound: false,
        used: None,
        is_in_ram: false,
        has_files: false,
        has_asked_alone: false,
        file_crashes: 0,
        pci_crashes: 0,
        problems: Vec::new(),
    };
    for (time, what) in &history.list {
        judge.now = *time;
        judge.go(what, |program| history.name(program).to_owned());
    }
    judge
}

/// What is wrong with this list.
pub fn problems(setup: &Setup, history: &History) -> Vec<String> {
    judge(setup, history).problems
}

/// Checks everything. `init` has nothing to do now.
pub fn check(started: &Started) {
    let setup = &started.setup;
    let history = started.history();
    let mut judge = judge(setup, &history);
    judge
        .problems
        .extend(started.computer.notes.borrow().problems.clone());

    let running = started.computer.running();
    let runs = |name: &str| running.contains_key(name);
    for name in ALWAYS {
        judge.demand(runs(name), &format!("{name} does not run"));
    }
    for name in WITH_SCREEN {
        // "Without a screen […] it then starts neither `keyboard`, `stick`, `usb` nor `screen`,
        // terminals or shells."
        let is_right = runs(name) == setup.has_screen;
        judge.demand(is_right, &format!("{name} is wrong"));
    }
    let is_quiet = setup.refused.is_none();
    if judge.pci_crashes < MOST && is_quiet {
        judge.demand(runs("pci") == setup.has_area, "`pci` is wrong");
    }
    // "If Hyle uses no USB controller, there is neither `usb` nor `stick`".
    if is_quiet {
        judge.demand(runs("stick") == (setup.used() > 0), "`stick` is wrong");
    }
    for number in 1..=setup.controllers.len() {
        let name = format!("usb/{number}");
        let controller = judge.controllers.entry(number).or_default().clone();
        let can_start = !setup.broken.contains(&"usb")
            && !setup.not_handed_over.contains(&usb_place(number))
            && is_quiet;
        let is_used = number <= setup.used();
        let must_run = is_used
            && can_start
            && !controller.is_over
            && !controller.is_unsure
            && controller.crashes < MOST
            && runs("pci");
        // "The drivers for USB go on in both cases", or "start again as usual".
        judge.demand(runs(&name) || !must_run, &format!("{name} does not run"));
        let may_run = is_used && !controller.is_over;
        judge.demand(!runs(&name) || may_run, &format!("{name} runs"));
    }
    // The table before the first offer: `init` takes every NVMe disk back that it does not use.
    if judge.stick_disk.is_some() {
        for number in 1..=setup.disks.len() {
            let is_quiet = !judge.runs.iter().any(|(program, run)| {
                run.is_alive && judge.given.get(program) == Some(&At::Disk(number))
            });
            judge.demand(is_quiet, &format!("a driver at disk {number} still runs"));
            let last = history.list.iter().rev().find_map(|(_, what)| match what {
                What::HandOver(place, _) if *place == disk_place(number) => Some(false),
                What::TakeBack(place) if *place == disk_place(number) => Some(true),
                _ => None,
            });
            judge.demand(last != Some(false), "a disk was never taken back");
        }
    }
    // Whoever is not used must not go on: "otherwise it stops `stick-disk`".
    if runs("stick-disk") {
        let is_right = judge.is_bound;
        judge.demand(is_right, "`stick-disk` runs, but `files` does not use it");
    }
    judge.demand(judge.lines <= 1, "the search is announced twice");
    let is_announced = judge.lines == 0 || may_search(setup);
    judge.demand(is_announced, "a search is announced that must not be");

    if !judge.problems.is_empty() {
        panic!("{}\n{}", judge.problems.join("\n"), started.report());
    }
}
