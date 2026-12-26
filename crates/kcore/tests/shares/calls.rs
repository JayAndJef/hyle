//! The calls `set_share`, `use_share`, `time_used`, and what `narrow`, `start` and the calls for
//! capabilities do with Shares: `syscalls.md`, `abi.md` and `devices.md`.

use crate::numbers::*;
use crate::os::*;

/// The calls about a share, each with this slot for the Shares and this number.
fn about_a_share(shares: u64, number: u64) -> [Ask; 3] {
    [
        Ask::new(SET_SHARE, &[shares, number, 10]),
        Ask::new(USE_SHARE, &[Object::Thread(1).slot(), shares, number]),
        Ask::new(TIME_USED, &[shares, number]),
    ]
}

/// Slot `index` of the table in slot `table`.
fn inside(table: u64, index: u64) -> u64 {
    table << 32 | index
}

fn narrow(source: u64, target: u64, first: u64, count: u64) -> Ask {
    Ask::new(NARROW, &[source, target, first, count])
}

/// Checks which shares a slot names, at both ends of the range.
#[track_caller]
fn names(os: &mut Os, slot: u64, first: u64, count: u64) {
    let inside = [first, first + count - 1];
    let outside = [first.checked_sub(1), Some(first + count)];
    for number in inside {
        os.does(Ask::new(TIME_USED, &[slot, number]));
    }
    for number in outside.into_iter().flatten() {
        os.fails(Ask::new(TIME_USED, &[slot, number]), OUT_OF_RANGE);
    }
}

// Errors.

/// "Checks of `set_share` and `time_used`, in order: `amount` is at most 1,000
/// (`InvalidAmount`), `shares` holds Shares (`EmptySlot`, `WrongKind`), `number` is in its
/// range (`OutOfRange`)." Errors of finding a slot come after the numbers.
#[test]
fn set_share_checks_in_order() {
    check(&scene(&[10]), |os| {
        let set = |shares, number, amount| Ask::new(SET_SHARE, &[shares, number, amount]);
        for amount in [1001, 1 << 32, u64::MAX] {
            for (shares, number) in [(0, 64), (SPARE, 64), (TABLE, 64), (SHARES, 64), (SHARES, 0)] {
                os.fails(set(shares, number, amount), INVALID_AMOUNT);
            }
        }
        for amount in [0, 1000] {
            os.fails(set(0, 64, amount), INVALID_SLOT);
            os.fails(set(LAST + 1, 64, amount), INVALID_SLOT);
            os.fails(set(SPARE, 64, amount), EMPTY_SLOT);
            os.fails(set(TABLE, 64, amount), WRONG_KIND);
            os.fails(set(Object::Thread(1).slot(), 0, amount), WRONG_KIND);
            for number in [64, 1 << 32, u64::MAX] {
                os.fails(set(SHARES, number, amount), OUT_OF_RANGE);
            }
            os.does(set(SHARES, 63, amount));
            os.does(set(SHARES, 0, amount));
        }
    });
}

/// The same for `time_used`, which has no amount: what is in that register does not matter.
#[test]
fn time_used_checks_in_order() {
    check(&scene(&[10]), |os| {
        let used = |shares, number| Ask::new(TIME_USED, &[shares, number, u64::MAX]);
        os.fails(used(0, 64), INVALID_SLOT);
        os.fails(used(LAST + 1, 64), INVALID_SLOT);
        os.fails(used(inside(SPARE, SHARES), 0), EMPTY_SLOT);
        os.fails(used(inside(SHARES, SHARES), 0), WRONG_KIND);
        os.fails(used(SPARE, 64), EMPTY_SLOT);
        os.fails(used(TABLE, 64), WRONG_KIND);
        os.fails(used(SHARES, 64), OUT_OF_RANGE);
        os.fails(used(SHARES, u64::MAX), OUT_OF_RANGE);
        os.does(used(SHARES, 63));
        os.does(used(inside(TABLE, SHARES), 0));
    });
}

