//! The driver of the disk that was chosen: before its first offer nothing is tried twice, and
//! after that no other disk is used.

use runtime::start::PANICKED;

use crate::computer::{CRASHES, Disk, FilesAct, HANGS, SERVES, Setup, Started, exits};

fn start(disks: &[Disk]) -> Started {
    Setup::new(disks).start()
}

/// What has happened since the last `files yes` or `files no`.
fn since_files(started: &Started) -> Vec<String> {
    let story = started.story();
    let last = story.iter().rposition(|line| line.starts_with("files "));
    story[last.unwrap() + 1..].to_vec()
}

/// "If the driver for the chosen disk ends like this, `files` uses RAM." "Until a driver has
/// offered the service `disk` for the first time, nothing is tried twice."
#[test]
fn the_chosen_disk_has_one_try() {
    let ends = [exits(0), exits(1), exits(2), exits(3), CRASHES, HANGS];
    for serve in ends {
        for reset in ends {
            for is_limited in [false, true] {
                for others in 0..2 {
                    let mut disks = vec![Disk::right().serve(serve).reset(reset)];
                    disks.extend(vec![Disk::other(); others]);
                    let mut started = Setup::new(&disks).limited(is_limited).start();
                    started.check_used(None);
                    let mut drivers = started.drivers();
                    drivers.retain(|line| !line.starts_with("look"));
                    // "Ends with 0 after `look=yes`, or with 2": every other end needs a reset.
                    let expected = if serve == exits(2) {
                        vec!["serve 1"]
                    } else {
                        vec!["serve 1", "reset 1"]
                    };
                    assert_eq!(drivers, expected, "{}", started.report());
                    // Nor is there a second try when `files` or `pci` starts again.
                    let count = started.drivers().len();
                    started.end("files", PANICKED);
                    started.check_used(None);
                    started.end("log", PANICKED);
                    assert_eq!(started.drivers().len(), count, "{}", started.report());
                }
            }
        }
    }
}

/// "1. `take_back`. 2. It starts `disk` with `reset=yes`, and waits for its end. 3. If the code
/// is 0, it calls `device_is_off`, for this one and for all earlier drivers. It also does that
/// if an IOMMU limits the disk, whatever the code is. 4. In both cases, it calls `take_back`
/// again and starts the real `disk`."
#[test]
fn after_a_crash_there_are_four_steps() {
    for disk in [Disk::right(), Disk::virtio()] {
        for reset in [exits(0), exits(1), exits(2), exits(3), CRASHES, HANGS] {
            for is_limited in [false, true] {
                // For a virtio disk, `init` waits for this end without a limit, as the second
                // step says. On paper, that would be for ever.
                if disk.is_virtio && reset == HANGS {
                    continue;
                }
                let setup = Setup::new(&[disk.clone().reset(reset)]).limited(is_limited);
                let mut started = setup.start();
                started.end("driver", PANICKED);
                started.check_used(Some(1));
                let end = reset.ends.map(|(_, code)| format!("end {code}"));
                let end = end.unwrap_or("stop".to_owned());
                let crash = format!("end {PANICKED}");
                let mut expected = vec![&*crash, "back 1", "reset 1", &end];
                if reset == exits(0) || is_limited {
                    expected.extend(["off serve 1", "off reset 1"]);
                }
                expected.extend(["back 1", "serve 1", "offer 1"]);
                let mut story = since_files(&started);
                if let Some(at) = story.iter().position(|line| line == "off reset 1")
                    && story[at + 1] == "off serve 1"
                {
                    story.swap(at, at + 1);
                }
                assert_eq!(story, expected, "{reset:?} {is_limited}");
            }
        }
    }
}

/// "For this one and for all earlier drivers of the same disk for which it has not done so.
/// Otherwise their RAM stays unused until a later reset works."
#[test]
fn a_later_reset_frees_all_earlier_drivers() {
    for disk in [Disk::right(), Disk::virtio()] {
        let resets = [exits(1), CRASHES, exits(1), exits(0), exits(1), exits(0)];
        let mut started = start(&[disk.resets(&resets)]);
        for (crash, reset) in resets.iter().enumerate() {
            started.end("driver", PANICKED);
            started.check_used(Some(1));
            let story = started.story();
            let freed = story.iter().filter(|line| line.starts_with("off ")).count();
            // Two programs for each crash.
            let expected = match crash {
                0..3 => 0,
                3 | 4 => 8,
                _ => 12,
            };
            assert_eq!(freed, expected, "{reset:?}: {}", started.report());
        }
    }
}

/// A failed reset during the search keeps the RAM too, also if all other disks answer well.
#[test]
fn a_reset_says_nothing_about_other_disks() {
    // `pci` ends while the first disk is looked at, and its reset fails.
    let first = Disk {
        look: vec![HANGS, exits(1)],
        ..Disk::right().reset(exits(1))
    };
    let disks = [first, Disk::other(), Disk::right()];
    let started = Setup::new(&disks).fault(100, "pci", 1).start();
    started.check_used(None);
    let story = started.story();
    let freed: Vec<_> = story
        .iter()
        .filter(|line| line.starts_with("off"))
        .collect();
    assert_eq!(freed, ["off look 2", "off look 3"], "{}", started.report());
}

