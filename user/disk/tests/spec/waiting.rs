//! The 5 seconds: with a clock, without one, and with one that ends or refuses.

use block_server::{ALARM, GONE as GONE_BIT, INTERRUPT};

use super::computer::{Event, MS};
use super::device::{Fault, NEVER};
use super::*;

/// A little more than 5 seconds. The clock can be late, and the reset takes time too.
const LIMIT: u64 = 5_200 * MS;

/// Starts a server whose disk is ready, with or without a clock.
fn ready(has_clock: bool) -> World {
    let mut world = if has_clock {
        World::new(Device::new(20))
    } else {
        World::without_clock(Device::new(20))
    };
    assert_eq!(world.ask(FILES, SIZE, []), success([20, 1]));
    world
}

/// Lets the next request take so long.
fn delay(world: &World, time: u64) {
    world.state().device.faults.push_back(Fault::Takes(time));
}

#[test]
fn just_in_time_and_too_late() {
    for has_clock in [true, false] {
        for label in [READ, WRITE, FLUSH] {
            let ask = |world: &mut World| match label {
                FLUSH => world.ask(FILES, FLUSH, []),
                _ => world.run(FILES, label, [3, 2]),
            };
            for time in [MS, SECOND, 4_950 * MS] {
                let mut world = ready(has_clock);
                delay(&world, time);
                assert_eq!(ask(&mut world), success([]));
                // It does not answer before the disk does, and not long after it.
                assert!((time..time + 50 * MS).contains(&world.took));
            }
            for time in [5_300 * MS, 20 * SECOND, NEVER] {
                let mut world = ready(has_clock);
                delay(&world, time);
                assert_eq!(ask(&mut world), failure(DISK_FAILED));
                let took = world.took;
                assert!((5 * SECOND..LIMIT).contains(&took), "{took}");
                if label == WRITE {
                    // The next `flush` tells of it once more.
                    assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
                }
                world.check_works();
            }
        }
    }
}

#[test]
fn getting_ready_counts_too() {
    for has_clock in [true, false] {
        for (time, works) in [(2 * SECOND, true), (4_500 * MS, true), (NEVER, false)] {
            let mut device = Device::new(4);
            device.leave_in_use();
            device.reset_time = time;
            let mut world = if has_clock {
                World::new(device)
            } else {
                World::without_clock(device)
            };
            let answer = world.ask(FILES, SIZE, []);
            if works {
                assert_eq!(answer, success([4, 1]));
                assert!((time..time + 100 * MS).contains(&world.took));
            } else {
                assert_eq!(answer, failure(DISK_FAILED));
                assert!((5 * SECOND..11 * SECOND).contains(&world.took));
            }
        }
    }
}

#[test]
fn each_request_has_its_own_5_seconds() {
    for has_clock in [true, false] {
        let mut world = ready(has_clock);
        // The alarm of a request must not end the next one.
        for _ in 0..6 {
            delay(&world, 3_500 * MS);
            assert_eq!(world.read(1, 2), success([]));
            assert_eq!(world.bytes(2 * BLOCK), world.contents(1, 2));
            world.pass(500 * MS);
        }
        delay(&world, NEVER);
        assert_eq!(world.read(1, 1), failure(DISK_FAILED));
        delay(&world, 4_900 * MS);
        assert_eq!(world.read(1, 1), success([]));
    }
}

#[test]
fn the_server_sets_an_alarm() {
    let mut world = ready(true);
    delay(&world, SECOND);
    let count = world.state().times.alarms.len();
    let start = world.state().now;
    assert_eq!(world.read(0, 1), success([]));
    let state = world.state();
    let alarms = &state.times.alarms[count..];
    assert!(!alarms.is_empty());
    // The clock signals at the start too, so the server can have to set its alarm again. Each
    // one is for the end of the same 5 seconds.
    for (time, milliseconds) in alarms {
        let end = time - start + u64::from(*milliseconds) * MS;
        assert!((4_999 * MS..5_050 * MS).contains(&end), "{end}");
    }
}

#[test]
fn signals_without_a_reason() {
    for has_clock in [true, false] {
        let mut world = ready(has_clock);
        for number in 1..60 {
            let bits = [ALARM, GONE_BIT, INTERRUPT, ALARM | GONE_BIT | INTERRUPT];
            let bits = bits[usize::try_from(number % 4).unwrap()];
            world.computer.plan(number * 50 * MS, Event::Signal(bits));
        }
        delay(&world, 3_200 * MS);
        assert_eq!(world.read(0, 1), success([]));
        assert_eq!(world.bytes(BLOCK), world.contents(0, 1));
        // They do not make the time longer either.
        for number in 1..200 {
            let bits = INTERRUPT | GONE_BIT;
            world.computer.plan(number * 100 * MS, Event::Signal(bits));
        }
        world.computer.plan(SECOND, Event::Signal(ALARM));
        world.computer.plan(3 * SECOND, Event::Signal(ALARM));
        delay(&world, NEVER);
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
        assert!((5 * SECOND..LIMIT).contains(&world.took));
        world.check_works();
    }
}

