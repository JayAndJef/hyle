//! Two things at once, and an end of every program at every moment.

use protocol::pci;
use runtime::start::PANICKED;

use crate::computer::{CRASHES, Disk, FilesAct, HANGS, SERVES, Setup, Started, exits};

/// How many moments the start of this computer has.
fn moments(setup: &Setup) -> usize {
    let started = setup.clone().start();
    started.computer.notes.borrow().moments
}

/// Computers with everything that can happen in a search, each with the disk that is right. No
/// driver waits, so that there are few moments.
fn computers() -> Vec<(Setup, Option<usize>)> {
    let bad = Disk::right().look(exits(1)).serve(exits(1));
    let mute = Disk::right().look(CRASHES).serve(CRASHES).reset(exits(1));
    let cases = [
        (vec![Disk::right()], Some(1)),
        (vec![Disk::virtio()], Some(1)),
        (vec![Disk::other(), Disk::right()], Some(2)),
        (vec![Disk::right(), Disk::other(), Disk::other()], Some(1)),
        (vec![Disk::right(), bad.clone()], None),
        (vec![mute, Disk::right()], None),
        (vec![bad], None),
        (vec![Disk::right().serve(CRASHES), Disk::other()], None),
        (vec![Disk::other()], None),
        (vec![], None),
    ];
    // Half of them have an IOMMU. `random.rs` has all mixtures.
    let cases = (0..).zip(cases);
    let cases = cases.map(|(index, (disks, used))| {
        let is_limited = index % 2 == 1;
        (Setup::new(&disks).limited(is_limited), used)
    });
    cases.collect()
}

/// "If `pci` ends during the search, or while the driver for the chosen disk gets ready, `init`
/// stops the driver and resets its disk as soon as the new `pci` runs. Then the whole search
/// begins again." In the end, the same disk is used as without that.
#[test]
fn pci_can_end_at_each_moment() {
    for (setup, used) in computers() {
        for moment in 0..moments(&setup) {
            let started = setup.clone().fault(moment, "pci", PANICKED).start();
            started.check_used(used);
        }
    }
}

/// The same twice in one start, with up to 30 moments in between.
#[test]
fn pci_can_end_at_two_moments() {
    for disks in [
        vec![Disk::other(), Disk::right()],
        vec![Disk::right()],
        vec![Disk::virtio()],
    ] {
        let used = Some(disks.len());
        let setup = Setup::new(&disks);
        for first in 0..moments(&setup) {
            for second in (first + 1 + first % 3..first + 32).step_by(9) {
                let setup = setup.clone().fault(first, "pci", PANICKED);
                let started = setup.fault(second, "pci", PANICKED).start();
                started.check_used(used);
            }
        }
    }
}

/// `pci` ends while a disk is looked at that does not answer, or while its reset runs. The new
/// `pci` resets this disk before anything else.
#[test]
fn an_interrupted_disk_is_reset_first() {
    let slow = Disk::right()
        .look(exits(0).late(1_000))
        .reset(exits(0).late(1_000));
    let setup = Setup::new(&[Disk::other(), slow.clone()]);
    for moment in (0..moments(&setup)).step_by(7) {
        let started = setup.clone().fault(moment, "pci", PANICKED).start();
        started.check_used(Some(2));
    }
    let slow = Disk {
        serve: vec![SERVES.late(1_000)],
        ..slow
    };
    let setup = Setup::new(&[slow]);
    for moment in (0..moments(&setup)).step_by(7) {
        let started = setup.clone().fault(moment, "pci", PANICKED).start();
        started.check_used(Some(1));
    }
}

/// "Then the whole search begins again, at most 5 times. After that, `files` uses RAM."
#[test]
fn pci_that_ends_in_every_search_does_not_keep_the_shells_from_starting() {
    // Each search takes 29 seconds, so there are never 5 ends within a minute.
    let slow = Disk::right().look(HANGS).serve(HANGS);
    for disks in [vec![slow.clone()], vec![slow, Disk::other()]] {
        for count in 1..=8 {
            let mut setup = Setup::new(&disks);
            // The disk answers as soon as `pci` does not end any more.
            let mut acts = vec![HANGS; count];
            acts.push(exits(0));
            setup.disks[0].look.clone_from(&acts);
            if disks.len() == 1 {
                acts.pop();
                acts.push(SERVES);
                setup.disks[0].serve = acts;
            } else {
                setup.disks[0].serve = vec![SERVES];
            }
            setup.disks[0].reset = vec![exits(0)];
            for end in 1..=count {
                setup = setup.fault(end * 2_900, "pci", PANICKED);
            }
            let started = setup.start();
            // 6 searches in all, if the last of them is not interrupted.
            started.check_used((count <= 5).then_some(1));
            let drivers = started.drivers();
            let tries = drivers.iter().filter(|line| !line.starts_with("reset"));
            let searches = tries.filter(|line| line.ends_with('1')).count();
            assert!(searches <= 7, "{}", started.report());
        }
    }
}