/// "`use_share` first checks that `thread` holds a Thread (`EmptySlot`, `WrongKind`), and then
/// `shares` and `number`." All slots are found before that, in this order.
#[test]
fn use_share_checks_in_order() {
    check(&scene(&[10]), |os| {
        let thread = Object::Thread(1).slot();
        let using = |thread, shares, number| Ask::new(USE_SHARE, &[thread, shares, number]);
        os.fails(using(0, inside(SPARE, 1), 64), INVALID_SLOT);
        os.fails(using(inside(SPARE, 1), 0, 64), EMPTY_SLOT);
        os.fails(using(SPARE, 0, 64), INVALID_SLOT);
        os.fails(using(TABLE, inside(SPARE, 1), 64), EMPTY_SLOT);
        os.fails(using(SPARE, TABLE, 64), EMPTY_SLOT);
        os.fails(using(TABLE, SPARE, 64), WRONG_KIND);
        os.fails(using(SHARES, SPARE, 64), WRONG_KIND);
        os.fails(using(thread, SPARE, 64), EMPTY_SLOT);
        os.fails(using(thread, thread, 64), WRONG_KIND);
        os.fails(using(thread, SHARES, 64), OUT_OF_RANGE);
        os.fails(using(thread, SHARES, u64::MAX), OUT_OF_RANGE);
        os.does(using(thread, SHARES, 63));
    });
}

/// "A call that returns an error has changed nothing a program can observe."
#[test]
fn a_call_that_fails_changes_nothing() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(5, 100)], &[(2, None), (1, Some(5))]);
        os.pass(10 * MS);
        os.is_running(2);
        os.fails(set_share(5, 1001), INVALID_AMOUNT);
        os.fails(Ask::new(SET_SHARE, &[TABLE, 5, 100]), WRONG_KIND);
        os.fails(use_share(1, 64), OUT_OF_RANGE);
        assert_eq!(os.used(5), 10 * MS);
        os.runs_until(PERIOD);
        assert_eq!(
            os.runs_for(PERIOD),
            [(Some(1), 10 * MS), (Some(2), 90 * MS)]
        );
    });
}

/// `abi.md`: "`time_used` [returns] the time in nanoseconds" in `rdi`. Nothing else changes
/// besides `rax`, and `set_share` and `use_share` change nothing else at all.
#[test]
fn only_the_result_changes_in_the_registers() {
    check(&scene(&[10]), |os| {
        for (ask, result) in [
            (set_share(5, 100), None),
            (use_share(0, 5), None),
            // The first program has run for this call with share 5.
            (time_used(5), Some(TICK)),
            (time_used(6), Some(0)),
        ] {
            let mut expected = ask.0;
            expected[FORMAT.number] = 0;
            if let Some(result) = result {
                expected[FORMAT.badge] = result;
            }
            os.does(ask);
            assert_eq!(os.seen.registers.as_deref(), Some(&expected));
        }
    });
}

// The capability.

/// `abi.md`: slot 6 of the first program holds "Shares, for all numbers".
#[test]
fn the_first_program_has_all_shares() {
    check(&scene(&[]), |os| {
        names(os, SHARES, 0, SHARE_COUNT);
    });
}

/// "`narrow` makes one for a smaller range", for all three calls.
#[test]
fn narrow_makes_a_smaller_range() {
    check(&scene(&[10]), |os| {
        for (first, count) in some([(8, 4), (0, 1), (63, 1), (0, 64)]) {
            os.does(narrow(SHARES, SPARE, first, count));
            names(os, SPARE, first, count);
            for ask in about_a_share(SPARE, first) {
                os.does(ask);
            }
            for ask in about_a_share(SPARE, first + count) {
                os.fails(ask, OUT_OF_RANGE);
            }
            os.does(delete(SPARE));
        }
    });
}