/// No page allows a clock to do this, so the time can be longer. But it must end.
#[test]
fn a_clock_that_signals_all_the_time() {
    let mut world = ready(true);
    for number in 1..3_000 {
        world.computer.plan(number * 10 * MS, Event::Signal(ALARM));
    }
    delay(&world, 4_900 * MS);
    assert_eq!(world.read(0, 1), success([]));
    delay(&world, NEVER);
    assert_eq!(world.read(0, 1), failure(DISK_FAILED));
    assert!((5 * SECOND..11 * SECOND).contains(&world.took));
}

#[test]
fn signals_between_two_requests() {
    let mut world = ready(true);
    for bits in 0..8 {
        world.state().bits |= bits;
        assert_eq!(world.read(0, 1), success([]));
    }
    world.check_works();
}

/// "It sets the alarm again at the new one, for the full time."
#[test]
fn a_new_clock_in_the_middle() {
    let start = |time| {
        let world = ready(true);
        world.computer.plan(2 * SECOND, Event::Replace(CLOCK, 5));
        delay(&world, time);
        world
    };
    let mut world = start(6_500 * MS);
    assert_eq!(world.read(0, 1), success([]));
    assert_eq!(world.bytes(BLOCK), world.contents(0, 1));
    let last = world.state().times.alarms.last().unwrap().1;
    assert!((4_990..=5_000).contains(&last), "{last}");

    let mut world = start(NEVER);
    assert_eq!(world.read(0, 1), failure(DISK_FAILED));
    let took = world.took;
    assert!((7 * SECOND..7_200 * MS).contains(&took), "{took}");
    // The new clock serves the next request too.
    let count = world.state().times.alarms.len();
    world.check_works();
    assert!(world.state().times.alarms.len() > count);
}

#[test]
fn the_clock_ends_for_good() {
    // Whether the time begins again without a clock is not on the page.
    for (time, works) in [(4_800 * MS, true), (NEVER, false)] {
        let mut world = ready(true);
        world.computer.plan(2 * SECOND, Event::EndClock(CLOCK));
        delay(&world, time);
        let answer = world.read(0, 1);
        if works {
            assert_eq!(answer, success([]));
        } else {
            assert_eq!(answer, failure(DISK_FAILED));
            assert!((5 * SECOND..7_200 * MS).contains(&world.took));
        }
        world.check_works();
    }

    let mut world = ready(true);
    world.computer.end_clock(CLOCK);
    for _ in 0..2 {
        delay(&world, 4 * SECOND);
        assert_eq!(world.read(0, 1), success([]));
        assert!((4 * SECOND..4_050 * MS).contains(&world.took));
        delay(&world, NEVER);
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
        assert!((5 * SECOND..LIMIT).contains(&world.took));
    }
    // A new one is found again.
    world.computer.start_clock(6);
    let count = world.state().times.alarms.len();
    world.check_works();
    assert!(world.state().times.alarms.len() > count);
}

#[test]
fn a_clock_that_refuses() {
    for refuses in [1, 2, 3, 1_000_000] {
        let mut world = ready(true);
        world.state().times.refuses = refuses;
        delay(&world, 4 * SECOND);
        assert_eq!(world.read(0, 1), success([]), "{refuses}");
        delay(&world, NEVER);
        assert_eq!(world.read(0, 1), failure(DISK_FAILED), "{refuses}");
        assert!((5 * SECOND..LIMIT).contains(&world.took));
        world.check_works();
    }
}

/// The disk has finished, but its interrupt got lost.
#[test]
fn a_finished_request_without_an_interrupt() {
    for has_clock in [true, false] {
        let mut world = ready(has_clock);
        world.state().device.faults.push_back(Fault::Quiet);
        let answer = world.read(0, 1);
        assert!(world.took < LIMIT);
        if answer == success([]) {
            assert_eq!(world.bytes(BLOCK), world.contents(0, 1));
        } else {
            assert_eq!(answer, failure(DISK_FAILED));
        }
        world.check_works();
    }
}

#[test]
fn a_disk_that_answers_at_once() {
    for has_clock in [true, false] {
        let mut world = ready(has_clock);
        world.state().device.time = 0;
        for first in 0..20 {
            assert_eq!(world.read(first, 1), success([]));
            assert!(world.took < 20 * MS);
        }
        world.check_works();
    }
}
