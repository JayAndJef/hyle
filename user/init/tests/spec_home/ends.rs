//! Programs that end before step 5, at each stage of the search and at each moment.

use runtime::start::PANICKED;

use crate::computer::{
    CRASHES, Controller, Decides, Disk, HANGS, Holds, Setup, Started, StickDisk, When, exits,
    usb_place,
};
use crate::history::What;
use crate::model::{Home, check, home};
use crate::rules::{LOOKING, SLACK};

fn has(words: &[String], word: &str) -> bool {
    words.iter().any(|other| other == word)
}

/// How the drivers of this controller began: `yes`, `reset` or `no`.
fn runs(started: &Started, name: &str) -> Vec<&'static str> {
    let begins = started.history().begins(name);
    let runs = begins.iter().map(|(_, words)| {
        if has(words, "disks=yes") {
            "yes"
        } else if has(words, "reset=yes") {
            "reset"
        } else {
            "no"
        }
    });
    runs.collect()
}

#[track_caller]
fn check_fault(started: &Started) {
    let hits = started.computer.notes.borrow().hits;
    assert_eq!(hits, 1, "the end has hit nobody\n{}", started.report());
}

/// "`stick-disk`, whatever its code is: 'not found'. `files` uses RAM", and the drivers for USB "go
/// on in both cases".
#[test]
fn stick_disk_ends_during_the_search() {
    for code in [0, 1, 2, 3, PANICKED] {
        for after in [100, 700, 15_000] {
            let controllers = [Controller::home().looked(Some(16_000)), Controller::empty()];
            let act = StickDisk::GOOD.ends(after, code);
            let started = Setup::new(&controllers).stick_disk(act).start();
            check(&started);
            assert_eq!(home(&started), Home::Ram);
            let files = started.history().begins("files")[0].0;
            let end = started.history().ends("stick-disk")[0];
            assert!(files - end <= SLACK, "{}", started.report());
            assert_eq!(runs(&started, "usb/1"), ["yes"], "{}", started.report());
            assert_eq!(runs(&started, "usb/2"), ["yes"]);
        }
    }
}

/// "An offer counts from the moment at which `init` has seen it." Here it ends at the same moment.
#[test]
fn stick_disk_ends_with_its_offer() {
    let controller = Controller::home().looked(Some(1_000));
    for code in [2, 3, PANICKED] {
        for after in [990, 1_000, 1_010, 1_020] {
            let act = StickDisk::GOOD.ends(after, code);
            let mut started = Setup::new(std::slice::from_ref(&controller))
                .stick_disk(act)
                .start();
            started.wait(500);
            // Both are right, as long as nobody is told to use what is known to be gone. The rules
            // look at that.
            assert!(!started.runs("stick-disk"));
            assert_eq!(started.history().begins("stick-disk").len(), 1);
            started.check_shells();
        }
    }
}

/// It cannot be started: "that counts as 'not found', and the drivers for USB get `disks=no`."
#[test]
fn stick_disk_cannot_start() {
    let mut setup = Setup::home();
    setup.broken.push("stick-disk");
    let started = setup.start();
    check(&started);
    assert_eq!(runs(&started, "usb/1"), ["no"]);
    assert!(started.computer.now() <= SLACK, "{}", started.report());
}

/// "Or `pci`: 'not found'. `files` uses RAM, and `pci` and the drivers for USB start again as usual,
/// with `disks=no`."
#[test]
fn pci_ends_during_the_search() {
    for code in [0, 1, PANICKED] {
        for time in [100, 700, 15_000] {
            let controllers = [Controller::home().looked(Some(16_000)), Controller::empty()];
            let setup = Setup::new(&controllers).fault(When::Time(time), "pci", code);
            let started = setup.start();
            check_fault(&started);
            assert_eq!(home(&started), Home::Ram, "{}", started.report());
            assert!(!started.runs("stick-disk"));
            for name in ["usb/1", "usb/2"] {
                assert_eq!(runs(&started, name), ["yes", "reset", "no"], "{name}");
            }
            assert_eq!(started.history().begins("pci").len(), 2);
            let files = started.history().begins("files")[0].0;
            assert!(files <= time + 2 * SLACK, "{}", started.report());
            started.check_shells();
        }
    }
}

