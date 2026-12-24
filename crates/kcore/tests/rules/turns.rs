//! Which Thread runs, and for how long. See `docs/spec/threads.md`, "Priorities".

use abi::Error;

use super::thread;
use super::threads::started;
use crate::common::machine::ODD;
use crate::common::model::State;
use crate::common::{Os, ROOMY, SPACE, check_spaces, own, some};

const TURN: u64 = ODD.turn;

fn left(os: &Os, thread: u64) -> u64 {
    os.thread(thread).left.unwrap()
}

/// The table under "Example" in threads.md, line by line.
#[test]
fn the_example_with_three_threads() {
    check_spaces(|os| {
        let (a, b) = (started(os, 10, 5), started(os, 11, 5));
        let c = thread(os, 12, 9);
        assert_eq!(os.schedule(), Some(a));
        assert_eq!(os.queue(5), [b]);
        // "A has used up its turn".
        os.charge(TURN);
        assert_eq!(os.schedule(), Some(b));
        assert_eq!(os.queue(5), [a]);
        // "B starts C".
        os.charge(30);
        assert_eq!(os.start(12), Ok(()));
        assert_eq!(os.schedule(), Some(c));
        assert_eq!(os.queue(5), [b, a]);
        // "C has used up its turn".
        os.charge(TURN);
        assert_eq!(os.schedule(), Some(c));
        assert_eq!(os.queue(5), [b, a]);
        assert_eq!(left(os, c), TURN);
        // "C stops itself […] B, for the rest of its turn".
        assert_eq!(os.stop(12), Ok(()));
        assert_eq!(os.schedule(), Some(b));
        assert_eq!(left(os, b), TURN - 30);
        assert_eq!(os.queue(5), [a]);
        // "B yields".
        os.yield_now();
        assert_eq!(os.schedule(), Some(a));
        assert_eq!(os.queue(5), [b]);
    });
}

/// "The kernel always runs a Thread with the highest priority among those that
/// are Ready or Running." The queues at both ends of a 64-bit number, and
/// neighbours.
#[test]
fn the_highest_priority_runs() {
    check_spaces(|os| {
        let priorities = [31, 0, 63, 1, 32, 62];
        let objects: Vec<u64> = priorities
            .iter()
            .zip(10..)
            .map(|(priority, slot)| started(os, slot, *priority))
            .collect();
        for priority in [63, 62, 32, 31, 1, 0] {
            let place = priorities.iter().position(|p| *p == priority).unwrap();
            assert_eq!(os.schedule(), Some(objects[place]));
            // It keeps running, however often the kernel asks.
            assert_eq!(os.schedule(), Some(objects[place]));
            os.charge(TURN);
            assert_eq!(os.schedule(), Some(objects[place]));
            os.fault_untold();
        }
        assert_eq!(os.schedule(), None);
    });
}

/// "A turn is 10 ms […]. When it is used up, the Thread goes to the back of its
/// queue and gets a new turn." To the unit.
#[test]
fn a_turn_ends_when_it_is_used_up() {
    check_spaces(|os| {
        let (a, b) = (started(os, 10, 5), started(os, 11, 5));
        assert_eq!(os.schedule(), Some(a));
        // The design: `charge` "only subtracts, at least 1 and never below 0".
        for (used, rest) in [(0, TURN - 1), (1, TURN - 2), (TURN - 4, 2), (0, 1)] {
            os.charge(used);
            assert_eq!(os.schedule(), Some(a));
            assert_eq!(left(os, a), rest);
        }
        for used in [1, 0, 5] {
            os.charge(used);
            assert_eq!(left(os, a), 0);
            assert_eq!((os.current(), os.queue(5)), (Some(a), vec![b]));
        }
        // Only `schedule` ends the turn.
        assert_eq!(os.schedule(), Some(b));
        assert_eq!(os.queue(5), [a]);
        assert_eq!(left(os, a), TURN);
        // Far too much. The surplus is not taken from the next turn.
        for used in [TURN + 1, u64::MAX] {
            let current = os.current().unwrap();
            os.charge(used);
            assert_eq!(left(os, current), 0);
            assert_ne!(os.schedule(), Some(current));
            assert_eq!(left(os, current), TURN);
        }
    });
}

/// "`yield` does the same at once", with a new turn and at the back.
#[test]
fn a_yield_ends_the_turn() {
    check_spaces(|os| {
        let objects = [started(os, 10, 5), started(os, 11, 5), started(os, 12, 5)];
        let low = started(os, 13, 4);
        for round in 0..2 {
            for (place, object) in objects.iter().enumerate() {
                assert_eq!(os.schedule(), Some(*object), "round {round}");
                os.charge(40);
                os.yield_now();
                assert_eq!(left(os, *object), TURN);
                let next = [objects[(place + 1) % 3], objects[(place + 2) % 3], *object];
                assert_eq!(os.queue(5), next);
            }
        }
        // It lets only "the next Thread of the same priority run".
        assert_eq!(os.stop(11), Ok(()));
        assert_eq!(os.stop(12), Ok(()));
        for _ in 0..3 {
            assert_eq!(os.schedule(), Some(objects[0]));
            os.yield_now();
        }
        assert_eq!(os.queue(4), [low]);
    });
}

