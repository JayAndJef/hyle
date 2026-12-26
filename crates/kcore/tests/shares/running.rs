//! Who runs: the section of that name in `processor-time.md`, and "Priorities" in
//! `threads.md`.

use crate::numbers::*;
use crate::os::*;

/// "The kernel runs a covered Thread if there is one that is Ready or Running. Only if there is
/// none, it runs one of the others. Among those that it can choose from, the priority decides."
#[test]
fn covered_threads_come_first_and_then_the_priority() {
    check(&scene(&[0, 10, 20, 63]), |os| {
        let shares = [(1, 100), (2, 100), (3, 100)];
        let threads = [(4, None), (1, Some(1)), (2, Some(2)), (3, Some(3))];
        os.begin(&shares, &threads);
        let expected = [
            (Some(3), 10 * MS),
            (Some(2), 10 * MS),
            (Some(1), 10 * MS),
            // Nobody is covered any more.
            (Some(4), 70 * MS),
        ];
        assert_eq!(os.runs_for(PERIOD), expected);
        assert_eq!(os.runs_for(PERIOD), expected);
    });
}

/// "If no covered Thread is Ready, a Thread can use all of the time, however small its share
/// is."
#[test]
fn a_thread_alone_has_all_of_the_time() {
    for amount in some([1, 0]) {
        check(&scene(&[10]), |os| {
            os.begin(&[(1, amount)], &[(1, Some(1))]);
            assert_eq!(os.runs_for(2 * PERIOD), [(Some(1), 2 * PERIOD)]);
        });
    }
}

/// "There is one queue for each priority. A share that is used up, or gets its next amount,
/// does not change the place of its Threads in it. The kernel only passes over those that are
/// not covered."
#[test]
fn a_share_does_not_change_the_places_in_the_queue() {
    check(&scene(&[20, 20, 20]), |os| {
        // The queue is 2, 3, 1.
        os.begin(&[(1, 50)], &[(2, None), (3, None), (1, Some(1))]);
        let turns = |order: &[usize]| -> Runs {
            order.iter().map(|thread| (Some(*thread), TURN)).collect()
        };
        // Thread 1 is covered for half of a turn and goes on, because nobody is better. It
        // comes before the others although it is the last.
        assert_eq!(os.runs_for(PERIOD), turns(&[1, 2, 3, 1, 2, 3, 1, 2, 3, 1]));
        // Its turn has ended with the period, so it is the last again, and the same follows.
        assert_eq!(os.runs_for(PERIOD), turns(&[1, 2, 3, 1, 2, 3, 1, 2, 3, 1]));
    });
}

/// "A covered Thread is better than one that is not": one that becomes Ready displaces a
/// Running one with a higher priority that is not covered, and not the other way round. "A
/// Thread that is displaced goes to the front of its queue and keeps the rest of its turn."
#[test]
fn a_covered_thread_displaces_one_that_is_not() {
    check(&scene(&[10, 30, 30]), |os| {
        os.begin(&[(1, 20)], &[(2, None), (3, None), (1, Some(1))]);
        os.asks(wait(0));
        os.is_running(2);
        os.pass(3 * MS);
        os.interrupt();
        // Thread 1 has 2 ms minus 1 tick. Then Thread 2 has the rest of its turn.
        let runs = os.runs_for(20 * MS);
        assert_eq!(
            runs,
            [
                (Some(1), 2 * MS - 1),
                (Some(2), 7 * MS - 1),
                (Some(3), TURN),
                (Some(2), MS + 2),
            ]
        );
    });
}

/// The other direction: a Thread that is not covered displaces no covered one, whatever its
/// priority is.
#[test]
fn a_priority_does_not_displace_a_covered_thread() {
    check(&scene(&[10, 63]), |os| {
        os.begin(&[(1, 100)], &[(2, None), (1, Some(1))]);
        os.asks(wait(0));
        os.is_running(2);
        os.asks(wait(1));
        os.interrupt();
        // This wakes Thread 2. Thread 1 goes on and has run for 2 ticks.
        os.does(signal(1));
        let runs = os.runs_for(20 * MS);
        assert_eq!(runs, [(Some(1), 10 * MS - 2), (Some(2), 10 * MS + 2)]);
    });
}

/// "If both are covered, or neither is, the one with the higher priority is better", and not
/// one with the same.
#[test]
fn between_equals_only_a_higher_priority_displaces() {
    for (woken, displaces) in some([(11, true), (10, false), (9, false)]) {
        for amount in [1000, 0] {
            check(&scene(&[woken, 10]), |os| {
                os.begin(&[(1, amount), (2, amount)], &[(1, Some(1)), (2, Some(2))]);
                if os.seen.current == Some(2) {
                    os.asks(wait(0));
                }
                os.is_running(1);
                os.asks(wait(1));
                if os.seen.current.is_none() {
                    os.interrupt();
                }
                os.is_running(2);
                os.asks(signal(1));
                os.is_running(if displaces { 1 } else { 2 });
            });
        }
    }
}

