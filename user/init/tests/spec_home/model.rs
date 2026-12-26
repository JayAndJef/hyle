//! Where `/home` must be, if nobody ends but the programs of which the setup says so.
//!
//! This is written a second time on purpose: `rules.rs` looks at what `init` has done, and
//! `computer.rs` lets `stick-disk` decide step by step. This looks only at the computer.

use crate::computer::{
    Act, At, Conf, Controller, Decides, Disk, Holds, Setup, Started, at, disk_place, usb_place,
};
use crate::history::What;
use crate::rules::{LOOKING, may_search};

/// Where `/home` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Ram,
    /// On the disk with this number.
    Disk(usize),
    Stick,
}

/// What follows from a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expected {
    pub home: Home,
    /// Whether `init` looks for a stick.
    pub searches: bool,
    /// Whether two times are so close that nobody can say what comes first.
    pub is_close: bool,
}

const fn without_search(home: Home) -> Expected {
    Expected {
        home,
        searches: false,
        is_close: false,
    }
}

/// How long `init` waits for `nvme`.
const FOR_NVME: u64 = 30_000;

/// The code with which the driver of a disk ends in time.
fn code(act: Act) -> Option<u64> {
    act.ends.filter(|_| act.after < FOR_NVME)
}

pub fn expected(setup: &Setup) -> Expected {
    let disks = || (1..).zip(&setup.disks);
    let mut virtio = disks().filter(|(_, disk)| disk.is_virtio);
    let names_one = setup.conf == Conf::Names;
    if !setup.has_area {
        return without_search(Home::Ram);
    }
    // "The first of these rules that fits decides". A mistake in `disk.partition` comes before
    // them: "Hyle then uses no disk at all".
    if matches!(setup.conf, Conf::Mistake(_)) {
        return without_search(Home::Ram);
    }
    if let Some((number, disk)) = virtio.next()
        && !names_one
    {
        let home = if disk.serve.serves {
            Home::Disk(number)
        } else {
            Home::Ram
        };
        return without_search(home);
    }
    let knows_boot_disk = setup.conf == Conf::Silent && setup.boot_disk != [0, 0];
    if !names_one && !knows_boot_disk {
        return without_search(Home::Ram);
    }

    let nvme: Vec<(usize, &Disk)> = disks().filter(|(_, disk)| !disk.is_virtio).collect();
    let can_start = |number| {
        !setup.not_handed_over.contains(&disk_place(number)) && !setup.missing.contains(&"nvme")
    };
    let chosen = match nvme[..] {
        [] => None,
        [one] => Some(one),
        _ => {
            let look = |number, disk: &Disk| code(disk.look).filter(|_| can_start(number));
            let codes = nvme.iter().map(|(number, disk)| look(*number, disk));
            let codes: Vec<_> = codes.collect();
            let fits = codes.iter().filter(|code| **code == Some(0)).count();
            let others = codes.iter().filter(|code| **code == Some(2)).count();
            if fits > 1 || fits + others < nvme.len() {
                // "One that has not answered could be the right one", and with two "nobody knows".
                return without_search(Home::Ram);
            }
            let place = codes.iter().position(|code| *code == Some(0));
            place.map(|place| nvme[place])
        }
    };
    if let Some((number, disk)) = chosen {
        if !can_start(number) {
            return without_search(Home::Ram);
        }
        if disk.serve.serves && disk.serve.after < FOR_NVME {
            return without_search(Home::Disk(number));
        }
        if code(disk.serve) != Some(2) {
            return without_search(Home::Ram);
        }
    }
    if !may_search(setup) {
        return without_search(Home::Ram);
    }
    let (found, is_close) = finds(setup);
    Expected {
        home: if found { Home::Stick } else { Home::Ram },
        searches: true,
        is_close,
    }
}

/// How far two times must be apart.
const APART: u64 = 100;

/// Whether `stick-disk` offers `disk` in time, and whether that is a close thing. All times count
/// from its start.
fn finds(setup: &Setup) -> (bool, bool) {
    let act = setup.stick_disk;
    if setup.broken.contains(&"stick-disk") {
        return (false, false);
    }
    let end = act.ends.map_or(u64::MAX, |(after, _)| after);
    // "It waits until that offers `usb-disks`, for 5 seconds at most."
    let Some(start) = act.offers else {
        return (false, false);
    };
    let mut is_close = start.abs_diff(5_000) < APART || start.abs_diff(end) < APART;
    if start > 5_000 || end < start {
        return (false, is_close);
    }
    // The drivers begin as soon as `usb-disks` is there.
    let decision = match act.decides {
        Decides::Never => return (false, is_close),
        Decides::At(time) => {
            is_close |= time.abs_diff(start + 35_000) < APART;
            Some(time).filter(|time| *time < start + 35_000)
        }
        Decides::ByThePage => {
            let (decision, is_near) = decision(setup, start);
            is_close |= is_near;
            decision
        }
    };
    let Some(decision) = decision else {
        return (false, is_close);
    };
    is_close |= decision.abs_diff(end) < APART;
    (decision < end, is_close)
}