/// "`count` is at least 1 (`InvalidCount`), `source` holds Interrupts, Ports or Shares
/// (`EmptySlot`, `WrongKind`), all `count` numbers from `first` on exist and are in its range
/// (`OutOfRange`), `target` is empty (`SlotInUse`)."
#[test]
fn narrow_checks_in_order() {
    check(&scene(&[10]), |os| {
        os.fails(narrow(0, 0, 64, 0), INVALID_COUNT);
        os.fails(narrow(0, inside(SPARE, 1), 64, 1), INVALID_SLOT);
        os.fails(narrow(SPARE, 0, 64, 1), INVALID_SLOT);
        os.fails(narrow(SPARE, SHARES, 64, 1), EMPTY_SLOT);
        os.fails(narrow(TABLE, SHARES, 64, 1), WRONG_KIND);
        for (first, count) in [
            (64, 1),
            (0, 65),
            (63, 2),
            (1, u64::MAX),
            (u64::MAX, 1),
            (u64::MAX, 2),
        ] {
            os.fails(narrow(SHARES, SHARES, first, count), OUT_OF_RANGE);
        }
        os.fails(narrow(SHARES, SHARES, 0, 64), SLOT_IN_USE);
        // The range of the source counts, and not that of the first one.
        os.does(narrow(SHARES, SPARE, 8, 4));
        for (first, count) in [(7, 1), (7, 2), (11, 2), (12, 1), (8, 5)] {
            os.fails(narrow(SPARE, SPARE + 1, first, count), OUT_OF_RANGE);
        }
        os.does(narrow(SPARE, SPARE + 1, 9, 3));
        names(os, SPARE + 1, 9, 3);
    });
}

/// `devices.md`: "All three kinds can be copied, moved, sent, deleted and revoked like others.
/// They have no rights and no badge."
#[test]
fn shares_can_be_copied_moved_deleted_and_revoked() {
    check(&scene(&[10]), |os| {
        let [one, two, three, four] = [0, 1, 2, 3].map(|number| SPARE + number);
        os.does(narrow(SHARES, one, 8, 4));
        // Asking for no right at all changes nothing.
        os.does(Ask::new(COPY, &[one, two, 0, 0]));
        names(os, two, 8, 4);
        // 12 is `InvalidBadge`.
        os.fails(Ask::new(COPY, &[one, three, 7, 1]), 12);
        os.does(narrow(two, three, 9, 1));
        os.does(Ask::new(MOVE, &[two, four]));
        os.fails(Ask::new(TIME_USED, &[two, 8]), EMPTY_SLOT);
        names(os, four, 8, 4);
        // The moved one is still the parent of what was made from it, and a child of the first.
        os.does(Ask::new(REVOKE, &[four]));
        os.fails(Ask::new(TIME_USED, &[three, 9]), EMPTY_SLOT);
        os.does(narrow(four, three, 9, 1));
        // "Its children become children of its parent."
        os.does(delete(four));
        names(os, three, 9, 1);
        os.does(Ask::new(REVOKE, &[one]));
        os.fails(Ask::new(TIME_USED, &[three, 9]), EMPTY_SLOT);
        names(os, one, 8, 4);
        os.does(Ask::new(REVOKE, &[SHARES]));
        os.fails(Ask::new(TIME_USED, &[one, 8]), EMPTY_SLOT);
        names(os, SHARES, 0, 64);
    });
}

/// "Can be […] sent": with a message, and with an answer.
#[test]
fn shares_can_be_sent() {
    check(&scene(&[20, 10]), |os| {
        os.begin(&[], &[(1, None), (2, None)]);
        os.does(narrow(SHARES, SPARE, 8, 4));
        os.asks(recv(0, 0).taking(SPARE + 1));
        os.is_running(2);
        os.asks(call(0).sending(SPARE).taking(SPARE + 2));
        os.is_running(1);
        assert_eq!(os.register(FORMAT.arrived), 1);
        names(os, SPARE + 1, 8, 4);
        os.does(narrow(SHARES, SPARE + 3, 1, 1));
        os.does(reply(0).sending(SPARE + 3));
        os.asks(wait(1));
        os.is_running(2);
        assert_eq!(os.register(FORMAT.arrived), 1);
        names(os, SPARE + 2, 1, 1);
        // "The copy is a child of the sender's capability, so the sender can revoke it."
        os.does(Ask::new(REVOKE, &[SPARE + 3]));
        os.fails(Ask::new(TIME_USED, &[SPARE + 2, 1]), EMPTY_SLOT);
    });
}