/// The first attack: "With a common clock tick instead, a Thread that yields
/// shortly before each tick could take nearly all the time." Here the time of
/// each is counted, so both get the same number of turns, and the one that yields
/// early gets less time.
#[test]
fn yielding_shortly_before_the_end_gains_nothing() {
    check_spaces(|os| {
        let (attacker, victim) = (started(os, 10, 5), started(os, 11, 5));
        let mut time = [0, 0];
        for _ in 0..if cfg!(miri) { 2 } else { 20 } {
            assert_eq!(os.schedule(), Some(attacker));
            os.charge(TURN - 1);
            time[0] += TURN - 1;
            os.yield_now();
            // The victim starts with a whole turn, although a clock tick would
            // come right now.
            assert_eq!(os.schedule(), Some(victim));
            assert_eq!(left(os, victim), TURN);
            os.charge(1);
            assert_eq!(os.schedule(), Some(victim));
            os.charge(TURN - 1);
            time[1] += TURN;
        }
        assert!(time[0] < time[1]);
    });
}

/// The second attack: a Thread lets one with a higher priority displace it again
/// and again. It "keeps the rest of its turn", so its time still runs out.
#[test]
fn hiding_behind_a_higher_priority_gains_nothing() {
    check_spaces(|os| {
        let (attacker, victim) = (started(os, 10, 5), started(os, 11, 5));
        let helper = thread(os, 12, 6);
        assert_eq!(os.schedule(), Some(attacker));
        let mut used = 0;
        while used + 10 < TURN {
            os.charge(10);
            used += 10;
            assert_eq!(os.start(12), Ok(()));
            assert_eq!(os.schedule(), Some(helper));
            // It is at the front again, with what is left.
            assert_eq!(os.queue(5), [attacker, victim]);
            assert_eq!(left(os, attacker), TURN - used);
            os.charge(5);
            os.fault_untold();
            assert_eq!(os.schedule(), Some(attacker));
        }
        os.charge(TURN - used);
        assert_eq!(os.schedule(), Some(victim));
        assert_eq!(os.queue(5), [attacker]);
    });
}

/// "When a Thread with a higher priority is Ready, it runs immediately", but not
/// one with the same or a lower one.
#[test]
fn only_a_higher_priority_displaces() {
    check_spaces(|os| {
        let runs = started(os, 10, 5);
        assert_eq!(os.schedule(), Some(runs));
        os.charge(7);
        let (same, lower) = (started(os, 11, 5), started(os, 12, 4));
        assert_eq!(os.schedule(), Some(runs));
        let higher = started(os, 13, 6);
        // Not before the kernel chooses.
        assert_eq!(os.current(), Some(runs));
        assert_eq!(os.schedule(), Some(higher));
        assert_eq!(os.thread(runs).state, State::Ready);
        assert_eq!(left(os, runs), TURN - 7);
        assert_eq!(os.queue(5), [runs, same]);
        assert_eq!(os.queue(4), [lower]);
    });
}

/// "`start` puts a Thread at the back of its queue, with a new turn." Stopping and
/// starting again is therefore the same as a `yield`.
#[test]
fn a_started_thread_gets_a_new_turn() {
    check_spaces(|os| {
        let (a, b) = (started(os, 10, 5), started(os, 11, 5));
        assert_eq!(os.schedule(), Some(a));
        os.charge(50);
        assert_eq!(os.stop(10), Ok(()));
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(left(os, a), TURN);
        assert_eq!(os.queue(5), [b, a]);
        assert_eq!(os.schedule(), Some(b));
    });
}

/// "`set_priority(thread, priority)` changes the priority of a Thread. A Ready one
/// goes to the back of its new queue."
#[test]
fn a_ready_thread_moves_to_the_back_of_its_new_queue() {
    check_spaces(|os| {
        let objects = [started(os, 10, 5), started(os, 11, 5), started(os, 12, 6)];
        assert_eq!(os.set_priority(10, 6), Ok(()));
        assert_eq!(os.queue(5), [objects[1]]);
        assert_eq!(os.queue(6), [objects[2], objects[0]]);
        assert_eq!(os.set_priority(12, 5), Ok(()));
        assert_eq!(os.queue(5), [objects[1], objects[2]]);
        assert_eq!(os.queue(6), [objects[0]]);
        for priority in [0, 63] {
            assert_eq!(os.set_priority(11, priority), Ok(()));
            assert_eq!(os.queue(priority), [objects[1]]);
        }
    });
}

