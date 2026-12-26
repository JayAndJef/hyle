//! The search for the stick. Each line of the tables in `docs/spec/stick-disk.md` has a test.

use partitions::Wanted;
use protocol::usb_devices::Task;
use stick_disk::{End, Settings, Useless};

use super::gpt::{DISK, LINUX, OWN};
use super::paper::{Cache, Misstep, Stick};
use super::world::{
    DRIVER, SERVED, START, World, home, other, right, run, sized_stick, stick_with,
};

const HOME: &str = "stick-disk: /home is on the stick 0781:5567, 1 MiB";
const NONE: &str = "stick-disk: no stick has a partition for /home";
const TWO: &str = "WARN stick-disk: two sticks fit, so Hyle uses none of them for /home";
const UNREADABLE: &str =
    "WARN stick-disk: the stick 0781:5567 cannot be read, so Hyle uses none for /home";
const DRIVERS: &str =
    "WARN stick-disk: a driver for USB does not answer, so Hyle uses no stick for /home";
const NOT_USED: &str = "WARN stick-disk: Hyle does not use the stick 0781:5567 for /home: ";

/// Runs the server with these sticks at one driver, and returns how it ends, and its log.
fn find(sticks: impl IntoIterator<Item = Stick>) -> (End, Vec<String>) {
    let world = World::new();
    for (number, stick) in (1..).zip(sticks) {
        world.borrow_mut().driver().plug(number, stick);
    }
    let end = run(&world);
    let log = world.borrow().log.clone();
    (end, log)
}

/// Does the same, and expects that no stick is used.
fn find_none(sticks: impl IntoIterator<Item = Stick>) -> Vec<String> {
    let (end, log) = find(sticks);
    assert_eq!((end, end.code()), (End::NoStick, 2));
    log
}

#[test]
fn the_right_stick_is_used_and_the_others_are_passed_on() {
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().plug(1, home());
        world.driver().plug(2, other());
        world
            .driver()
            .plug(3, Stick::new(vec![0; 51_200], 512, 0..0));
        // Afterwards, it wants no other, not even a copy.
        world.later(3_000, |world| {
            world.driver().plug(4, home());
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.log, [HOME]);
    let left = [1, 2, 3].map(|number| world.driver().device(number).left_with);
    assert_eq!(left, [None, Some(Task::PassOn), Some(Task::PassOn)]);
    assert!(!world.driver().device(4).is_wanted);
    assert_eq!(world.driver().device(4).stick.orders, 0);
}

#[test]
fn a_partition_can_be_named() {
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=1 partition={OWN}");
    assert_eq!(run(&world), SERVED);
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=1 partition={LINUX}");
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().log, [NONE]);
}

#[test]
fn large_sectors_and_a_protected_stick() {
    let gpt = super::gpt::Gpt::new(64, 64 + 255);
    let mut stick = sized_stick(&gpt, 4_096);
    stick.is_protected = true;
    let (end, log) = find([stick]);
    assert_eq!(end, SERVED);
    assert_eq!(log, [format!("{HOME}, only for reading")]);
}

#[test]
fn no_stick_fits() {
    assert_eq!(find_none([]), [NONE]);
    assert_eq!(find_none([other()]), [NONE]);
    let mut printer = home();
    printer.inquiry[0] = 2;
    assert_eq!(find_none([printer]), [NONE]);
    let mut odd = home();
    odd.capacity = Some([0, 0, 16, 0, 0, 0, 2, 8]);
    assert_eq!(find_none([odd]), [NONE]);
}

#[test]
fn a_reader_without_a_card_does_not_fit() {
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        let mut reader = home();
        reader.no_card = true;
        world.driver().plug(1, reader);
        world.driver().plug(2, home());
    }
    assert_eq!(run(&world), SERVED);
    let offered = world.borrow().offered.unwrap() - START;
    assert!((2_000..3_000).contains(&offered), "{offered}");
}

#[test]
fn a_stick_that_takes_a_moment_is_used() {
    let mut stick = home();
    stick.not_ready = 20;
    assert_eq!(find([stick]).0, SERVED);
}

#[test]
fn several_fit() {
    assert_eq!(find_none([home(), home()]), [TWO]);
}

#[test]
fn an_unknown_stick_spoils_everything() {
    let mut broken = home();
    broken.bad.insert(1);
    let log = find_none([broken, home()]);
    assert_eq!(log, [UNREADABLE]);
    // Also one that hangs. The look at it ends after 5 seconds.
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().plug(1, home());
        world.driver().hangs_after = Some(3);
    }
    assert_eq!(run(&world), End::NoStick);
    let world = world.borrow();
    assert_eq!(
        (world.now - START, &*world.log),
        (5_000, &[UNREADABLE.into()][..])
    );
}

