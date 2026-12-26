//! What happens after `files` has begun, above all "if `stick-disk` ends later".

use runtime::start::PANICKED;

use crate::computer::{Controller, Disk, FilesAct, Holds, Setup, Started, exits};
use crate::model::{Home, check, home};
use crate::rules::LOOKING;

fn count(started: &Started, name: &str) -> usize {
    started.history().begins(name).len()
}

/// The numbers of everybody who runs.
fn numbers(started: &Started) -> Vec<(String, u64)> {
    let running = started.computer.running();
    let numbers = running.iter();
    numbers
        .map(|(name, number)| (name.clone(), number.get()))
        .collect()
}

/// "If `stick-disk` ends later, `init` leaves it stopped […]. `files` then goes on with `/bin`
/// alone". "Nobody" is stopped with it.
#[test]
fn stick_disk_ends_later() {
    for code in [0, 1, 2, 3, PANICKED] {
        let mut started = Setup::home().start();
        check(&started);
        let mut before = numbers(&started);
        started.end("stick-disk", code);
        before.retain(|(name, _)| name != "stick-disk");
        assert_eq!(numbers(&started), before, "{}", started.report());
        started.check_shells();
        // Also not after some time.
        started.wait(120_000);
        assert_eq!(numbers(&started), before, "{}", started.report());
        assert_eq!(count(&started, "stick-disk"), 1);
    }
}

/// "As if `disk` were left stopped": a new `files` gets `disk=no` then. "It does the same if `files`
/// must be started again while `disk` is left stopped."
#[test]
fn files_ends_after_stick_disk() {
    let mut started = Setup::home().start();
    started.end("stick-disk", PANICKED);
    started.end("files", PANICKED);
    assert_eq!(home(&started), Home::Ram, "{}", started.report());
    assert_eq!(count(&started, "files"), 2);
    assert_eq!(count(&started, "shell/1"), 2);
    started.check_shells();
    assert_eq!(count(&started, "stick-disk"), 1);
}

/// Both at once. The order in which `init` hears of them does not matter.
#[test]
fn both_end_at_once() {
    for ends in [["stick-disk", "files"], ["files", "stick-disk"]] {
        let mut started = Setup::home().start();
        started.wait(61_000);
        started.end_now(&ends.map(|name| (name, PANICKED)));
        assert_eq!(home(&started), Home::Ram, "{}", started.report());
        started.check_shells();
    }
}

/// A new `files` finds the same `stick-disk`, which has room for it.
#[test]
fn files_ends_alone() {
    let mut started = Setup::home().start();
    let stick_disk = started.number("stick-disk");
    started.end("files", PANICKED);
    assert_eq!(home(&started), Home::Stick, "{}", started.report());
    assert_eq!(started.number("stick-disk"), stick_disk);
    started.check_shells();
}

/// "If `stick-disk` ends while `files` is still looking for its file system": it is left stopped, so
/// there is no other start of `files` with a disk.
#[test]
fn stick_disk_ends_while_files_looks() {
    for code in [2, 3, PANICKED] {
        let setup = Setup::home().files(&[FilesAct::Ends("stick-disk", code)]);
        let started = setup.start();
        assert!(!started.runs("stick-disk"));
        assert_eq!(count(&started, "stick-disk"), 1);
        assert!(count(&started, "files") <= 2, "{}", started.report());
        if count(&started, "files") == 2 {
            assert_eq!(home(&started), Home::Ram, "{}", started.report());
        }
        started.check_shells();
    }
}

/// "If `files` crashes twice before `init` has filled `/bin` […], `init` starts it with `disk=no`."
#[test]
fn a_damaged_file_system() {
    let setup = Setup::home().files(&[FilesAct::Crashes]);
    let started = setup.start();
    assert_eq!(home(&started), Home::Stick, "{}", started.report());
    let setup = Setup::home().files(&[FilesAct::Crashes, FilesAct::Crashes]);
    let started = setup.start();
    assert_eq!(home(&started), Home::Ram, "{}", started.report());
    assert_eq!(count(&started, "files"), 3);
    started.check_shells();
}

