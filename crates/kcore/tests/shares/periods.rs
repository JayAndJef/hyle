//! Amounts, periods and what is left: "Shares" in `processor-time.md`, and the first part of
//! "Who pays".

use crate::numbers::*;
use crate::os::*;

/// Two Threads: number 1 has a share and a low priority. Number 2 has none and a higher one, so
/// it runs whenever number 1 is not covered.
fn against_spare_time(amount: u64, test: impl Fn(&mut Os)) {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(5, amount)], &[(2, None), (1, Some(5))]);
        test(os);
    });
}

/// "Time is divided into periods of 100 ms", and "when a period begins, each share has its
/// whole amount left. An amount of 200 stands for 20 ms here."
#[test]
fn each_period_brings_the_whole_amount() {
    against_spare_time(200, |os| {
        for _ in some(0..3) {
            let runs = os.runs_for(PERIOD);
            assert_eq!(runs, [(Some(1), 20 * MS), (Some(2), 80 * MS)]);
        }
    });
}

/// "0 to 1,000 thousandths", at both ends. One thousandth is 0.1 ms.
#[test]
fn the_smallest_and_the_largest_amount() {
    against_spare_time(0, |os| {
        assert_eq!(os.runs_for(2 * PERIOD), [(Some(2), 2 * PERIOD)]);
    });
    against_spare_time(1, |os| {
        let expected = [(Some(1), MS / 10), (Some(2), PERIOD - MS / 10)];
        assert_eq!(os.runs_for(PERIOD), expected);
        assert_eq!(os.runs_for(PERIOD), expected);
    });
    against_spare_time(999, |os| {
        assert_eq!(os.runs_for(PERIOD), [(Some(1), 9990), (Some(2), 10)]);
    });
    against_spare_time(1000, |os| {
        assert_eq!(os.runs_for(2 * PERIOD), [(Some(1), 2 * PERIOD)]);
    });
}

/// The next period begins on time, also if all shares are used up and no turn ends then.
#[test]
fn a_period_begins_in_the_middle_of_a_turn() {
    against_spare_time(105, |os| {
        // The share of the first program would have time left.
        os.does(set_share(62, 0));
        os.pass(PERIOD - os.time());
        for _ in some(0..2) {
            let runs = os.runs_for(PERIOD);
            assert_eq!(runs, [(Some(1), 1050), (Some(2), PERIOD - 1050)]);
        }
    });
}

/// "What was not used before is lost."
#[test]
fn what_was_not_used_is_lost() {
    against_spare_time(200, |os| {
        os.is_running(1);
        os.asks(wait(0));
        // Thread 2 has the time for more than two periods.
        os.pass(2 * PERIOD + 999);
        os.is_running(2);
        os.interrupt();
        os.is_running(1);
        assert_eq!(os.now % PERIOD, 1001);
        let runs = os.runs_for(PERIOD - 1001);
        assert_eq!(runs, [(Some(1), 20 * MS), (Some(2), PERIOD - 3001)]);
    });
}

/// "All other time is spare time. It is free": whoever has run in it for long has the whole
/// amount again in the next period.
#[test]
fn spare_time_is_free() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(5, 100)], &[(2, None), (1, Some(5))]);
        os.pass(10 * MS);
        os.is_running(2);
        os.asks(wait(0));
        // Thread 1 is alone.
        assert_eq!(os.runs_for(50 * MS), [(Some(1), 50 * MS)]);
        os.interrupt();
        assert_eq!(os.runs_for(40 * MS - 2), [(Some(2), 40 * MS - 2)]);
        let runs = os.runs_for(PERIOD);
        assert_eq!(runs, [(Some(1), 10 * MS), (Some(2), 90 * MS)]);
    });
}

/// "The same for all shares": a share that gets its amount in the middle of a period has it
/// once more when the period ends for all.
#[test]
fn all_shares_have_the_same_periods() {
    check(&scene(&[10, 20, 30]), |os| {
        os.begin(&[], &[(3, None), (2, None), (1, Some(5))]);
        os.is_running(3);
        os.pass(70 * MS - 2);
        os.does(set_share(5, 200));
        os.asks(use_share(1, 5));
        let begun = os.time();
        // It has 20 ms until about 90 ms, and 20 ms from 100 ms on.
        assert_eq!(
            os.runs_until(2 * PERIOD),
            [
                (Some(1), 20 * MS),
                (Some(3), 80 * MS - begun),
                (Some(1), 20 * MS),
                (Some(3), 80 * MS),
            ]
        );
    });
}

/// "They begin at boot": the first one ends 100 ms after it.
#[test]
fn the_first_period_begins_at_boot() {
    check(&scene(&[10]), |os| {
        os.does(set_share(5, 200));
        os.does(use_share(1, 5));
        // The first program is not covered, so the other one displaces it at once.
        assert!(!os.asks(start(1)));
        let begun = os.now;
        assert_eq!(
            os.runs_until(PERIOD + 30 * MS),
            [
                (Some(1), 20 * MS),
                (Some(0), 80 * MS - begun),
                (Some(1), 20 * MS),
                (Some(0), 10 * MS),
            ]
        );
    });
}