#[test]
fn errors_on_the_line_get_one_more_attempt() {
    for order in 0..60 {
        for misstep in [Misstep::Line, Misstep::TooLong, Misstep::Short(3)] {
            let mut stick = home();
            stick.missteps.insert(order, misstep);
            let (end, log) = find([stick]);
            assert!(matches!(end, SERVED | End::NoStick), "{order} {log:?}");
            if misstep == Misstep::Line {
                assert_eq!(end, SERVED, "{order} {log:?}");
            }
        }
    }
}

#[test]
fn a_reset_during_the_search_does_not_matter() {
    let world = World::with(home());
    run(&world);
    let commands = world.borrow_mut().stick().commands.len();
    for command in 0..commands {
        let mut stick = home();
        stick.reasons_at.insert(command, (6, 0x29));
        let (end, log) = find([stick]);
        assert_eq!((end, &*log), (SERVED, &[HOME.into()][..]), "{command}");
    }
}

/// Returns how many orders the stick gets before the command for its cache.
fn orders_before_the_cache() -> usize {
    let world = World::with(home());
    run(&world);
    let mut world = world.borrow_mut();
    assert_eq!(world.stick().commands.last().unwrap()[0], 0x35);
    // This command has no data.
    world.stick().orders - 2
}

#[test]
fn the_cache_is_tested_before_the_offer() {
    // It takes 3 seconds at most, and the reset comes after that.
    for cache in [Cache::Hangs, Cache::Refuses, Cache::Unknown] {
        let world = World::with(home());
        world.borrow_mut().stick().cache = cache;
        assert_eq!(run(&world), SERVED, "{cache:?}");
        let mut world = world.borrow_mut();
        let offered = world.offered.unwrap() - START;
        let time = if cache == Cache::Hangs { 3_000 } else { 0 };
        assert!((time..time + 200).contains(&offered), "{cache:?} {offered}");
        assert_eq!(world.stick().count(0x35), 1);
        assert_eq!(world.stick().resets, usize::from(cache != Cache::Unknown));
        assert_eq!(world.log, [HOME]);
    }
    // One command, also after an error on the line. That says nothing about the stick.
    let before = orders_before_the_cache();
    for order in [before, before + 1] {
        let world = World::with(home());
        world
            .borrow_mut()
            .stick()
            .missteps
            .insert(order, Misstep::Line);
        assert_eq!(run(&world), SERVED);
        assert_eq!(world.borrow_mut().stick().resets, 1);
        assert!(world.borrow_mut().stick().count(0x35) <= 1);
    }
}

#[test]
fn a_stick_that_is_gone_before_the_offer() {
    let before = orders_before_the_cache();
    // Pulled out, another card, and a driver that hangs. No client ever sees such a stick.
    for trouble in 0..4 {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let stick = world.stick();
            match trouble {
                0 => stick.gone_at = Some(before),
                1 => stick.reasons.push_back((Some(0x35), 6, 0x28)),
                2 => {
                    // The reset fails too.
                    stick.missteps.insert(before, Misstep::TooLong);
                    stick.missteps.insert(before + 1, Misstep::Line);
                }
                _ => world.driver().hangs_after = Some(before),
            }
        }
        assert_eq!(run(&world), End::NoStick, "{trouble}");
        let world = world.borrow();
        assert_eq!(
            (world.offered, &*world.log),
            (None, &[UNREADABLE.into()][..])
        );
        assert!(world.now - START < 10_000);
    }
}

#[test]
fn settings_of_no_use() {
    let read = |words: &str| Settings::read(words.split(' '), |_| {}).map_err(Useless::end);
    let id = format!("partition={OWN}");
    for words in ["drivers=1", "drivers=1 partition=5", "drivers=1 boot-disk="] {
        assert_eq!(read(words), Err(End::NoStick), "{words}");
    }
    assert_eq!(
        read(&format!("drivers=1 {id} boot-disk=x")),
        Err(End::NoStick)
    );
    for drivers in ["", "drivers=0", "drivers=9", "drivers=+1", "drivers="] {
        assert_eq!(read(&format!("{id} {drivers}")), Err(End::CannotStart));
    }
    let both = read(&format!("drivers=8 {id} boot-disk={DISK}")).unwrap();
    assert_eq!((both.drivers, both.wanted), (8, Wanted::Partition(OWN)));
}

