//! The timer that the kernel offers to one program. See `docs/spec/devices.md`, "The timer",
//! `docs/spec/syscalls.md`, "set_timer", and `docs/spec/threads.md`, about a computer on which
//! nobody can run.

use abi::Error;
use kcore::cap::Rights;

use super::driver::{
    KEYBOARD, MESSAGE, MISSING, acknowledge, bind, bits_in, connect, driver_scene, message_of,
    name, narrow, set_timer,
};
use super::scene::{
    BADGED_BELL, BELL, ENDPOINT, REPLIES, SERVER, SPARE, bits_of, destroy, message, recv, run,
    state, succeeds, wait, waits,
};
use crate::common::machine::{LONG, X86};
use crate::common::model::State;
use crate::common::wires::{TIMER, interrupt};
use crate::common::{INTERRUPTS, Os, PORTS, Request, check_devices, check_devices_x86, own};

/// One tick of the clock of `X86`, in billionths of a second.
const TICK: u64 = 1_000_000_000 / X86.ticks_per_second;

/// Starts a time that takes exactly so many ticks of the clock of `X86`.
#[track_caller]
fn start(os: &mut Os, ticks: u64) {
    set_timer(os, INTERRUPTS, TIMER, ticks * TICK).unwrap();
}

/// Lets time pass, and returns the bits that the Notification has afterwards.
fn pass(os: &mut Os, ticks: u64) -> u64 {
    os.charge(ticks);
    bits_in(os, BELL)
}

/// The example of the page: a clock with number 176 in slot 21, and two clients that want to
/// sleep for 3 ms and for 5 ms.
#[test]
fn the_example_with_two_sleepers() {
    check_devices_x86(|os| {
        let [clock, _, _] = driver_scene(os);
        let (timer, bell) = (SPARE, SPARE + 1);
        assert_eq!(narrow(os, INTERRUPTS, timer, 176, 1), Ok(()));
        assert_eq!(os.copy(own(BELL), own(bell), Rights::ALL, 1), Ok(()));
        assert_eq!(bind(os, timer, 176, bell), Ok(None));
        // 8 ms after boot. "So the pauses end at 11,000,000 and 13,000,000."
        os.charge(800);
        assert_eq!(set_timer(os, timer, 176, 3_000_000), Ok(8_000_000));
        waits(os, clock, wait(bell));
        // 3 ms are 300 ticks.
        os.charge(299);
        assert!(state(os, clock).waits());
        os.charge(1);
        assert_eq!(os.schedule(), Some(clock));
        assert_eq!(bits_of(os, clock), 1);
        // The clock handles the signal 0.2 ms later. "It calls `set_timer(0:21, 176, 0)`, which
        // returns 11,200,000", "and asks for the 1,800,000 that are left of the 5 ms".
        os.charge(20);
        assert_eq!(set_timer(os, timer, 176, 0), Ok(11_200_000));
        assert_eq!(set_timer(os, timer, 176, 1_800_000), Ok(11_200_000));
        waits(os, clock, wait(bell));
        os.charge(179);
        assert!(state(os, clock).waits());
        os.charge(1);
        assert_eq!(os.schedule(), Some(clock));
        assert_eq!(bits_of(os, clock), 1);
    });
}

/// "asks for one signal, at the earliest after this time". What is no whole number of ticks is
/// rounded up, for a clock with 100,000 ticks in a second and for one with 10,007.
#[test]
fn a_signal_never_comes_early() {
    let times = [
        (1, [1, 1]),
        (9_999, [1, 1]),
        (10_000, [1, 1]),
        (10_001, [2, 1]),
        (99_930, [10, 1]),
        (99_931, [10, 2]),
        (3_000_000, [300, 31]),
        (999_999_999, [100_000, 10_007]),
        (1_000_000_000, [100_000, 10_007]),
        (1_000_000_001, [100_001, 10_008]),
    ];
    for (nanoseconds, [on_x86, on_odd]) in times {
        check_devices(|os| {
            let ticks = match os.model().ticks_per_second() {
                100_000 => on_x86,
                10_007 => on_odd,
                other => panic!("a clock with {other} ticks in a second"),
            };
            driver_scene(os);
            connect(os, TIMER, BELL);
            assert_eq!(set_timer(os, INTERRUPTS, TIMER, nanoseconds), Ok(0));
            if ticks > 1 {
                assert_eq!(pass(os, ticks - 1), 0, "{nanoseconds}");
            }
            assert_eq!(pass(os, 1), 1, "{nanoseconds}");
        });
    }
}