/// When `stick-disk` decides that a stick fits, by the table in `stick-disk.md`.
fn decision(setup: &Setup, start: u64) -> (Option<u64>, bool) {
    let used = &setup.controllers[..setup.used()];
    // "Or it cannot be started: […] its 20 seconds pass."
    let is_missing = |number| {
        setup.not_handed_over.contains(&usb_place(number)) || setup.broken.contains(&"usb")
    };
    if (1..=used.len()).any(is_missing) {
        return (None, false);
    }
    let end = |controller: &Controller| controller.ends.map_or(u64::MAX, |(after, _)| after);
    let mut last = 0;
    let mut is_close = false;
    for controller in used {
        let Some(looked) = controller.looked else {
            return (None, false);
        };
        is_close |= looked.abs_diff(end(controller)) < APART;
        if end(controller) < looked {
            return (None, is_close);
        }
        last = last.max(looked);
    }
    // One stick after another.
    let mut sticks: Vec<_> = used
        .iter()
        .flat_map(|controller| {
            controller
                .sticks
                .iter()
                .map(move |stick| (stick, controller))
        })
        .collect();
    sticks.sort_by_key(|(stick, _)| stick.arrives);
    let mut free = 0;
    let mut results = Vec::new();
    for (stick, controller) in &sticks {
        free = free.max(stick.arrives) + stick.takes.min(5_000);
        is_close |= stick.takes.abs_diff(5_000) < APART || free.abs_diff(end(controller)) < APART;
        results.push(free);
    }
    let decision = last.max(free);
    is_close |= (start + decision).abs_diff(20_000) < APART;
    let mut fits = 0;
    for ((stick, controller), result) in sticks.iter().zip(results) {
        let end = end(controller);
        is_close |= decision.abs_diff(end) < APART;
        // "Keeps its result if that is 'does not fit'. Otherwise it counts as unknown."
        let is_lost = end < result || end < decision && stick.holds == Holds::Home;
        match stick.holds {
            _ if is_lost || stick.takes >= 5_000 => return (None, is_close),
            Holds::Home => fits += 1,
            Holds::Unknown => return (None, is_close),
            Holds::Other => {}
        }
    }
    let is_found = fits == 1 && start + decision < 20_000;
    (is_found.then_some(start + decision), is_close)
}

/// Where `/home` is, as the last file server has heard it.
pub fn home(started: &Started) -> Home {
    let history = started.history();
    let mut server = Home::Ram;
    let mut last = Home::Ram;
    let mut place = 0;
    for (_, what) in &history.list {
        match what {
            What::HandOver(device, _) => {
                if let At::Disk(number) = at(*device) {
                    place = number;
                }
            }
            What::Begins(program, words) => {
                let has = |word: &str| words.iter().any(|other| other == word);
                match history.name(*program) {
                    "stick-disk" => server = Home::Stick,
                    "disk" | "nvme" => server = Home::Disk(place),
                    "files" => last = if has("disk=yes") { server } else { Home::Ram },
                    _ => {}
                }
            }
            _ => {}
        }
    }
    last
}

/// Compares a computer with the model, and looks at what the shells see.
#[track_caller]
pub fn check(started: &Started) {
    let expected = expected(&started.setup);
    assert!(!expected.is_close, "nobody knows what is right here");
    assert_eq!(home(started), expected.home, "{}", started.report());
    let log = started.history().log();
    let searches = log.contains(LOOKING);
    assert_eq!(searches, expected.searches, "{}", started.report());
    let runs = started.runs("stick-disk");
    let act = started.setup.stick_disk;
    let must_run = expected.home == Home::Stick && act.ends.is_none();
    assert!(
        runs == must_run || act.ends.is_some(),
        "{}",
        started.report()
    );
    if expected.home == Home::Ram {
        // "Writes that to the log".
        let rest = log.rsplit(LOOKING).next().unwrap();
        let mut lines = rest.lines().filter(|line| line.starts_with("init: "));
        let has_reason = lines.any(|line| {
            let line = line.to_lowercase();
            ["ram", "disk", "stick"]
                .iter()
                .any(|word| line.contains(word))
        });
        assert!(has_reason, "no reason: {}", started.report());
    }
    if started.setup.has_screen {
        started.check_shells();
    }
}