/// `devices.md`: "Deleting one changes nothing about […] the share." The same goes for revoking
/// what was made from one, and for a Thread that uses the share.
#[test]
fn a_share_lives_on_without_its_capability() {
    check(&scene(&[10, 20]), |os| {
        os.does(narrow(SHARES, SPARE, 5, 1));
        os.does(Ask::new(SET_SHARE, &[SPARE, 5, 100]));
        os.does(Ask::new(USE_SHARE, &[Object::Thread(1).slot(), SPARE, 5]));
        os.does(Ask::new(REVOKE, &[SHARES]));
        os.fails(Ask::new(TIME_USED, &[SPARE, 5]), EMPTY_SLOT);
        os.does(delete(SHARES));
        // The first program goes on as a Thread without a share.
        os.asks(start(1));
        os.is_running(1);
        os.pass(PERIOD - os.now % PERIOD);
        let runs = os.runs_for(PERIOD);
        assert_eq!(runs, [(Some(1), 10 * MS), (Some(0), 90 * MS)]);
    });
}

// `use_share`.

/// "`use_share` lets a Thread use a share instead of the one it had. Its state and its turn
/// stay as they are. A Ready Thread goes to the back of its queue."
#[test]
fn use_share_moves_a_ready_thread_to_the_back() {
    check(&scene(&[10, 10, 10, 20]), |os| {
        let threads = [(4, Some(4)), (1, Some(1)), (2, Some(2)), (3, Some(3))];
        os.begin(&[1, 2, 3, 4].map(|share| (share, 200)), &threads);
        os.asks(wait(0));
        os.is_running(1);
        // It has used 3 ms of its turn when it is displaced.
        os.pass(3 * MS - 1);
        os.interrupt();
        os.is_running(4);
        // The same share counts as a new one too.
        os.does(use_share(1, 1));
        os.asks(wait(0));
        assert_eq!(
            os.runs_for(37 * MS),
            [
                (Some(2), TURN),
                (Some(3), TURN),
                // The rest of its turn.
                (Some(1), 7 * MS),
                (Some(2), TURN),
            ]
        );
    });
}

/// A Stopped Thread stays Stopped, and a waiting one goes on waiting.
#[test]
fn use_share_leaves_the_state_as_it_is() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(1, 100), (2, 100)], &[(2, Some(2))]);
        os.does(use_share(1, 1));
        os.asks(wait(0));
        assert_eq!(os.seen.current, None);
        os.interrupt();
        os.asks(start(1));
        os.asks(wait(0));
        os.is_running(1);
        os.does(use_share(2, 1));
        os.asks(wait(1));
        assert_eq!(os.seen.current, None);
        os.interrupt();
        os.is_running(2);
        // Now it is paid for by share 1.
        let before = os.used(1);
        assert_eq!(os.used(1), before + 1);
    });
}

/// "If it is the caller, its time counts for the new share from this call on", and the one
/// before has paid for the call. "Whether the share has an amount does not matter."
#[test]
fn the_caller_uses_its_new_share_from_the_call_on() {
    check(&scene(&[10]), |os| {
        os.begin(&[(1, 100), (2, 0)], &[(1, Some(1))]);
        os.pass(MS);
        os.does(use_share(1, 2));
        os.pass(MS);
        assert_eq!(os.used(1), MS + 1);
        // The 1 ms, the call before and this one.
        assert_eq!(os.used(2), MS + 2);
    });
}

