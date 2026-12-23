//! What the kernel does when an interrupt comes, and what comes between a signal and
//! `acknowledge`. See `docs/spec/devices.md`, "Interrupts", and the table in
//! `docs/design/devices.md`, "What to do with an interrupt".

use super::driver::{
    DISC, KEYBOARD, MESSAGE, NETWORK, SERIAL, acknowledge, bits_in, connect, driver_scene, narrow,
};
use super::scene::{
    BADGED_BELL, BELL, CLIENT, OTHER, SPARE, bits_of, result, run, state, succeeds, wait, waits,
};
use crate::common::device::Work;
use crate::common::model::State;
use crate::common::wires::{INTERRUPTS as COUNT, Wire, wire};
use crate::common::{INTERRUPTS, Os, check_devices, own, some};

/// Takes the bits that the driver has not collected, and returns them.
#[track_caller]
fn collect(os: &mut Os, driver: u64) -> u64 {
    if bits_in(os, BELL) == 0 {
        return 0;
    }
    succeeds(os, driver, wait(BELL));
    bits_of(os, driver)
}

/// Row 1: "A line that stays active until served | Signal, set *waiting*, mask the line |
/// Clear *waiting*, unmask".
#[test]
fn a_line_that_stays_active_is_off_until_it_is_served() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        for number in [NETWORK, DISC] {
            connect(os, number, BADGED_BELL);
            for _ in 0..3 {
                assert!(os.interrupt(number), "the line stays on");
                assert_eq!(collect(os, driver), 0b110);
                let work = Some(Work::Unmask(number));
                assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(work));
                // `acknowledge` does not signal by itself. If the device is still active,
                // its line comes at once.
                assert_eq!(bits_in(os, BELL), 0);
            }
        }
    });
}

/// Row 2: "A line that reports a change, not *waiting* | Signal, set *waiting* | Clear
/// *waiting*". The line stays on, because the I/O APIC would forget a change.
#[test]
fn a_line_that_reports_a_change_stays_on_at_first() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, KEYBOARD, BADGED_BELL);
        for _ in 0..3 {
            assert!(!os.interrupt(KEYBOARD), "the line is switched off");
            assert_eq!(collect(os, driver), 0b110);
            assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(None));
            assert_eq!(bits_in(os, BELL), 0);
        }
    });
}

/// Row 3: "The same, already *waiting* | Set *came again*, mask the line | Clear both,
/// signal again, set *waiting*, unmask".
#[test]
fn what_comes_before_acknowledge_is_not_lost() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, KEYBOARD, BADGED_BELL);
        for collects_first in [true, false] {
            assert!(!os.interrupt(KEYBOARD));
            if collects_first {
                assert_eq!(collect(os, driver), 0b110);
            }
            // Several more are one: the driver looks at its device anyway.
            for _ in 0..3 {
                assert!(os.interrupt(KEYBOARD));
            }
            // "must call `acknowledge` before it hears of the same interrupt again".
            let bits = if collects_first { 0 } else { 0b110 };
            assert_eq!(collect(os, driver), bits);
            // "the next signal follows right after `acknowledge`".
            let work = Some(Work::Unmask(KEYBOARD));
            assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(work));
            assert_eq!(collect(os, driver), 0b110);
            // That signal needs an `acknowledge` too, and nothing has come since.
            assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(None));
            assert_eq!(bits_in(os, BELL), 0);
        }
    });
}

/// After "clear both, signal again, set *waiting*", the line is in the state of row 2: the
/// next change only makes it come again.
#[test]
fn a_second_signal_must_be_acknowledged_too() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        connect(os, SERIAL, BELL);
        assert!(!os.interrupt(SERIAL));
        for _ in 0..4 {
            assert!(os.interrupt(SERIAL));
            assert_eq!(collect(os, driver), 1);
            let work = Some(Work::Unmask(SERIAL));
            assert_eq!(acknowledge(os, INTERRUPTS, SERIAL), Ok(work));
        }
        assert_eq!(collect(os, driver), 1);
        assert_eq!(acknowledge(os, INTERRUPTS, SERIAL), Ok(None));
    });
}