/// "Every other end of a driver after its first offer counts as a crash, whatever its code is."
/// "`disk`: nobody" is stopped with it.
#[test]
fn every_end_after_the_offer_is_a_crash() {
    for disk in [Disk::right(), Disk::virtio()] {
        for code in [0, 1, 3, 101, PANICKED] {
            let mut started = start(std::slice::from_ref(&disk));
            let files = started.number("files");
            // "If a program crashes 5 times within one minute, `init` leaves it stopped."
            for crash in 1..=5 {
                started.pass(14_000);
                started.end_now(&[("driver", code)]);
                assert_eq!(started.number("files"), files, "{}", started.report());
                assert_eq!(
                    started.driver().is_some(),
                    crash < 5,
                    "{}",
                    started.report()
                );
            }
            // "`files` goes on with `/bin` alone." "It does the same if `files` must be started
            // again while `disk` is left stopped."
            let count = started.drivers().len();
            started.end("files", PANICKED);
            started.check_used(None);
            started.end("pci", PANICKED);
            started.end("clock", PANICKED);
            assert_eq!(started.driver(), None);
            assert_eq!(started.drivers().len(), count, "{}", started.report());

            // Slow crashes are never too many.
            let mut started = start(std::slice::from_ref(&disk));
            for _ in 0..12 {
                started.pass(15_000);
                started.end_now(&[("driver", code)]);
                assert!(started.driver().is_some(), "{}", started.report());
            }
        }
    }
}

/// "If `nvme` ends with the code 2 after its first offer, the disk has changed. Then `init`
/// leaves the driver stopped, and starts `files` with `disk=no` if it has not used the disk
/// yet."
#[test]
fn a_disk_that_has_changed_is_left_alone() {
    for others in 0..3 {
        let mut disks = vec![Disk::right()];
        disks.extend(vec![Disk::other(); others]);
        // While it serves, and as the answer of the next driver.
        for is_next in [false, true] {
            let first = disks[0].clone();
            disks[0] = if is_next {
                first.serves(&[SERVES, exits(2)])
            } else {
                first
            };
            let mut started = start(&disks);
            started.check_used(Some(1));
            let files = started.number("files");
            started.end("driver", if is_next { PANICKED } else { 2 });
            assert_eq!(started.driver(), None, "{}", started.report());
            assert_eq!(started.number("files"), files);
            let count = started.drivers().len();
            for who in ["pci", "log", "files", "pci", "files"] {
                started.end(who, PANICKED);
                assert_eq!(started.driver(), None, "{}", started.report());
            }
            started.check_used(None);
            assert_eq!(started.drivers().len(), count, "{}", started.report());
        }
    }
}

/// The same code of a virtio disk means nothing special, because only `nvme` looks at what is on
/// a disk.
#[test]
fn the_code_2_of_a_virtio_disk_is_a_crash() {
    let mut started = start(&[Disk::virtio()]);
    for _ in 0..8 {
        started.end("driver", 2);
        started.check_used(Some(1));
    }
}

/// "An offer counts from the moment at which `init` has seen it." If the driver ends before
/// that, everything is as if it had never offered anything.
#[test]
fn an_offer_that_init_has_not_seen_does_not_count() {
    for code in [0, 1, 3, PANICKED] {
        let started = start(&[Disk::right().serve(SERVES.then(0, code))]);
        started.check_used(None);
        assert_eq!(started.drivers(), ["serve 1", "reset 1"]);
    }
    let started = start(&[Disk::right().serve(SERVES.then(0, 2))]);
    started.check_used(None);
    assert_eq!(started.drivers(), ["serve 1"]);
}

/// "If `nvme` ends 5 times in a row without a new offer, it is left stopped too, because each
/// attempt can take so long that there are never 5 crashes within a minute."
#[test]
fn a_disk_that_never_answers_again_is_given_up() {
    let bad = exits(1).late(25_000);
    for serve in [bad, CRASHES.late(20_000), exits(0).late(14_000)] {
        for reset in [
            exits(0),
            exits(1),
            exits(0).late(20_000),
            exits(1).late(25_000),
        ] {
            let disk = Disk::right().serves(&[SERVES, serve]).reset(reset);
            let mut started = start(&[disk]);
            started.check_used(Some(1));
            let files = started.number("files");
            started.end("driver", PANICKED);
            started.wait(400_000);
            assert_eq!(started.driver(), None, "{}", started.report());
            assert_eq!(started.number("files"), files);
            let tries = started.drivers();
            let tries = tries.iter().filter(|line| *line == "serve 1").count() - 1;
            // It is open whether the end of the driver that had served is the first of the 5.
            assert!([4, 5].contains(&tries), "{tries}: {}", started.report());
            started.end("files", PANICKED);
            started.check_used(None);
        }
    }
}