#[test]
fn the_right_number_with_a_wrong_table() {
    let mut gpt = right();
    gpt.entries.push(gpt.entries[0]);
    let log = find_none([stick_with(&gpt)]);
    let reason = "several partitions have the type of Hyle";
    assert_eq!(log, [format!("{NOT_USED}{reason}"), NONE.into()]);

    // The header names the disk, but the list is damaged.
    let mut stick = home();
    stick.bytes[1_024 + 200] ^= 1;
    let log = find_none([stick]);
    assert_eq!(
        log,
        [
            format!("{NOT_USED}the list of partitions is damaged"),
            NONE.into()
        ]
    );
}

#[test]
fn a_stick_that_is_too_large_does_not_fit() {
    let mut stick = home();
    stick.capacity = Some([0xff, 0xff, 0xff, 0xff, 0, 0, 2, 0]);
    let log = find_none([stick]);
    assert_eq!(
        log,
        [format!("{NOT_USED}it has more than 2 TiB"), NONE.into()]
    );
    let mut stick = other();
    stick.capacity = Some([0xff, 0xff, 0xff, 0xff, 0, 0, 2, 0]);
    assert_eq!(find([home(), stick]).0, SERVED);
}

#[test]
fn a_driver_that_does_not_look() {
    let world = World::with(home());
    world.borrow_mut().driver().never_looks = true;
    assert_eq!(run(&world), End::NoStick);
    let world = world.borrow();
    assert_eq!(
        (world.now - START, &*world.log),
        (20_000, &[DRIVERS.into()][..])
    );

    // One of two is missing.
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=2 boot-disk={DISK}");
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().log, [DRIVERS]);
}

#[test]
fn two_drivers() {
    let world = World::with(other());
    {
        let mut world = world.borrow_mut();
        world.settings = format!("drivers=2 boot-disk={DISK}");
        world.add_driver(DRIVER + 1).plug(1, home());
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.log, [HOME]);
    let left = world.driver().device(1).left_with;
    assert_eq!(left, Some(Task::PassOn));
}

/// Checks that the log says why no stick is used, if that is so: one is unknown.
fn check_unknown(log: &[String], end: End) {
    assert_eq!(log.contains(&UNREADABLE.to_owned()), end == End::NoStick);
}

#[test]
fn a_driver_that_ends() {
    // It has not looked yet. The other one is in the middle of an order that hangs.
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.settings = format!("drivers=2 boot-disk={DISK}");
        world.driver().hangs_after = Some(5);
        world.add_driver(DRIVER + 1).never_looks = true;
        world.later(700, |world| world.end(DRIVER + 1));
    }
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().now - START, 700);
    assert!(world.borrow().log.contains(&DRIVERS.to_owned()));

    // It has looked. What counts is whether its stick could have been the right one.
    for (stick, end) in [(other(), SERVED), (home(), End::NoStick)] {
        let world = World::with(stick);
        {
            let mut world = world.borrow_mut();
            world.settings = format!("drivers=2 boot-disk={DISK}");
            world.later(700, |world| world.end(DRIVER));
            world.later(300, |world| {
                world.add_driver(DRIVER + 1).plug(1, home());
            });
        }
        assert_eq!(run(&world), end);
        check_unknown(&world.borrow().log, end);
    }
}

#[test]
fn a_stick_that_is_pulled_out() {
    for (stick, end) in [(other(), SERVED), (home(), End::NoStick)] {
        let world = World::with(stick);
        {
            let mut world = world.borrow_mut();
            world.driver().never_looks = true;
            world.later(700, |world| world.driver().pull(1));
            world.later(300, |world| {
                world.driver().plug(2, home());
                world.driver().never_looks = false;
            });
        }
        assert_eq!(run(&world), end);
        check_unknown(&world.borrow().log, end);
    }
}

#[test]
fn a_refused_offer_and_the_time_for_everything() {
    let world = World::with(home());
    world.borrow_mut().refuses_offer = true;
    let end = run(&world);
    assert_eq!((end, end.code()), (End::CannotStart, 3));

    // Six readers without a card, each with an order that takes long.
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().delay = 600;
        for number in 1..=6 {
            world.driver().plug(number, home());
        }
    }
    assert_eq!(run(&world), End::NoStick);
    let elapsed = world.borrow().now - START;
    assert!((19_900..=20_000).contains(&elapsed), "{elapsed}");
}