/// "The longest time is one hour. A longer one counts as one hour".
#[test]
fn the_longest_time_is_one_hour() {
    const HOUR: u64 = 3_600_000_000_000;
    check_devices_x86(|os| {
        driver_scene(os);
        connect(os, TIMER, BELL);
        for (hours, nanoseconds) in (0..).zip([HOUR, HOUR + 1, u64::MAX]) {
            let now = set_timer(os, INTERRUPTS, TIMER, nanoseconds);
            assert_eq!(now, Ok(hours * HOUR));
            assert_eq!(pass(os, 360_000_000 - 1), 0);
            assert_eq!(pass(os, 1), 1);
            let driver = os.current().unwrap();
            succeeds(os, driver, wait(BELL));
        }
    });
}

/// "A new `set_timer` replaces the old one, and 0 ends it without a signal." Also if the new
/// time is longer.
#[test]
fn a_new_time_replaces_the_old_one() {
    check_devices_x86(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, TIMER, BELL);
        start(os, 10);
        start(os, 30);
        assert_eq!(pass(os, 29), 0);
        assert_eq!(pass(os, 1), 1);
        succeeds(os, driver, wait(BELL));
        start(os, 30);
        assert_eq!(pass(os, 5), 0);
        // The time starts anew.
        start(os, 10);
        assert_eq!(pass(os, 9), 0);
        assert_eq!(pass(os, 1), 1);
        succeeds(os, driver, wait(BELL));
        assert_eq!(pass(os, 40), 0);
        start(os, 10);
        start(os, 0);
        assert_eq!(pass(os, 100), 0);
        // Without a time, there is nothing to end.
        start(os, 0);
        assert_eq!(pass(os, 100), 0);
    });
}

/// "`set_timer` returns the time since boot in nanoseconds", "rounded down". That is the time of
/// this call, whatever was asked for before, and whether or not anybody is connected.
#[test]
fn it_returns_the_time_since_boot() {
    check_devices(|os| {
        let per_second = os.model().ticks_per_second();
        driver_scene(os);
        let mut passed = 0;
        for (index, ticks) in [0, 1, 1, 2, 5, 90, 9_908, 1, 100_000, 12_345, LONG]
            .into_iter()
            .enumerate()
        {
            os.charge(ticks);
            passed += ticks;
            let now = u128::from(passed) * 1_000_000_000 / u128::from(per_second);
            let now = Ok(u64::try_from(now).unwrap());
            // Nothing passes between two calls here.
            for nanoseconds in [0, 1, u64::MAX, 0, 3_000 * TICK] {
                assert_eq!(set_timer(os, INTERRUPTS, TIMER, nanoseconds), now);
            }
            if index == 5 {
                connect(os, TIMER, BELL);
            }
        }
    });
}

/// It "never goes back", also not after centuries.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM that other tests leave out")]
fn it_returns_the_time_after_centuries() {
    check_devices_x86(|os| {
        driver_scene(os);
        // Each step is more than 127 days.
        let step = LONG * TICK;
        for count in 1..=1_200 {
            os.charge(LONG);
            if count % 100 == 0 {
                let now = set_timer(os, INTERRUPTS, TIMER, count);
                assert_eq!(now, Ok(count * step));
            }
        }
    });
}