/// "`usb/1` to `usb/8`: nobody. […] its sticks as pulled out, also the one with `/home`." The driver
/// starts again with `disks=no`.
#[test]
fn a_driver_ends_later() {
    for number in 1..=2 {
        let controllers = [Controller::home(), Controller::empty()];
        let mut started = Setup::new(&controllers).start();
        let name = format!("usb/{number}");
        let mut before = numbers(&started);
        started.end(&name, PANICKED);
        let mut after = numbers(&started);
        before.retain(|(other, _)| *other != name);
        after.retain(|(other, _)| *other != name);
        assert_eq!(after, before, "{}", started.report());
        assert!(!started.words(&name).contains(&"disks=yes".to_owned()));
    }
}

/// "If `pci` ends later, all drivers for USB end with it", and nobody else. `stick-disk` "does not end
/// by itself, also not if the stick is gone".
#[test]
fn pci_ends_later() {
    let controllers = [Controller::home(), Controller::empty()];
    let mut started = Setup::new(&controllers).start();
    let mut before = numbers(&started);
    started.end("pci", PANICKED);
    let mut after = numbers(&started);
    let is_other = |(name, _): &(String, u64)| name != "pci" && !name.starts_with("usb/");
    before.retain(is_other);
    after.retain(is_other);
    assert_eq!(after, before, "{}", started.report());
    for name in ["usb/1", "usb/2"] {
        assert!(!started.words(name).contains(&"disks=yes".to_owned()));
    }
    assert_eq!(count(&started, "stick-disk"), 1);
}

/// "`log`, `clock`: nobody", and "`stick`: nobody".
#[test]
fn others_end_later() {
    for who in ["log", "clock", "stick"] {
        let mut started = Setup::home().start();
        let mut before = numbers(&started);
        started.end(who, PANICKED);
        let mut after = numbers(&started);
        before.retain(|(name, _)| name != who);
        after.retain(|(name, _)| name != who);
        assert_eq!(after, before, "{who}: {}", started.report());
    }
}

/// "After step 5, `init` never looks again", whatever ends then.
#[test]
fn nobody_looks_again() {
    for holds in [vec![], vec![Holds::Other]] {
        let mut started = Setup::new(&[Controller::new(&holds)]).start();
        assert_eq!(home(&started), Home::Ram);
        for who in ["pci", "usb/1", "files", "stick", "clock", "log"] {
            started.end(who, PANICKED);
            assert_eq!(home(&started), Home::Ram, "{who}: {}", started.report());
        }
        assert_eq!(count(&started, "stick-disk"), 1);
        let log = started.history().log();
        assert_eq!(log.matches(LOOKING).count(), 1, "{log}");
    }
}

/// "Once `files` has used a disk, `init` never changes to another one": if the NVMe disk is not there
/// any more, a stick is no replacement.
#[test]
fn a_disk_that_is_lost_later_is_no_reason() {
    let setup = Setup::home().disks(&[Disk::right()]);
    let mut started = setup.start();
    assert_eq!(home(&started), Home::Disk(1));
    started.end("nvme", 2);
    started.end("files", PANICKED);
    assert_eq!(home(&started), Home::Ram, "{}", started.report());
    started.end("pci", PANICKED);
    assert_eq!(count(&started, "stick-disk"), 0);
    let log = started.history().log();
    assert!(!log.contains(LOOKING), "{log}");
}

/// The same if it has never fitted for certain.
#[test]
fn a_disk_that_was_unsure_is_no_reason_later() {
    let setup = Setup::home().disks(&[Disk::right().serve(exits(1))]);
    let mut started = setup.start();
    assert_eq!(home(&started), Home::Ram);
    for who in ["pci", "files", "usb/1"] {
        started.end(who, PANICKED);
    }
    assert_eq!(count(&started, "stick-disk"), 0, "{}", started.report());
}