/// "If a program crashes 5 times within one minute, `init` leaves it and all that depends on it
/// stopped". Then there is no driver, and the shells run all the same.
#[test]
fn pci_can_end_for_good() {
    for (setup, _) in computers() {
        for first in (0..moments(&setup)).step_by(3) {
            let mut setup = setup.clone();
            for end in 0..5 {
                setup = setup.fault(first + end * 6, "pci", PANICKED);
            }
            let started = setup.start();
            if !started.runs("pci") {
                assert_eq!(started.driver(), None, "{}", started.report());
            }
        }
    }
}

/// Every other program can end at each moment too. "`log`, `clock`, `power`: nobody" is stopped
/// with them, so the search goes on.
#[test]
fn everybody_else_can_end_at_each_moment() {
    let disks = [Disk::other(), Disk::right()];
    let setup = Setup::new(&disks);
    let names = ["log", "clock", "files", "screen"];
    for moment in 0..moments(&setup) + 20 {
        for name in names {
            let started = setup.clone().fault(moment, name, PANICKED).start();
            started.check_used(Some(2));
        }
    }
}

/// `pci` and another program end at the same moment, or shortly after one another.
#[test]
fn pci_and_another_program_end_together() {
    let disks = [Disk::right(), Disk::other()];
    let setup = Setup::new(&disks);
    for moment in 0..moments(&setup) {
        for name in ["log", "clock", "files", "driver"] {
            // Together, or up to three moments later.
            let distance = moment % 4;
            let setup = setup.clone().fault(moment, "pci", PANICKED);
            let started = setup.fault(moment + distance, name, PANICKED).start();
            let used = started.used();
            // The end of the driver is one of the table, so the disk can stay unused then.
            let is_right = used == Some(1) || name == "driver" && used.is_none();
            assert!(is_right, "{name} {distance}: {}", started.report());
        }
    }
}

/// The other way round: `init` leaves the search to start `log` or `clock` again, and `pci` ends
/// before the search goes on. "Then the whole search begins again" also here.
#[test]
fn pci_can_end_while_the_search_waits_for_another_program() {
    let disks = [Disk::right(), Disk::other()];
    let setup = Setup::new(&disks);
    for moment in 0..moments(&setup) {
        for distance in [1, 2, 4, 5, 8] {
            let name = ["log", "clock"][distance % 2];
            let setup = setup.clone().fault(moment, name, PANICKED);
            let started = setup.fault(moment + distance, "pci", PANICKED).start();
            started.check_used(Some(1));
        }
    }
}

/// The driver ends with any code at each moment. The code 0 of a program that was only to look
/// cannot be told from its own.
#[test]
fn the_driver_can_end_at_each_moment() {
    for (setup, used) in computers() {
        for moment in 0..moments(&setup) {
            let code = [1, 3, PANICKED][moment % 3];
            let started = setup.clone().fault(moment, "driver", code).start();
            let found = started.used();
            assert!(found == used || found.is_none(), "{}", started.report());
        }
    }
}

/// "`init` never asks `files` for anything while `disk` is missing … So it starts `disk` again
/// before everything else."
#[test]
fn the_driver_comes_before_everything_else() {
    for disk in [Disk::right(), Disk::virtio()] {
        for others in [
            &["files"][..],
            &["shell/1"],
            &["files", "shell/2"],
            &["log", "files", "clock"],
            &["screen", "shell/3"],
            &["pipes"],
            &["pci", "files"],
        ] {
            let mut started = Setup::new(std::slice::from_ref(&disk)).start();
            started.pass(60_000);
            let mut ends = vec![("driver", PANICKED)];
            ends.extend(others.iter().map(|name| (*name, PANICKED)));
            started.end_now(&ends);
            started.check_used(Some(1));
            // And in the other order.
            started.pass(60_000);
            ends.reverse();
            started.end_now(&ends);
            started.check_used(Some(1));
        }
    }
}

/// The driver ends again while `init` starts it, at each moment.
#[test]
fn a_restart_can_be_interrupted_at_each_moment() {
    for disk in [Disk::right(), Disk::virtio()] {
        for who in ["pci", "driver", "files", "log"] {
            for distance in (0..60).step_by(2) {
                let setup = Setup::new(&[disk.clone(), Disk::other()]);
                // The virtio disk is the only one that is looked for.
                let mut started = setup.start();
                started.pass(60_000);
                let now = started.computer.notes.borrow().moments;
                started.add_fault(now + distance, who, PANICKED);
                started.end_now(&[("driver", PANICKED)]);
                started.check_used(Some(1));
            }
        }
    }
}