/// "This limits how often a line can interrupt: at most twice for each `acknowledge`."
#[test]
fn a_line_interrupts_at_most_twice_for_each_acknowledge() {
    check_devices(|os| {
        driver_scene(os);
        for number in [KEYBOARD, NETWORK] {
            connect(os, number, BELL);
            let mut is_on = true;
            for _ in 0..4 {
                // The device calls as often as its line lets it.
                let mut times = 0;
                while is_on && times < 5 {
                    is_on = !os.interrupt(number);
                    times += 1;
                }
                assert!(!is_on && times <= 2, "{number} comes {times} times");
                let work = acknowledge(os, INTERRUPTS, number).unwrap();
                assert_eq!(work, Some(Work::Unmask(number)));
                is_on = true;
            }
        }
    });
}

/// Row 4: "A message | Signal | Nothing". "The kernel cannot limit messages in this way."
#[test]
fn every_message_signals() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        for number in [128, MESSAGE, 175] {
            connect(os, number, BADGED_BELL);
            for _ in 0..3 {
                assert!(!os.interrupt(number));
                assert_eq!(collect(os, driver), 0b110);
            }
            assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(None));
            assert_eq!(bits_in(os, BELL), 0);
            assert!(!os.interrupt(number));
            assert_eq!(collect(os, driver), 0b110);
        }
    });
}

/// Row 5: "Any line without a connection | Mask the line | Nothing". And "a message is
/// ignored".
#[test]
fn an_interrupt_without_a_connection_signals_nobody() {
    check_devices(|os| {
        driver_scene(os);
        // Somebody else is connected.
        connect(os, SERIAL, BELL);
        let there = (0..COUNT).filter(|n| *n != SERIAL && wire(*n) != Wire::Missing);
        for number in some(there) {
            for _ in 0..2 {
                assert_eq!(os.interrupt(number), wire(number).is_line());
            }
            assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(None));
        }
        assert_eq!(bits_in(os, BELL), 0);
    });
}

/// `acknowledge` without an interrupt does no harm: nobody is signalled, and the next
/// interrupt comes as usual.
///
/// AMBIGUOUS: for a line that stays active, the table says "unmask" whether or not it
/// waits.
#[test]
fn acknowledge_without_an_interrupt_does_no_harm() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        for number in [KEYBOARD, NETWORK, MESSAGE] {
            connect(os, number, BELL);
            let work = (number == NETWORK).then_some(Work::Unmask(number));
            for _ in 0..2 {
                assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(work));
            }
            assert_eq!(bits_in(os, BELL), 0);
            assert_eq!(os.interrupt(number), number == NETWORK);
            assert_eq!(collect(os, driver), 1);
        }
    });
}

/// It does not matter who acknowledges, or with which capability for the number.
#[test]
fn whoever_holds_the_number_can_acknowledge() {
    check_devices(|os| {
        let [_, client, _] = driver_scene(os);
        connect(os, NETWORK, BELL);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, NETWORK, 1), Ok(()));
        assert!(os.interrupt(NETWORK));
        run(os, client);
        let work = Some(Work::Unmask(NETWORK));
        assert_eq!(acknowledge(os, SPARE, NETWORK), Ok(work));
        assert!(os.interrupt(NETWORK));
    });
}

/// AMBIGUOUS: a line that stays active sends nothing while it is off, so the kernel should
/// never see it again before `acknowledge`. If it does, the table says "signal", and the
/// specification that the driver hears of it only once. Both switch the line off, and
/// this test asks for no more.
#[test]
fn a_line_that_is_off_and_comes_anyway_stays_off() {
    check_devices(|os| {
        driver_scene(os);
        connect(os, NETWORK, BELL);
        assert!(os.interrupt(NETWORK));
        // The harness must not compare what the specification leaves open.
        if os.is_compared() {
            return;
        }
        assert!(os.interrupt(NETWORK));
        let work = Some(Work::Unmask(NETWORK));
        assert_eq!(acknowledge(os, INTERRUPTS, NETWORK), Ok(work));
    });
}

