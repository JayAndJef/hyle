//! The two examples of `processor-time.md`, with all their numbers.

use crate::numbers::*;
use crate::os::*;

/// The programs in terminal 1. Miri tries only as many as run while share 1 has time.
const MANY: usize = if cfg!(miri) { 3 } else { 100 };

/// The program of terminal 2.
const ONE: usize = MANY + 1;

/// "Terminal 1 has share 1 and terminal 2 has share 2, both with the amount 200. All tools have
/// priority 20. In terminal 1, 100 programs compute without end, and in terminal 2 only one."
fn terminals(is_first: bool, test: impl Fn(&mut Os)) {
    check(&scene(&[20; ONE]), |os| {
        let mut threads: Vec<(usize, Option<u64>)> = Vec::new();
        threads.extend((1..=MANY).map(|thread| (thread, Some(1))));
        threads.insert(if is_first { 0 } else { MANY }, (ONE, Some(2)));
        os.begin(&[(1, 200), (2, 200)], &threads);
        test(os);
    });
}

fn turns(threads: impl IntoIterator<Item = usize>) -> Runs {
    { threads.into_iter() }
        .map(|thread| (Some(thread), TURN))
        .collect()
}

/// The first table, row by row.
#[test]
fn many_programs_against_one() {
    terminals(true, |os| {
        // 0 ms: "They take turns of 10 ms. The one of terminal 2 happens to be the first."
        // 10 ms: "Two programs of terminal 1 run, one after the other."
        // 30 ms: "Share 1 is used up. Only the program of terminal 2 is covered, so it runs."
        assert_eq!(os.runs_for(40 * MS), turns([ONE, 1, 2, ONE]));
        // 40 ms: "Nobody is covered. All 101 take turns in the spare time."
        let spare: Vec<usize> = (3..=MANY).chain([1, 2, ONE]).cycle().take(6).collect();
        assert_eq!(os.runs_for(60 * MS), turns(spare));
        // 100 ms: "The next period begins." So each has 20 ms again.
        let runs = os.runs_for(40 * MS);
        let of_one = runs.iter().filter(|(thread, _)| *thread == Some(ONE));
        assert_eq!(of_one.map(|(_, time)| time).sum::<u64>(), 20 * MS);
    });
}

/// The columns "Left of share 1" and "Left of share 2", as `time_used` shows them: at 40 ms, 20
/// ms of each are used. After that, all is spare time.
#[test]
fn the_amounts_in_the_first_example() {
    terminals(true, |os| {
        // Each question takes a tick, for which the share of the current Thread pays.
        for (time, first, second) in [
            (10 * MS, 1, 10 * MS),
            (30 * MS, 20 * MS, 10 * MS + 2),
            (40 * MS, 20 * MS + 1, 20 * MS),
        ] {
            os.runs_until(time);
            assert_eq!([1, 2].map(|share| os.used(share)), [first, second]);
        }
    });
}

/// "If the program of terminal 2 is the last in the queue instead, it still gets its 20 ms,
/// from 20 to 40 ms."
#[test]
fn the_one_program_is_the_last_in_the_queue() {
    terminals(false, |os| {
        let expected = [
            (Some(1), TURN),
            (Some(2), TURN),
            (Some(ONE), 20 * MS),
            (Some(3), TURN),
        ];
        assert_eq!(os.runs_for(50 * MS), expected);
    });
}

/// "So terminal 2 has at least 20 % of the processor, however many programs compute in terminal
/// 1."
#[test]
fn terminal_2_has_a_fifth_of_each_period() {
    terminals(true, |os| {
        for _ in some(0..5) {
            let runs = os.runs_for(PERIOD);
            let of_one = runs.iter().filter(|(thread, _)| *thread == Some(ONE));
            assert!(of_one.map(|(_, time)| time).sum::<u64>() >= 20 * MS);
        }
    });
}

/// The second table: "Now a program in terminal 1 prints a line, at 50 ms. It calls the server
/// `terminal`, which has share 3 and priority 50."
#[test]
fn a_program_prints_a_line() {
    const PROGRAM: usize = 1;
    const TERMINAL: usize = 2;
    // Two more programs of terminal 1 and the one of terminal 2 compute.
    check(&scene(&[20, 50, 20, 20, 20]), |os| {
        let uses = [(TERMINAL, 3), (PROGRAM, 1), (3, 1), (4, 1), (5, 2)];
        let threads = uses.map(|(thread, share)| (thread, Some(share)));
        os.begin(&[(1, 200), (2, 200), (3, 300)], &threads);
        os.asks(recv(0, 0));
        os.is_running(PROGRAM);
        os.pass(50 * MS);
        while os.seen.current != Some(PROGRAM) {
            os.pass_to_deadline();
        }
        // "The program prepares the text: nobody. This is spare time."
        let [first, own] = used(os);
        assert!(first > 20 * MS);
        os.asks(call(0));
        // "`terminal` receives the message and draws, for 2 ms: share 3."
        os.is_running(TERMINAL);
        os.pass(2 * MS - 3);
        // This share has paid for that and for the first of the two calls. Share 1 has paid
        // for two ticks since then, for the second call and for that of the program.
        assert_eq!(used(os), [first + 2, own + 2 * MS - 1]);
        // "`terminal` answers and waits for the next message: share 3." The program is woken,
        // and "goes on: nobody".
        os.asks(reply_recv(0, 0));
        os.is_running(PROGRAM);
        let [first, own] = used(os);
        // "The next period begins."
        os.pass(PERIOD - os.now % PERIOD);
        while os.seen.current != Some(PROGRAM) {
            os.pass_to_deadline();
        }
        let own_later = used(os)[1];
        assert_eq!(own_later, own);
        assert!(used(os)[0] > first);
        // "The program prints another line, and `terminal` draws for 2 ms: share 1."
        let before = used(os);
        os.asks(call(0));
        os.is_running(TERMINAL);
        os.pass(2 * MS - 3);
        assert_eq!(used(os), [before[0] + 2 * MS, before[1]]);
        os.asks(reply_recv(0, 0));
        os.is_running(PROGRAM);
    });
}

/// Returns what shares 1 and 3 have used. The current Thread makes two calls for that.
fn used(os: &mut Os) -> [u64; 2] {
    [1, 3].map(|share| os.used(share))
}