/// "`init` never asks `files` for anything while `disk` is missing." Here the driver ends while
/// `init` prepares a new file server, at each moment. The old shells have left something at
/// `files` that `init` takes back.
#[test]
fn nobody_asks_files_while_the_driver_is_missing() {
    for disk in [Disk::right(), Disk::virtio()] {
        for first in ["files", "shell/1", "screen"] {
            for distance in (0..40).step_by(2) {
                let mut started = Setup::new(std::slice::from_ref(&disk)).start();
                started.pass(60_000);
                let now = started.computer.notes.borrow().moments;
                started.add_fault(now + distance, "driver", PANICKED);
                started.end_now(&[(first, PANICKED)]);
                started.check_used(Some(1));
            }
        }
    }
}

/// "`disk`, because nobody can switch it off otherwise." `files` keeps running, and the disk
/// stays the same.
#[test]
fn pci_can_end_after_the_search() {
    for (setup, used) in computers() {
        let mut started = setup.start();
        let files = started.number("files");
        for _ in 0..3 {
            started.end("pci", PANICKED);
            started.check_used(used);
            assert_eq!(started.number("files"), files, "{}", started.report());
        }
        let mut looks = started.drivers();
        looks.retain(|line| line.starts_with("look"));
        let count = started.computer.notes.borrow().setup.disks.len();
        assert_eq!(looks.len(), if count > 1 { count } else { 0 });
    }
}

/// "`init` never changes to another one": also if the disk of `/home` is gone, and another one
/// has the right partition now.
#[test]
fn a_copy_that_comes_later_is_never_used() {
    let old = Disk {
        look: vec![exits(0), exits(2)],
        ..Disk::right().serves(&[SERVES, exits(2)])
    };
    let copy = Disk {
        look: vec![exits(2), exits(0)],
        ..Disk::right()
    };
    for who in ["driver", "pci"] {
        let mut started = Setup::new(&[old.clone(), copy.clone()]).start();
        started.check_used(Some(1));
        started.end(who, PANICKED);
        assert_eq!(started.driver(), None, "{}", started.report());
        for _ in 0..3 {
            started.end("files", PANICKED);
            started.check_used(None);
            started.end("pci", PANICKED);
        }
        let mut other = started.drivers();
        other.retain(|line| line.ends_with('2'));
        assert_eq!(other, ["look 2"]);
    }
}

/// A new disk comes in front of the old one while `init` runs. The place decides, not the order.
#[test]
fn a_new_disk_in_front_changes_nothing() {
    for is_virtio in [false, true] {
        let mut started = Setup::new(&[Disk::right()]).start();
        started.check_used(Some(1));
        let (maker, model, class) = if is_virtio {
            (0x1af4, 0x1042, 0x01_0000)
        } else {
            (0x144d, 0xa808, 0x01_0802)
        };
        let place = pci::Place(0x40);
        started
            .computer
            .notes
            .borrow_mut()
            .setup
            .others
            .push(pci::Device {
                place,
                maker,
                model,
                class,
            });
        for who in ["driver", "pci", "driver"] {
            started.end(who, PANICKED);
            started.check_used(Some(1));
        }
    }
}

/// The driver and `files` have trouble in the same start: the driver ends while `files` looks,
/// and the next file server crashes, hangs, or loses its driver too.
#[test]
fn the_driver_and_files_fail_in_turn() {
    let acts = [
        FilesAct::Works,
        FilesAct::Crashes,
        FilesAct::Hangs,
        FilesAct::DriverEnds(PANICKED),
        FilesAct::DriverEnds(2),
    ];
    for disk in [Disk::right(), Disk::virtio()] {
        for first in acts {
            for second in acts {
                for third in acts {
                    let setup =
                        Setup::new(std::slice::from_ref(&disk)).files(&[first, second, third]);
                    let started = setup.start();
                    let acts = [first, second, third];
                    let crashes =
                        acts.map(|act| !matches!(act, FilesAct::Works | FilesAct::DriverEnds(_)));
                    // Without any crash of `files`, the disk stays, unless it has changed.
                    let changes = acts.contains(&FilesAct::DriverEnds(2)) && !disk.is_virtio;
                    if !crashes.contains(&true) && !changes {
                        started.check_used(Some(1));
                    }
                    if first == FilesAct::DriverEnds(2) && !disk.is_virtio {
                        started.check_used(None);
                    }
                }
            }
        }
    }
}

/// The offer and the end of the 30 seconds come together, or the end of the driver does. `files`
/// must never hear of a disk whose driver was stopped.
#[test]
fn the_last_moment_has_one_outcome() {
    for after in (29_970..=30_030).step_by(10) {
        for act in [SERVES, exits(0), exits(2), CRASHES] {
            let check = |started: Started| {
                let used = started.used();
                assert_eq!(
                    used.is_some(),
                    started.driver().is_some(),
                    "{}",
                    started.report()
                );
            };
            check(Setup::new(&[Disk::right().serve(act.late(after))]).start());
            let look = Disk::right().look(act.late(after));
            check(Setup::new(&[look, Disk::other()]).start());
        }
    }
}