/// "as `signal` does": a Thread that waits is woken, also when nobody runs. It gets the
/// bits, and the Notification keeps none.
#[test]
fn an_interrupt_wakes_a_thread_when_nobody_runs() {
    check_devices(|os| {
        let threads = driver_scene(os);
        let [driver, client, _] = threads;
        connect(os, KEYBOARD, BADGED_BELL);
        connect(os, MESSAGE, BADGED_BELL);
        waits(os, client, wait(BELL));
        waits(os, driver, wait(BELL));
        assert_eq!(os.stop(OTHER), Ok(()));
        assert_eq!(os.schedule(), None);
        for (number, thread) in [(KEYBOARD, client), (MESSAGE, driver)] {
            assert!(!os.interrupt(number));
            assert_eq!(state(os, thread), State::Ready);
            assert_eq!((bits_of(os, thread), result(os, thread)), (0b110, Ok(())));
            assert_eq!(bits_in(os, BELL), 0);
        }
        // Nobody else waits.
        assert!(!os.interrupt(MESSAGE));
        assert_eq!(bits_in(os, BELL), 0b110);
        assert!(threads.contains(&os.schedule().unwrap()));
    });
}

/// threads.md: "When a Thread with a higher priority is Ready, it runs immediately." The
/// one that runs keeps its registers, and goes on if it has the higher one.
#[test]
fn a_woken_driver_runs_at_once_if_it_is_more_urgent() {
    check_devices(|os| {
        let [runs, driver, _] = driver_scene(os);
        connect(os, NETWORK, BELL);
        for (priority, next) in [(9, driver), (5, runs), (1, runs)] {
            assert_eq!(os.set_priority(CLIENT, 9), Ok(()));
            waits(os, driver, wait(BELL));
            assert_eq!(os.set_priority(CLIENT, priority), Ok(()));
            run(os, runs);
            let before = os.thread(runs).registers;
            assert!(os.interrupt(NETWORK));
            assert_eq!(os.current(), Some(runs));
            assert_eq!(os.thread(runs).registers, before);
            assert_eq!(state(os, driver), State::Ready);
            assert_eq!(os.schedule(), Some(next));
            run(os, next);
            assert!(acknowledge(os, INTERRUPTS, NETWORK).is_ok());
            assert_eq!(os.stop(CLIENT), Ok(()));
            assert_eq!(os.start(CLIENT), Ok(()));
        }
    });
}

/// The signal that `acknowledge` repeats also wakes, and can wake somebody else than the
/// Thread that calls.
#[test]
fn acknowledge_can_wake_a_thread() {
    check_devices(|os| {
        let [driver, client, _] = driver_scene(os);
        connect(os, KEYBOARD, BADGED_BELL);
        assert!(!os.interrupt(KEYBOARD));
        assert_eq!(collect(os, driver), 0b110);
        assert!(os.interrupt(KEYBOARD));
        waits(os, client, wait(BELL));
        run(os, driver);
        let work = Some(Work::Unmask(KEYBOARD));
        assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(work));
        assert_eq!(os.current(), Some(driver));
        assert_eq!(result(os, driver), Ok(()));
        assert_eq!(
            (state(os, client), bits_of(os, client)),
            (State::Ready, 0b110)
        );
        assert_eq!(bits_in(os, BELL), 0);
    });
}

/// Interrupts of different lines do not share a state.
#[test]
fn each_line_has_its_own_state() {
    check_devices(|os| {
        driver_scene(os);
        for (number, slot) in [(KEYBOARD, SPARE), (SERIAL, SPARE + 1)] {
            let badge = 1 << number;
            let copied = os.copy(own(BELL), own(slot), kcore::cap::Rights::ALL, badge);
            assert_eq!(copied, Ok(()));
            connect(os, number, slot);
        }
        assert!(!os.interrupt(KEYBOARD));
        assert!(!os.interrupt(SERIAL));
        assert!(os.interrupt(SERIAL));
        // Nothing has come again here.
        assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(None));
        assert!(!os.interrupt(KEYBOARD));
        let work = Some(Work::Unmask(SERIAL));
        assert_eq!(acknowledge(os, INTERRUPTS, SERIAL), Ok(work));
    });
}