/// AMBIGUOUS: the specification does not say what happens to a Ready Thread that
/// gets the priority it has. "A Ready one goes to the back of its new queue", read
/// literally, moves it. It also does not say that the turn changes, so a Thread
/// that was displaced keeps the rest.
#[test]
fn setting_the_same_priority_moves_a_ready_thread_to_the_back() {
    check_spaces(|os| {
        let (a, b) = (started(os, 10, 5), started(os, 11, 5));
        assert_eq!(os.set_priority(10, 5), Ok(()));
        assert_eq!(os.queue(5), [b, a]);
        assert_eq!(os.schedule(), Some(b));
        os.charge(20);
        let c = started(os, 12, 6);
        assert_eq!(os.schedule(), Some(c));
        assert_eq!(os.queue(5), [b, a]);
        assert_eq!(os.set_priority(11, 5), Ok(()));
        assert_eq!(os.queue(5), [a, b]);
        assert_eq!(left(os, b), TURN - 20);
    });
}

/// "If a Ready Thread then has a higher priority, that one runs, and the caller
/// goes to the front of its new queue."
#[test]
fn a_thread_that_lowers_itself_goes_to_the_front() {
    check_spaces(|os| {
        let runs = started(os, 10, 9);
        let (middle, low) = (started(os, 11, 5), started(os, 12, 3));
        assert_eq!(os.schedule(), Some(runs));
        os.charge(11);
        // Nobody is above 5, so it continues, even next to an equal one.
        assert_eq!(os.set_priority(10, 5), Ok(()));
        assert_eq!(os.thread(runs).state, State::Running);
        assert_eq!(os.schedule(), Some(runs));
        assert_eq!(os.queue(5), [middle]);
        assert_eq!(os.set_priority(10, 3), Ok(()));
        assert_eq!(os.schedule(), Some(middle));
        assert_eq!(os.queue(3), [runs, low]);
        assert_eq!(left(os, runs), TURN - 11);
    });
}

/// "`priority` is at most 63 […] (`InvalidPriority`), `thread` holds a Thread
/// (`EmptySlot`, `WrongKind`)." `calls.rs` tests the part about the caller.
#[test]
fn set_priority_checks_in_order() {
    check_spaces(|os| {
        let runs = started(os, 10, 5);
        for priority in [64, 255, 1 << 32, u64::MAX] {
            for slot in [128, 9, SPACE, 10] {
                let set = os.set_priority(slot, priority);
                assert_eq!(set, Err(Error::InvalidPriority));
            }
        }
        assert_eq!(os.set_priority(9, 63), Err(Error::EmptySlot));
        assert_eq!(os.set_priority(SPACE, 63), Err(Error::WrongKind));
        assert_eq!(os.thread(runs).priority, 5);
    });
}

/// A Stopped Thread keeps its priority, and it applies when it is started.
#[test]
fn the_priority_of_a_stopped_thread_counts_later() {
    check_spaces(|os| {
        let runs = started(os, 10, 5);
        let other = thread(os, 11, 2);
        assert_eq!(os.schedule(), Some(runs));
        assert_eq!(os.set_priority(11, 8), Ok(()));
        assert_eq!(os.schedule(), Some(runs));
        assert_eq!(os.start(11), Ok(()));
        assert_eq!(os.schedule(), Some(other));
        assert_eq!(os.stop(11), Ok(()));
        assert_eq!(os.thread(other).priority, 8);
    });
}

/// Without a current Thread, these do nothing. The design says so only for
/// `save_registers`.
#[test]
fn nothing_happens_without_a_current_thread() {
    check_spaces(|os| {
        let waits = started(os, 10, 5);
        for _ in 0..2 {
            os.yield_now();
            os.fault_untold();
            os.charge(TURN);
            os.save_registers([7; _]);
            assert_eq!(os.queue(5), [waits]);
            assert_eq!(left(os, waits), TURN);
        }
        assert_eq!(os.schedule(), Some(waits));
        assert_eq!(os.thread(waits).registers, ODD.registers.initial);
    });
}

/// A Thread that dies while it was displaced leaves the front of its queue.
#[test]
fn a_displaced_thread_can_die() {
    check_spaces(|os| {
        for slot in some([10, 11]) {
            let (a, b) = (started(os, 10, 5), started(os, 11, 5));
            assert_eq!(os.schedule(), Some(a));
            let high = started(os, 12, 6);
            assert_eq!(os.schedule(), Some(high));
            assert_eq!(os.delete(own(slot)), Ok(()));
            os.fault_untold();
            let stays = if slot == 10 { b } else { a };
            assert_eq!(os.schedule(), Some(stays));
            assert_eq!(os.queue(5), []);
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
    });
}