/// A Thread that gets a share with time left displaces one that is not covered, and one that
/// gives up its share is displaced.
#[test]
fn a_new_share_counts_at_once() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(1, 500), (2, 0)], &[(2, None), (1, Some(2))]);
        os.is_running(2);
        assert!(!os.asks(use_share(1, 1)));
        os.is_running(1);
        assert!(!os.asks(use_share(1, 2)));
        os.is_running(2);
    });
}

// `start`.

/// Thread 3 has the highest priority and starts Thread 1. Returns the share that Thread 1 has
/// then, from 1 to 3, by letting both run for a while.
fn started_with(os: &mut Os) -> Option<u64> {
    os.does(start(1));
    let mut found = None;
    let before = [1, 2, 3].map(|share| os.used(share));
    os.asks(wait(0));
    os.is_running(1);
    os.pass(MS);
    os.interrupt();
    os.is_running(3);
    let after = [1, 2, 3].map(|share| os.used(share));
    for (share, (before, after)) in (1..).zip(before.into_iter().zip(after)) {
        // Calls take a few ticks.
        if after - before > MS {
            assert_eq!(found, None);
            found = Some(share);
        }
    }
    found
}

/// "`start` gives a Stopped Thread without a share the caller's own one." One that has a share
/// keeps it, also if that one has the amount 0. "All Threads that used this number before lose
/// it", so such a Thread gets the one of the caller too.
#[test]
fn start_gives_the_share_of_the_caller() {
    let scene = scene(&[10, 20, 30]);
    let test = |prepare: &dyn Fn(&mut Os), expected: Option<u64>| {
        check(&scene, |os| {
            os.begin(&[(1, 100), (2, 0), (3, 100)], &[(3, Some(3))]);
            prepare(os);
            assert_eq!(started_with(os), expected);
        });
    };
    test(&|_| {}, Some(3));
    test(&|os| os.does(use_share(1, 1)), Some(1));
    test(&|os| os.does(use_share(1, 2)), Some(2));
    let loses = |os: &mut Os| {
        os.does(use_share(1, 1));
        os.does(set_share(1, 100));
    };
    test(&loses, Some(3));
    // The caller has lost its own share.
    test(&|os| os.does(set_share(3, 100)), None);
}

/// "And not that of a client for which the caller works. […] A server that starts Threads for
/// others should call `use_share` before."
#[test]
fn start_does_not_give_the_share_of_a_client() {
    for own in some([Some(3), None]) {
        check(&scene(&[10, 20, 30]), |os| {
            os.begin(&[(1, 100), (2, 100), (3, 100)], &[(3, own), (2, Some(2))]);
            if os.seen.current == Some(2) {
                // The server has no share, so it is not covered yet.
                os.asks(call(0));
                os.does(recv(0, 0));
            } else {
                os.asks(recv(0, 0));
                os.asks(call(0));
            }
            os.is_running(3);
            assert_eq!(started_with(os), own);
        });
    }
}

/// "For a Thread in any other state, the call does nothing": it gets no share either.
#[test]
fn start_gives_nothing_to_a_thread_that_is_not_stopped() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(2, 100)], &[(1, None), (2, Some(2))]);
        os.does(start(1));
        os.asks(wait(0));
        os.is_running(1);
        let before = os.used(2);
        os.pass(MS);
        assert_eq!(os.used(2), before);
    });
}

/// "It has the whole amount left" and "has used no time": also for the Threads that get the
/// share after `set_share`. The caller of `set_share` loses the share too.
#[test]
fn the_caller_of_set_share_loses_its_share_too() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(1, 100), (2, 100)], &[(1, Some(1)), (2, Some(2))]);
        os.is_running(2);
        // It has no share after this, and so Thread 1 is better.
        while os.seen.current == Some(2) {
            os.asks(set_share(2, 100));
        }
        os.is_running(1);
        os.pass(10 * MS - 3);
        os.is_running(1);
        assert_eq!(os.used(2), 0);
    });
}