/// "each `set_timer` brings at most one signal", with or without `acknowledge`, "which is not
/// needed and does nothing". The badge says that it is the timer.
#[test]
fn each_time_brings_one_signal() {
    check_devices_x86(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, TIMER, BADGED_BELL);
        for acknowledges in [false, true, false] {
            start(os, 7);
            assert_eq!(acknowledge(os, INTERRUPTS, TIMER), Ok(None));
            // Far too late.
            assert_eq!(pass(os, 700), 0b110);
            succeeds(os, driver, wait(BELL));
            if acknowledges {
                assert_eq!(acknowledge(os, INTERRUPTS, TIMER), Ok(None));
            }
            assert_eq!(pass(os, 700), 0);
        }
    });
}

/// "It goes on […] while nobody is connected. The signal goes to the Notification that is
/// connected when the time is over." And "`bind` itself does not change the time."
#[test]
fn the_time_goes_on_without_a_connection() {
    check_devices_x86(|os| {
        driver_scene(os);
        start(os, 20);
        os.charge(5);
        connect(os, TIMER, BADGED_BELL);
        os.charge(5);
        assert_eq!(bind(os, INTERRUPTS, TIMER, 0), Ok(None));
        os.charge(5);
        connect(os, TIMER, BELL);
        assert_eq!(pass(os, 4), 0);
        assert_eq!(pass(os, 1), 1);
    });
}

/// "If there is none, no signal comes, also not after a later `bind`."
#[test]
fn a_time_that_ends_without_a_connection_is_lost() {
    check_devices_x86(|os| {
        driver_scene(os);
        for is_revoked in [false, true] {
            connect(os, TIMER, BADGED_BELL);
            start(os, 20);
            if is_revoked {
                assert_eq!(os.revoke(own(BADGED_BELL)), Ok(()));
            } else {
                assert_eq!(bind(os, INTERRUPTS, TIMER, 0), Ok(None));
            }
            os.charge(20);
            connect(os, TIMER, BELL);
            assert_eq!(pass(os, 100), 0);
        }
    });
}

/// "The kernel looks at the timer before it handles a call. So a time that is over still gives
/// its signal, even if the call is the next `set_timer`." The kernel lets the time pass first.
#[test]
fn a_time_that_is_over_still_signals() {
    check_devices_x86(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, TIMER, BELL);
        for next in [0, 50] {
            start(os, 10);
            os.charge(10);
            start(os, next);
            assert_eq!(bits_in(os, BELL), 1);
            succeeds(os, driver, wait(BELL));
        }
        assert_eq!(pass(os, 50), 1);
    });
}

/// "It goes on while the processor sleeps", and its signal wakes who waits: in `wait`, and in
/// `recv` with the Notification.
#[test]
fn the_timer_wakes_a_computer_on_which_nobody_runs() {
    check_devices_x86(|os| {
        let [driver, client, other] = driver_scene(os);
        for thread in [client, other] {
            waits(os, thread, recv(ENDPOINT, 0));
        }
        assert_eq!(os.schedule(), Some(driver));
        connect(os, TIMER, BADGED_BELL);
        let both = Request {
            notification: BELL,
            ..recv(ENDPOINT, REPLIES[0])
        };
        for request in [wait(BELL), both] {
            assert_eq!(os.schedule(), Some(driver));
            start(os, 25);
            assert_eq!(os.ask(&request), None);
            assert_eq!(os.schedule(), None);
            assert!(os.has_connection());
            os.charge(24);
            assert_eq!(os.schedule(), None);
            os.charge(1);
            assert_eq!(os.schedule(), Some(driver));
            assert_eq!(message(os, driver).badge, 0b110);
            assert!(!os.has_connection(), "nothing comes any more");
        }
    });
}