/// The same before the drivers have begun. They never get `disks=yes` then.
#[test]
fn pci_ends_before_usb_disks_is_there() {
    let act = StickDisk::GOOD.offers(Some(3_000));
    let setup = Setup::home().stick_disk(act);
    let started = setup.fault(When::Time(1_000), "pci", PANICKED).start();
    check_fault(&started);
    assert_eq!(home(&started), Home::Ram, "{}", started.report());
    assert!(!started.runs("stick-disk"));
    assert!(!runs(&started, "usb/1").contains(&"yes"));
    started.check_shells();
}

/// If `pci` ends while `init` still looks at the NVMe disks, nothing of the search has begun. So all
/// of that begins again, and then the sticks have their turn.
#[test]
fn pci_ends_before_the_search() {
    let disk = Disk::other().look(exits(2).late(2_000));
    let setup = Setup::home().disks(&[disk.clone(), disk]);
    for time in [500, 2_500] {
        let setup = setup.clone().fault(When::Time(time), "pci", PANICKED);
        let started = setup.start();
        check_fault(&started);
        assert_eq!(home(&started), Home::Stick, "{}", started.report());
        assert_eq!(started.history().log().matches(LOOKING).count(), 1);
    }
}

/// "A driver for USB: `stick-disk` ends by itself if it knew that driver. […] The driver starts again
/// as usual, with `disks=no`."
#[test]
fn a_driver_ends_before_it_has_looked() {
    for code in [0, 1, 3, PANICKED] {
        for number in 1..=2 {
            let mut controllers = [Controller::home(), Controller::empty()];
            controllers[number - 1] = controllers[number - 1].clone().ends(500, code);
            let started = Setup::new(&controllers).start();
            check(&started);
            assert_eq!(home(&started), Home::Ram);
            let names = [format!("usb/{number}"), format!("usb/{}", 3 - number)];
            assert_eq!(runs(&started, &names[0]), ["yes", "reset", "no"]);
            assert_eq!(runs(&started, &names[1]), ["yes"], "{}", started.report());
        }
    }
}

/// "If the driver has ended with the code 2, `init` calls `take_back`, leaves it stopped". It has
/// looked before that, as `usb-devices.md` wants it, so the search goes on.
#[test]
fn a_driver_that_cannot_use_its_controller() {
    let broken = Controller::empty().looked(Some(200)).ends(400, 2);
    let started = Setup::new(&[broken, Controller::home()]).start();
    check(&started);
    assert_eq!(home(&started), Home::Stick);
    assert_eq!(runs(&started, "usb/1"), ["yes"]);
    assert!(!started.runs("usb/1"));
}

/// A driver that has looked, and whose sticks do not fit, may end: they "keep their result".
#[test]
fn a_driver_ends_after_it_has_looked() {
    for (holds, wanted) in [
        (vec![], Home::Stick),
        (vec![Holds::Other], Home::Stick),
        (vec![Holds::Unknown], Home::Ram),
    ] {
        let first = Controller::new(&holds).ends(2_000, PANICKED);
        let second = Controller::home().looked(Some(4_000));
        let started = Setup::new(&[first, second]).start();
        check(&started);
        assert_eq!(home(&started), wanted, "{}", started.report());
        assert_eq!(runs(&started, "usb/1"), ["yes", "reset", "no"]);
    }
    // The stick itself is gone.
    let first = Controller::home().ends(2_000, PANICKED);
    let second = Controller::empty().looked(Some(4_000));
    let started = Setup::new(&[first, second]).start();
    check(&started);
    assert_eq!(home(&started), Home::Ram);
}