/// "They […] go on while the processor sleeps", and "nobody pays while the processor sleeps".
#[test]
fn periods_go_on_during_sleep_and_nobody_pays() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(5, 200)], &[(2, None), (1, Some(5))]);
        os.pass(5 * MS - 1);
        os.asks(wait(0));
        os.is_running(2);
        os.asks(wait(1));
        assert_eq!((os.seen.current, os.seen.deadline), (None, None));
        // Sleep in the middle of a period costs nothing: 15 ms are left.
        os.enter(os.now + 50 * MS, &Cause::Interrupt, PLENTY);
        os.is_running(1);
        assert_eq!(os.now % PERIOD, 55 * MS + 1);
        os.does(signal(1));
        os.does(time_used(5));
        assert_eq!(os.register(FORMAT.badge), (5 * MS + 2) * TICK);
        assert_eq!(os.runs_for(15 * MS - 2), [(Some(1), 15 * MS - 2)]);
        os.is_running(2);
        // Both sleep until the third period has begun. The share is whole again.
        os.asks(wait(1));
        os.is_running(1);
        os.asks(wait(0));
        os.enter(2 * PERIOD + os.now, &Cause::Interrupt, PLENTY);
        let begun = os.now % PERIOD;
        os.does(signal(1));
        let runs = os.runs_for(PERIOD - begun - 1);
        let rest = PERIOD - begun - 20 * MS;
        assert_eq!(runs, [(Some(1), 20 * MS - 1), (Some(2), rest)]);
    });
}

/// "It first takes the time that has passed, then looks at the limits, and only then begins a
/// new period." So if the kernel is late, the old share pays for all of the time, "until
/// nothing is left", and the new one is whole. The next period still begins in time.
#[test]
fn a_late_kernel_takes_the_time_before_the_period_begins() {
    against_spare_time(200, |os| {
        os.asks(wait(0));
        os.pass(85 * MS - 1);
        os.interrupt();
        os.is_running(1);
        // It has 20 ms left and the period 15 ms. The kernel comes 5 ms late.
        os.enter(
            PERIOD + 5 * MS + os.now / PERIOD * PERIOD,
            &Cause::Timer,
            PLENTY,
        );
        os.is_running(1);
        assert_eq!(os.used(5), 20 * MS + 1);
        let runs = os.runs_for(PERIOD - 5 * MS - 1);
        assert_eq!(runs, [(Some(1), 20 * MS - 1), (Some(2), 75 * MS)]);
        assert_eq!(os.runs_for(MS), [(Some(1), MS)]);
    });
}

/// "Each limit can be passed by the time of one step of the kernel": what is taken too much is
/// not taken from the next amount. After several periods without the kernel, one is there.
#[test]
fn what_is_taken_too_much_is_forgotten() {
    for late in some([7 * MS, PERIOD, 3 * PERIOD + 7 * MS]) {
        against_spare_time(200, |os| {
            os.enter(os.now + 20 * MS + late, &Cause::Timer, PLENTY);
            let begun = os.now % PERIOD;
            if late < PERIOD - 20 * MS {
                os.is_running(2);
                os.pass(PERIOD - begun);
            } else {
                os.is_running(1);
            }
            let left = PERIOD - os.now % PERIOD;
            let runs = os.runs_for(left);
            assert_eq!(runs, [(Some(1), 20 * MS), (Some(2), left - 20 * MS)]);
        });
    }
}

/// "A Thread uses at most one share, and any number of Threads can use the same one": they
/// have its amount together.
#[test]
fn threads_with_the_same_share_have_one_amount() {
    check(&scene(&[10, 10, 20]), |os| {
        let threads = [(3, None), (1, Some(5)), (2, Some(5))];
        os.begin(&[(5, 250), (6, 100)], &threads);
        let runs = os.runs_for(PERIOD);
        assert_eq!(
            runs,
            [
                (Some(1), TURN),
                (Some(2), TURN),
                (Some(1), 5 * MS),
                (Some(3), 75 * MS),
            ]
        );
        os.is_running(1);
        // With another share, Thread 1 has nothing of the first one any more. That one has paid
        // for the call. Thread 1 goes on with half of a turn.
        os.does(use_share(1, 6));
        let runs = os.runs_for(PERIOD - 1);
        assert_eq!(
            runs,
            [
                (Some(1), 5 * MS - 1),
                (Some(2), TURN),
                (Some(1), 5 * MS + 1),
                (Some(2), 15 * MS - 1),
                (Some(3), 65 * MS),
            ]
        );
    });
}