/// "The timer counts only while a time is running that somebody has asked for", and only if it
/// is connected. Other interrupts count as before.
#[test]
fn the_timer_counts_as_a_connection_while_a_time_is_running() {
    check_devices_x86(|os| {
        driver_scene(os);
        start(os, 10);
        assert!(!os.has_connection(), "nobody would hear of it");
        connect(os, TIMER, BELL);
        assert!(os.has_connection());
        start(os, 0);
        assert!(!os.has_connection());
        start(os, 10);
        assert!(os.has_connection());
        os.charge(10);
        assert!(!os.has_connection());
        connect(os, KEYBOARD, BELL);
        assert!(os.has_connection());
        assert!(bind(os, INTERRUPTS, KEYBOARD, 0).is_ok());
        start(os, 10);
        destroy(os, BELL);
        assert!(!os.has_connection());
    });
}

/// The kernel must look again when the time is over, if the turn of the current Thread does not
/// end before. So the time of the others does not matter.
#[test]
fn a_time_ends_in_the_middle_of_a_turn() {
    check_devices_x86(|os| {
        let [driver, client, other] = driver_scene(os);
        waits(os, other, recv(ENDPOINT, 0));
        run(os, driver);
        connect(os, TIMER, BELL);
        start(os, 40);
        // It is more urgent than the client, which computes.
        assert_eq!(os.set_priority(SERVER, 5), Ok(()));
        assert_eq!(os.ask(&wait(BELL)), None);
        assert_eq!(os.schedule(), Some(client));
        os.charge(39);
        assert_eq!(os.schedule(), Some(client));
        os.charge(1);
        // "It goes to the front of the queue of its priority", behind the one that runs.
        assert_eq!(state(os, driver), State::Ready);
        assert_eq!(os.queue(5), [driver]);
    });
}

/// A device that sends messages can choose their number. The timer does not come from devices,
/// so such a message is ignored.
#[test]
fn no_device_can_imitate_the_timer() {
    check_devices_x86(|os| {
        driver_scene(os);
        for is_connected in [false, true] {
            if is_connected {
                connect(os, TIMER, BELL);
            }
            for ticks in [0, 10] {
                start(os, ticks);
                assert_eq!(interrupt(TIMER).get(), 176);
                assert!(!os.interrupt(TIMER));
                assert_eq!(bits_in(os, BELL), 0);
            }
        }
        // The time that was running goes on.
        assert_eq!(pass(os, 9), 0);
        assert_eq!(pass(os, 1), 1);
        // And the kernel tells nobody what a device would have to write.
        assert_eq!(
            message_of(os, INTERRUPTS, TIMER),
            Err(Error::InvalidInterrupt)
        );
    });
}

/// The checks of `set_timer` in their order. "A call that returns an error has changed
/// nothing": the old time goes on.
#[test]
fn set_timer_checks_in_order() {
    check_devices_x86(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, 0, 176), Ok(()));
        connect(os, TIMER, BELL);
        start(os, 10);
        for (interrupts, number, error) in [
            (128, 999, Error::InvalidSlot),
            (name(50, 1), 999, Error::EmptySlot),
            (50, 999, Error::EmptySlot),
            (PORTS, 999, Error::WrongKind),
            (BELL, TIMER, Error::WrongKind),
            (SPARE, TIMER, Error::OutOfRange),
            (SPARE, 999, Error::OutOfRange),
            (INTERRUPTS, 177, Error::OutOfRange),
            (INTERRUPTS, 1 << 32 | TIMER, Error::OutOfRange),
            (INTERRUPTS, u64::MAX, Error::OutOfRange),
            (INTERRUPTS, 0, Error::InvalidInterrupt),
            (INTERRUPTS, KEYBOARD, Error::InvalidInterrupt),
            (INTERRUPTS, MISSING[0], Error::InvalidInterrupt),
            (INTERRUPTS, MESSAGE, Error::InvalidInterrupt),
            (INTERRUPTS, 175, Error::InvalidInterrupt),
        ] {
            for nanoseconds in [0, TICK, u64::MAX] {
                let set = set_timer(os, interrupts, number, nanoseconds);
                assert_eq!(set, Err(error), "set_timer({interrupts:#x}, {number:#x})");
            }
        }
        assert_eq!(pass(os, 9), 0);
        assert_eq!(pass(os, 1), 1);
    });
}