/// When a period begins, a Thread that is covered again displaces the Running one at once, and
/// that one keeps the rest of its turn.
#[test]
fn a_new_period_displaces_at_once() {
    check(&scene(&[10, 20, 20]), |os| {
        os.begin(&[(1, 45)], &[(2, None), (3, None), (1, Some(1))]);
        let expected = [
            (Some(1), 45 * PART),
            (Some(2), TURN),
            (Some(3), TURN),
            (Some(2), TURN),
            (Some(3), TURN),
            (Some(2), TURN),
            (Some(3), TURN),
            (Some(2), TURN),
            (Some(3), TURN),
            (Some(2), TURN),
            // The period ends in the middle of this turn.
            (Some(3), 55 * PART),
        ];
        assert_eq!(os.runs_for(PERIOD), expected);
        let expected = [
            (Some(1), 45 * PART),
            (Some(3), 45 * PART),
            (Some(2), TURN),
            (Some(3), TURN),
        ];
        assert_eq!(os.runs_for(90 * PART + 2 * TURN), expected);
    });
}

/// A Thread whose share is used up in the middle of its turn goes to the front, with the rest
/// of the turn.
#[test]
fn the_end_of_a_share_displaces_to_the_front() {
    check(&scene(&[20, 20, 20]), |os| {
        // The queue is 3, 1, 2.
        os.begin(
            &[(1, 40), (2, 100)],
            &[(3, None), (1, Some(1)), (2, Some(2))],
        );
        let runs = os.runs_for(40 * MS);
        assert_eq!(
            runs,
            [
                (Some(1), 4 * MS),
                (Some(2), TURN),
                // The rest of its turn, before Thread 3.
                (Some(1), 6 * MS),
                (Some(3), TURN),
                (Some(2), TURN),
            ]
        );
    });
}

/// "If its turn ends at the same moment as its share, it goes to the back with a new turn."
#[test]
fn if_turn_and_share_end_together_the_thread_goes_to_the_back() {
    check(&scene(&[20, 20, 20]), |os| {
        // The queue is 3, 1, 2.
        os.begin(
            &[(1, 100), (2, 50)],
            &[(3, None), (1, Some(1)), (2, Some(2))],
        );
        let runs = os.runs_for(4 * TURN);
        assert_eq!(
            runs,
            [
                (Some(1), TURN),
                (Some(2), TURN),
                (Some(3), TURN),
                (Some(1), TURN),
            ]
        );
    });
}

/// Spare time "goes by priority, and within a priority from Thread to Thread. So a program with
/// 100 Threads gets more of it than one with a single Thread."
#[test]
fn spare_time_is_not_divided_by_share() {
    check(&scene(&[20, 20, 20, 20, 10]), |os| {
        let threads = [1, 2, 3].map(|thread| (thread, Some(1)));
        let others = [(4, Some(2)), (5, Some(3))];
        let shares = [(1, 100), (2, 100), (3, 0)];
        os.begin(&shares, &[&threads[..], &others].concat());
        os.pass(PERIOD);
        let mut ran = [0; 6];
        for (thread, time) in std::mem::take(&mut os.runs) {
            ran[thread.unwrap()] += time;
        }
        // 80 ms of spare time are 8 turns, and Thread 5 has a lower priority.
        assert_eq!(ran[1] + ran[2] + ran[3], 10 * MS + 6 * TURN);
        assert_eq!((ran[4], ran[5]), (10 * MS + 2 * TURN, 0));
    });
}

/// `yield` "ends the turn of the caller". The next covered Thread of its priority runs, and
/// then nobody else before the shares are used up.
#[test]
fn a_covered_thread_yields_only_to_covered_ones() {
    check(&scene(&[20, 20, 20, 30]), |os| {
        let threads = [(3, None), (4, None), (1, Some(1)), (2, Some(2))];
        os.begin(&[(1, 100), (2, 100)], &threads);
        for thread in [1, 2, 1, 2] {
            os.is_running(thread);
            os.asks(yield_now());
        }
        os.is_running(1);
        // Alone, it yields to itself.
        os.does(stop(2));
        os.does(yield_now());
        os.is_running(1);
    });
}

/// "It always runs one with the highest priority among those": also if a Thread changes its
/// own, or that of another one.
#[test]
fn a_priority_counts_among_covered_threads_at_once() {
    check(&scene(&[20, 10, 30]), |os| {
        let threads = [(3, None), (1, Some(1)), (2, Some(2))];
        os.begin(&[(1, 300), (2, 300)], &threads);
        os.is_running(1);
        os.does(set_priority(2, 20));
        os.asks(set_priority(1, 19));
        os.is_running(2);
        assert_eq!(os.runs_for(30 * MS), [(Some(2), 30 * MS)]);
        os.is_running(1);
    });
}