/// A driver ends, and its controller cannot be reset. Neither the search nor the start may hang
/// because of that.
#[test]
fn a_controller_that_cannot_be_reset() {
    for reset in [HANGS, CRASHES, exits(1).late(9_000)] {
        let mut first = Controller::empty().ends(2_000, PANICKED);
        first.reset = reset;
        let second = Controller::home().looked(Some(4_000));
        let started = Setup::new(&[first, second]).start();
        check(&started);
        assert_eq!(home(&started), Home::Stick, "{}", started.report());
        assert!(!started.runs("usb/1"), "{}", started.report());
    }
}

/// "It cannot be started": the file is no program. Nobody ever calls `looked`.
#[test]
fn no_driver_can_start() {
    let mut setup = Setup::home();
    setup.broken.push("usb");
    let started = setup.start();
    check(&started);
    assert!(!started.runs("usb/1"));
    assert!(!started.runs("stick-disk"));
}

/// `stick` serves `/usb`, and the search does not need it.
#[test]
fn stick_ends_during_the_search() {
    let controller = Controller::home().looked(Some(3_000));
    for time in [50, 1_000, 2_900] {
        let setup = Setup::new(std::slice::from_ref(&controller));
        let started = setup.fault(When::Time(time), "stick", PANICKED).start();
        check_fault(&started);
        assert_eq!(home(&started), Home::Stick, "{}", started.report());
        assert_eq!(runs(&started, "usb/1"), ["yes"]);
        assert_eq!(started.history().begins("stick").len(), 2);
        started.check_shells();
    }
}

/// Two programs end at the same time.
#[test]
fn two_ends_at_once() {
    let programs = [
        "stick-disk",
        "pci",
        "usb/1",
        "usb/2",
        "clock",
        "log",
        "stick",
    ];
    for (index, first) in programs.iter().enumerate() {
        for second in &programs[index + 1..] {
            for time in [500, 1_500] {
                let controllers = [Controller::home(), Controller::empty().looked(Some(2_000))];
                let started = Setup::new(&controllers)
                    .fault(When::Time(time), first, PANICKED)
                    .fault(When::Time(time), second, PANICKED)
                    .start();
                let is_fatal = |who: &str| {
                    ["stick-disk", "pci", "usb/1"].contains(&who) || who == "usb/2" && time < 2_000
                };
                let wanted = if is_fatal(first) || is_fatal(second) {
                    Home::Ram
                } else {
                    Home::Stick
                };
                assert_eq!(
                    home(&started),
                    wanted,
                    "{first} {second}: {}",
                    started.report()
                );
                started.check_shells();
            }
        }
    }
}

/// Every program at every moment of a start. The rules look at each of them.
#[test]
fn any_end_at_any_moment() {
    // Everything goes quickly, so that there are few moments.
    let quick = |holds: &[Holds]| {
        let mut controller = Controller::new(holds).looked(Some(40));
        for stick in &mut controller.sticks {
            stick.arrives = 20;
            stick.takes = 10;
        }
        controller
    };
    let act = StickDisk::GOOD.offers(Some(20));
    let setup = Setup::new(&[quick(&[Holds::Home]), quick(&[Holds::Other])])
        .disks(&[Disk::other(), Disk::other()])
        .stick_disk(act);
    let calm = setup.clone().start();
    check(&calm);
    let moments = calm.computer.notes.borrow().moments;
    assert!((40..400).contains(&moments), "{moments}");
    let mut hits = 0;
    for who in [
        "stick-disk",
        "pci",
        "usb/1",
        "usb/2",
        "stick",
        "clock",
        "log",
        "files",
        "nvme",
        "keyboard",
    ] {
        for moment in 0..moments {
            for code in [PANICKED, 2] {
                // The code matters only for these.
                if code == 2 && !["stick-disk", "usb/1"].contains(&who) {
                    continue;
                }
                let started = setup.clone().fault(When::Moment(moment), who, code).start();
                if started.computer.notes.borrow().hits == 0 {
                    continue;
                }
                hits += 1;
                let home = home(&started);
                let is_safe = ["stick", "clock", "log", "keyboard", "files"].contains(&who);
                assert!(
                    home == Home::Stick || home == Home::Ram && !is_safe,
                    "{who} at {moment}: {home:?}\n{}",
                    started.report()
                );
                started.check_shells();
            }
        }
    }
    assert!(hits > 200, "{hits}");
}

