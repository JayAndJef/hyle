//! How long `init` waits, and that nobody waits who need not.

use crate::computer::{
    Conf, Controller, Decides, Disk, HANGS, Holds, Setup, Started, StickDisk, When, exits,
    usb_place,
};
use crate::model::{Home, check, home};
use crate::rules::{FOR_DISK, SLACK};

/// When the first file server has begun.
fn files_at(started: &Started) -> u64 {
    started.history().begins("files")[0].0
}

fn begins_at(started: &Started, name: &str) -> u64 {
    started.history().begins(name)[0].0
}

#[track_caller]
fn check_time(started: &Started, time: u64, wanted: u64) {
    let is_right = (wanted..=wanted + SLACK).contains(&time);
    assert!(is_right, "{time} and not {wanted}\n{}", started.report());
}

/// Whether `usb/1` has got `disks=yes` at first.
fn has_yes(started: &Started) -> bool {
    let (_, words) = started.history().begins("usb/1").remove(0);
    words.contains(&"disks=yes".to_owned())
}

/// "It waits until that offers `usb-disks`, for 5 seconds at most. If it does not, or cannot be
/// started, that counts as 'not found', as in step 5, and the drivers for USB get `disks=no`."
#[test]
fn five_seconds_for_usb_disks() {
    for (offers, is_in_time) in [
        (Some(0), true),
        (Some(10), true),
        (Some(3_000), true),
        (Some(4_900), true),
        (Some(5_100), false),
        (Some(29_000), false),
        (None, false),
    ] {
        let act = StickDisk::GOOD.offers(offers);
        let started = Setup::home().stick_disk(act).start();
        check(&started);
        assert_eq!(home(&started) == Home::Stick, is_in_time, "{offers:?}");
        assert_eq!(has_yes(&started), is_in_time, "{}", started.report());
        let begin = begins_at(&started, "stick-disk");
        let usb = begins_at(&started, "usb/1") - begin;
        check_time(&started, usb, offers.unwrap_or(5_000).min(5_000));
        if !is_in_time {
            // Nobody waits for anything else then.
            check_time(&started, files_at(&started) - begin, 5_000);
            assert!(!started.runs("stick-disk"));
        }
    }
}

/// The same if it ends before that, but then nobody waits any longer.
#[test]
fn an_end_before_usb_disks_ends_the_wait() {
    for after in [0, 500, 4_800] {
        for code in [2, 3, 0] {
            let act = StickDisk::GOOD.offers(None).ends(after, code);
            let started = Setup::home().stick_disk(act).start();
            check(&started);
            assert!(!has_yes(&started));
            let begin = begins_at(&started, "stick-disk");
            check_time(&started, begins_at(&started, "usb/1") - begin, after);
            check_time(&started, files_at(&started) - begin, after);
        }
    }
}

/// "It waits until `stick-disk` offers `disk` or ends, for 35 seconds at most, counted from the start
/// of the last of these drivers."
#[test]
fn thirty_five_seconds_for_disk() {
    for (at, is_in_time) in [
        (1_000, true),
        (19_000, true),
        (24_900, true),
        (28_000, true),
        (34_900, true),
        (35_100, false),
        (38_000, false),
    ] {
        let act = StickDisk::GOOD.decides(Decides::At(at));
        let started = Setup::home().stick_disk(act).start();
        check(&started);
        assert_eq!(home(&started) == Home::Stick, is_in_time, "{at}");
        let usb = begins_at(&started, "usb/1");
        check_time(&started, files_at(&started) - usb, at.min(FOR_DISK));
        assert_eq!(started.runs("stick-disk"), is_in_time);
    }
    let act = StickDisk::GOOD.decides(Decides::Never);
    let started = Setup::home().stick_disk(act).start();
    check(&started);
    let usb = begins_at(&started, "usb/1");
    check_time(&started, files_at(&started) - usb, FOR_DISK);
}

/// The time does not begin with `stick-disk`, and also not with the first driver.
#[test]
fn the_last_driver_counts() {
    // `usb-disks` comes after 4.8 seconds, and `disk` 34.8 seconds after that.
    let act = StickDisk::GOOD.offers(Some(4_800));
    let act = act.decides(Decides::At(4_800 + 34_800));
    let started = Setup::home().stick_disk(act).start();
    check(&started);
    assert_eq!(home(&started), Home::Stick);

    // `pci` needs 2 seconds for each `hand_over`. So the third driver begins 6 seconds after
    // `stick-disk`, and 4 after the first one.
    for (after_the_last, wanted) in [(34_800, Home::Stick), (35_300, Home::Ram)] {
        let act = StickDisk::GOOD.decides(Decides::At(6_000 + after_the_last));
        let mut setup = Setup::new(&vec![Controller::home(); 3]).stick_disk(act);
        setup.hand_over_takes = 2_000;
        let started = setup.start();
        let begin = begins_at(&started, "stick-disk");
        check_time(&started, begins_at(&started, "usb/3") - begin, 6_000);
        assert_eq!(home(&started), wanted, "{}", started.report());
    }
}