/// "`time_used` returns how much time the Threads have run that a share stands for, since
/// `set_share` and in nanoseconds. It counts spare time too."
#[test]
fn time_used_counts_all_threads_and_spare_time() {
    check(&scene(&[10, 10]), |os| {
        os.begin(&[(5, 50)], &[(1, Some(5)), (2, Some(5))]);
        // Of these 50 ms, 45 are spare time.
        os.pass(50 * MS);
        os.does(time_used(5));
        assert_eq!(os.register(FORMAT.badge), 50_000_000 + TICK);
        os.pass(3 * PERIOD);
        assert_eq!(os.used(5), 350 * MS + 2);
        // "It has the whole amount left, and has used no time."
        let current = os.seen.current.unwrap();
        os.does(use_share(current, 6));
        os.does(set_share(5, 50));
        assert_eq!(os.used(5), 0);
        os.pass(10);
        assert_eq!(os.used(5), 0, "nobody uses it any more");
        os.does(use_share(current, 5));
        assert_eq!(os.used(5), 1);
    });
}

/// "At the start, all shares have the amount 0, and no Thread uses one."
#[test]
fn at_the_start_nobody_uses_a_share() {
    check(&scene(&[10, 20]), |os| {
        for share in some([0, 1, 31, 32, 62, 63]) {
            assert_eq!(os.used(share), 0);
        }
        // A share that nobody has set covers nobody.
        os.does(use_share(1, 63));
        os.does(start(1));
        os.does(start(2));
        os.is_running(0);
        os.asks(stop(0));
        assert_eq!(os.runs_for(PERIOD), [(Some(2), PERIOD)]);
    });
}

/// "The kernel does not check that all amounts together are at most the whole time."
#[test]
fn all_amounts_can_be_1000() {
    check(&scene(&[10, 20]), |os| {
        for share in some(0..SHARE_COUNT) {
            os.does(set_share(share, MOST_AMOUNT));
        }
        os.does(set_share(1, MOST_AMOUNT));
        os.begin(&[], &[(1, Some(0)), (2, Some(1))]);
        // Nobody can rely on theirs then.
        assert_eq!(os.runs_for(2 * PERIOD), [(Some(2), 2 * PERIOD)]);
    });
}

/// `set_share` "starts it afresh: it has the whole amount left". So a share can have its amount
/// twice in one period. "All Threads that used this number before lose it."
#[test]
fn set_share_starts_afresh_and_takes_the_share_away() {
    check(&scene(&[10, 20, 10]), |os| {
        os.begin(&[(5, 200)], &[(2, None), (1, Some(5)), (3, Some(5))]);
        os.pass(20 * MS);
        os.is_running(2);
        os.does(set_share(5, 200));
        os.pass(8 * MS);
        os.is_running(2);
        // Thread 3 gets it again, Thread 1 does not.
        os.asks(use_share(3, 5));
        os.is_running(3);
        let rest = 80 * MS - os.time();
        let runs = os.runs_until(PERIOD);
        assert_eq!(runs, [(Some(3), 20 * MS), (Some(2), rest)]);
        assert_eq!(
            os.runs_for(PERIOD),
            [(Some(3), 20 * MS), (Some(2), 80 * MS)]
        );
    });
}

/// A share with a new amount has that one, also in the periods after it.
#[test]
fn a_new_amount_replaces_the_old_one() {
    against_spare_time(300, |os| {
        for amount in some([100, 0, 500]) {
            os.pass(60 * MS);
            os.is_running(2);
            os.does(set_share(5, amount));
            let _ = os.asks(use_share(1, 5));
            os.pass(PERIOD - os.now % PERIOD);
            let used = os.runs_for(PERIOD);
            let covered = amount * PART;
            if covered == 0 {
                assert_eq!(used, [(Some(2), PERIOD)]);
            } else {
                assert_eq!(used, [(Some(1), covered), (Some(2), PERIOD - covered)]);
            }
        }
    });
}

/// "It first takes the time that has passed, but at least one tick of its clock." So a Thread
/// also pays if the kernel is entered twice at the same time.
#[test]
fn an_entry_at_the_same_time_costs_one_tick() {
    // The amount is 10 ticks.
    against_spare_time(1, |os| {
        for _ in 0..10 {
            os.is_running(1);
            os.enter(os.now, &Cause::Timer, PLENTY);
        }
        assert_eq!(os.time(), 0);
        os.is_running(2);
        assert_eq!(os.used(5), 10);
        // The turn has paid for it too.
        os.asks(wait(1));
        os.is_running(1);
        os.pass(TURN - 11);
        assert_eq!(os.seen.deadline, Some(os.now + 1));
    });
}

/// "The time of a Thread includes that of the kernel for its calls and for interrupts that
/// arrive meanwhile."
#[test]
fn calls_and_interrupts_are_paid_for_by_the_current_thread() {
    check(&scene(&[10, 20]), |os| {
        os.begin(&[(5, 100)], &[(2, None), (1, Some(5))]);
        os.is_running(1);
        let start = os.now;
        for _ in some(0..100) {
            os.does(signal(1));
            // Nobody waits for it, so it changes nothing.
            os.interrupt();
            os.is_running(1);
        }
        let so_far = os.now - start;
        let runs = os.runs_for(PERIOD - so_far);
        assert_eq!(runs, [(Some(1), 10 * MS - so_far), (Some(2), 90 * MS)]);
    });
}