/// The root program refuses each request of the start once. `init` has to go on with what it has.
#[test]
fn any_request_is_refused() {
    let setup = Setup::home();
    let calm = setup.clone().start();
    let history = calm.history();
    // Only those from the start of `stick-disk` to that of the driver.
    let is_near = |what: &What| matches!(what, What::Log(text) if text.contains(LOOKING));
    assert!(history.list.iter().any(|(_, what)| is_near(what)));
    let (first, last) = calm.requests_between("stick-disk", "usb/1");
    assert!(last - first > 10, "{first} {last}");
    for refused in first..=last {
        let mut setup = setup.clone();
        setup.refused = Some(refused);
        let started = setup.start();
        // It must come to an end, with a shell.
        started.check_shells();
        assert!(started.computer.now() <= 31_000, "{}", started.report());
        let home = home(&started);
        assert_eq!(home == Home::Stick, started.runs("stick-disk"));
    }
}

/// `stick-disk` hangs, and a driver ends meanwhile: the 35 seconds hold all the same.
#[test]
fn stick_disk_hangs_and_a_driver_ends() {
    let act = StickDisk::GOOD.decides(Decides::Never);
    let controllers = [
        Controller::home(),
        Controller::empty().ends(3_000, PANICKED),
    ];
    let started = Setup::new(&controllers).stick_disk(act).start();
    check(&started);
    let files = started.history().begins("files")[0].0;
    assert!(
        (35_000..=35_000 + 2 * SLACK).contains(&files),
        "{}",
        started.report()
    );
    assert_eq!(runs(&started, "usb/2"), ["yes", "reset", "no"]);
}

/// The same while the controller of that driver is being reset, which takes 10 seconds here. "It waits
/// […] for 35 seconds at most".
#[test]
fn a_slow_reset_does_not_make_the_wait_longer() {
    let mut second = Controller::empty().ends(20_000, PANICKED);
    second.reset = HANGS;
    let started = Setup::new(&[Controller::home(), second])
        .stick_disk(StickDisk::GOOD.decides(Decides::Never))
        .start();
    check(&started);
    assert_eq!(home(&started), Home::Ram);
    let files = started.history().begins("files")[0].0;
    let is_right = (35_000..=35_000 + 2 * SLACK).contains(&files);
    assert!(is_right, "{files}\n{}", started.report());
}

/// "It waits until `stick-disk` offers `disk`", and then "`init` starts `files`". `/home` is there after
/// 4 seconds, and the reset of another controller goes on until 12.
#[test]
fn a_slow_reset_does_not_hold_up_home() {
    let mut first = Controller::empty().ends(2_000, PANICKED);
    first.reset = HANGS;
    let second = Controller::home().looked(Some(4_000));
    let started = Setup::new(&[first, second]).start();
    check(&started);
    assert_eq!(home(&started), Home::Stick);
    let files = started.history().begins("files")[0].0;
    let is_right = (4_000..=4_000 + 2 * SLACK).contains(&files);
    assert!(is_right, "{files}\n{}", started.report());
}

/// The place of the first controller comes before those of the disks, and the last one after them.
/// So nobody may mix them up.
#[test]
fn the_places_differ() {
    assert!(usb_place(1) < crate::computer::disk_place(1));
    assert!(usb_place(4) > crate::computer::disk_place(9));
}