/// "It waits until `stick-disk` offers `disk` or ends": not longer, whatever the answer is.
#[test]
fn nobody_waits_longer_than_stick_disk() {
    for (holds, looked) in [
        (Holds::Home, 1_000),
        (Holds::Other, 1_000),
        (Holds::Home, 7_000),
        (Holds::Unknown, 7_000),
        (Holds::Home, 19_500),
        (Holds::Other, 19_500),
    ] {
        let controller = Controller::new(&[holds]).looked(Some(looked));
        let started = Setup::new(&[controller]).start();
        check(&started);
        let usb = begins_at(&started, "usb/1");
        check_time(&started, files_at(&started) - usb, looked);
    }
}

/// A driver that never says that it has looked: `stick-disk` gives up after its 20 seconds, and
/// `init` hears of that at once.
#[test]
fn a_driver_that_hangs_costs_twenty_seconds() {
    let controllers = [Controller::home(), Controller::empty().looked(None)];
    let started = Setup::new(&controllers).start();
    check(&started);
    let begin = begins_at(&started, "stick-disk");
    check_time(&started, files_at(&started) - begin, 20_000);
}

/// "Or it cannot be started: […] otherwise its 20 seconds pass."
#[test]
fn a_driver_that_cannot_start_costs_twenty_seconds() {
    for number in 1..=2 {
        let mut setup = Setup::new(&[Controller::home(), Controller::home()]);
        setup.not_handed_over.insert(usb_place(number));
        let started = setup.start();
        check(&started);
        let begin = begins_at(&started, "stick-disk");
        check_time(&started, files_at(&started) - begin, 20_000);
    }
}

/// "In all other cases, […] nobody waits for USB." Every driver hangs here, so whoever waits for
/// one needs seconds.
#[test]
fn without_a_search_nobody_waits() {
    let controllers = vec![Controller::home().looked(None); 3];
    let setup = Setup::new(&controllers).stick_disk(StickDisk::GOOD.offers(None));
    let mut unknown = setup.clone();
    unknown.boot_disk = [0, 0];
    let mut no_file = setup.clone();
    no_file.missing.push("stick-disk");
    let mut no_usb = setup.clone();
    no_usb.missing.push("usb");
    let mut no_screen = setup.clone();
    no_screen.has_screen = false;
    let mut no_area = setup.clone();
    no_area.has_area = false;
    let no_controller = Setup::new(&[]);
    for setup in [
        unknown,
        no_file,
        no_usb,
        no_screen,
        no_area,
        no_controller,
        setup.clone().interrupts(0),
        setup.clone().conf(Conf::Unreadable),
        setup.clone().conf(Conf::Mistake("disk.partition = 5")),
        setup.clone().disks(&[Disk::virtio()]),
        setup.clone().disks(&[Disk::right()]),
        setup.clone().disks(&[Disk::other(), Disk::right()]),
        setup.disks(&[Disk::right().serve(exits(1))]),
    ] {
        let started = setup.start();
        check(&started);
        let now = started.computer.now();
        assert!(now <= SLACK, "{now} ms\n{}", started.report());
    }
}

/// A disk that needs its time does not get more of it because of the sticks.
#[test]
fn a_disk_that_does_not_answer_costs_nothing_more() {
    let disk = Disk::right().serve(HANGS);
    let with = Setup::home().disks(std::slice::from_ref(&disk)).start();
    let without = Setup::new(&[]).disks(&[disk]).start();
    assert_eq!(home(&with), Home::Ram);
    let difference = files_at(&with).abs_diff(files_at(&without));
    assert!(difference <= SLACK, "{difference}\n{}", with.report());
}

/// "`clock` or `log`: it starts them again as usual, and goes on waiting. The 35 seconds do not begin
/// again."
#[test]
fn an_end_of_clock_or_log_does_not_begin_the_time_again() {
    for who in ["clock", "log"] {
        for time in [100, 3_000, 20_000, 24_000] {
            let act = StickDisk::GOOD.decides(Decides::Never);
            let setup = Setup::home().stick_disk(act);
            let started = setup.fault(When::Time(time), who, 101).start();
            assert_eq!(started.computer.notes.borrow().hits, 1);
            assert_eq!(home(&started), Home::Ram);
            let usb = begins_at(&started, "usb/1");
            check_time(&started, files_at(&started) - usb, FOR_DISK);
            assert_eq!(started.history().begins(who).len(), 2);

            // And whoever comes in time still counts.
            let act = StickDisk::GOOD.decides(Decides::At(34_800));
            let setup = Setup::home().stick_disk(act);
            let started = setup.fault(When::Time(time), who, 101).start();
            assert_eq!(home(&started), Home::Stick, "{}", started.report());
            started.check_shells();
        }
    }
}