/// The 5 ends must be in a row: a new offer begins the count again.
#[test]
fn a_new_offer_begins_the_count_again() {
    let bad = exits(1).late(25_000);
    let serves = [SERVES, bad, bad, bad, SERVES, bad, bad, bad, SERVES];
    let mut started = start(&[Disk::right().serves(&serves)]);
    for tries in [5, 9] {
        started.end("driver", PANICKED);
        started.wait(200_000);
        started.check_used(Some(1));
        let drivers = started.drivers();
        let serves = drivers.iter().filter(|line| *line == "serve 1").count();
        assert_eq!(serves, tries, "{}", started.report());
    }
}

/// "If `disk` ends before that, `init` starts it again first. If it ends while `files` is still
/// looking for its file system, `init` starts `files` again too."
#[test]
fn files_starts_again_if_the_driver_ends_while_it_looks() {
    for disk in [Disk::right(), Disk::virtio()] {
        for code in [0, 1, 3, PANICKED] {
            let setup =
                Setup::new(std::slice::from_ref(&disk)).files(&[FilesAct::DriverEnds(code)]);
            let started = setup.start();
            started.check_used(Some(1));
            let mut story = started.story();
            story.retain(|line| line.starts_with("files") || line.starts_with("offer"));
            let expected = ["offer 1", "files yes", "files ends", "offer 1", "files yes"];
            assert_eq!(story, expected, "{}", started.report());
        }
    }
}

/// "Then `init` leaves the driver stopped, and starts `files` with `disk=no` if it has not used
/// the disk yet."
#[test]
fn files_does_without_a_disk_that_changes_while_it_looks() {
    let setup = Setup::new(&[Disk::right()]).files(&[FilesAct::DriverEnds(2)]);
    let mut started = setup.start();
    started.check_used(None);
    assert_eq!(started.driver(), None, "{}", started.report());
    started.end("files", PANICKED);
    started.check_used(None);
    assert_eq!(started.drivers(), ["serve 1"]);
}

/// "If `files` crashes twice before `init` has filled `/bin` and read the settings of the user,
/// `init` starts it with `disk=no`". "After that, it stops `files`, and counts this as a
/// crash."
#[test]
fn a_damaged_file_system_costs_two_crashes() {
    for disk in [Disk::right(), Disk::virtio()] {
        let acts = [
            FilesAct::Crashes,
            FilesAct::Hangs,
            FilesAct::CrashesAt(0),
            FilesAct::CrashesAt(3),
        ];
        for first in acts {
            let started = Setup::new(std::slice::from_ref(&disk))
                .files(&[first])
                .start();
            started.check_used(Some(1));
            for second in acts {
                let setup = Setup::new(std::slice::from_ref(&disk)).files(&[first, second]);
                let started = setup.start();
                started.check_used(None);
            }
        }
    }
}

/// The same with a crash at each request of `init`: one is no reason to do without the disk.
#[test]
fn files_can_crash_once_at_each_request() {
    for request in 0..30 {
        let acts = [FilesAct::CrashesAt(request)];
        let started = Setup::new(&[Disk::right()]).files(&acts).start();
        started.check_used(Some(1));
    }
}

/// "There are three exceptions … If `files` crashes too often with a disk, `init` starts it once
/// more without one."
#[test]
fn files_that_crashes_too_often_does_without_the_disk() {
    let mut started = start(&[Disk::right(), Disk::other()]);
    for _ in 0..4 {
        started.end_now(&[("files", PANICKED)]);
        started.check_used(Some(1));
    }
    started.end_now(&[("files", PANICKED)]);
    started.check_used(None);
}

/// "`init` tries `connect` every 10 ms for this, for 5 seconds at most, and for `nvme` for 30
/// seconds."
#[test]
fn a_virtio_disk_has_five_seconds() {
    let started = start(&[Disk::virtio().serve(SERVES.late(4_900))]);
    started.check_used(Some(1));
    let started = start(&[Disk::virtio().serve(HANGS)]);
    let now = started.computer.now();
    assert!((5_000..6_000).contains(&now), "{now}");
}

/// "It waits for each server only once, for 30 seconds at most. After that, it writes to the log
/// that the server does not answer, and goes on."
#[test]
fn a_virtio_driver_that_never_serves_is_in_the_log() {
    let started = start(&[Disk::virtio().serve(HANGS)]);
    let log = started.log();
    let mut lines = log.lines();
    assert!(
        lines.any(|line| line.contains("disk does not answer")),
        "{log}"
    );
}

/// "A virtio disk is there only for Hyle, so for `disk` everything is as after a crash."
#[test]
fn a_virtio_disk_has_more_than_one_try() {
    for end in [exits(1), exits(2), exits(3), CRASHES] {
        for tries in 1..=4 {
            let mut serves = vec![end; tries];
            serves.push(SERVES);
            let started = start(&[Disk::virtio().serves(&serves)]);
            started.check_used(Some(1));
        }
    }
}
