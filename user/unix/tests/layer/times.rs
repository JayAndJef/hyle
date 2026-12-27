//! Clocks, pauses and alarms.

use unix::errno::Errno;
use unix::numbers::request;
use unix::signals::RESTART;
use unix::time::Timespec;

use crate::memory::{address, place};
use crate::program::{Program, set};
use crate::world::{End, MS, PROGRAM, START, until_end};

/// `CLOCK_REALTIME`.
const DATE: u64 = 0;
/// `CLOCK_MONOTONIC`.
const STEADY: u64 = 1;
/// `SIGALRM`.
const ALARM: u64 = 14;

/// `clock_gettime`, in billionths of a second.
fn time(p: &Program, clock: u64) -> Result<u64, Errno> {
    let mut time = Timespec::default();
    let to = place(&mut time);
    p.ask(request::CLOCK_GETTIME, [clock, to])?;
    assert!((0..1_000_000_000).contains(&time.nanoseconds));
    Ok(u64::try_from(time.seconds * 1_000_000_000 + time.nanoseconds).unwrap())
}

/// Calls a function, and returns how many thousandths of a second it took.
fn duration(p: &Program, work: impl FnOnce()) -> u64 {
    let before = p.now();
    work();
    (p.now() - before) / MS
}

/// Sets the timer `ITIMER_REAL`: first after so many thousandths of a second, and then every so
/// many. Returns what was left.
fn set_alarm(p: &Program, first: i64, interval: i64) -> [i64; 4] {
    let new = [
        interval / 1_000,
        interval % 1_000 * 1_000,
        first / 1_000,
        first % 1_000 * 1_000,
    ];
    let mut old = [-1_i64; 4];
    let to = place(&mut old);
    assert_eq!(p.ask(request::SETITIMER, [0, address(&new), to]), Ok(0));
    old
}

/// "`CLOCK_REALTIME` and `CLOCK_MONOTONIC` count at the same speed." The date is that of the chip.
#[test]
fn clocks_go_on() {
    let p = Program::new();
    let (date, steady) = (time(p, DATE).unwrap(), time(p, STEADY).unwrap());
    assert_eq!(date / 1_000_000_000, START);
    p.pass(3_600_000 * MS + 5);
    assert_eq!(time(p, DATE).unwrap() - date, 3_600_000 * MS + 5);
    assert_eq!(time(p, STEADY).unwrap() - steady, 3_600_000 * MS + 5);
    // Seconds and millionths.
    let mut now = [0_i64; 2];
    let to = place(&mut now);
    assert_eq!(p.ask(request::GETTIMEOFDAY, [to, 0]), Ok(0));
    let expected = time(p, DATE).unwrap() / 1_000;
    assert_eq!(
        u64::try_from(now[0] * 1_000_000 + now[1]).unwrap(),
        expected
    );
}

/// What cannot be asked or set.
#[test]
fn clocks_that_are_missing() {
    let p = Program::new();
    // `CLOCK_PROCESS_CPUTIME_ID` and `CLOCK_THREAD_CPUTIME_ID`, and one that nobody has.
    for clock in [2, 3, 99] {
        assert_eq!(time(p, clock), Err(Errno::EINVAL), "{clock}");
    }
    let new = [START, 0];
    assert_eq!(
        p.ask(request::CLOCK_SETTIME, [DATE, address(&new)]),
        Err(Errno::EPERM)
    );
    let mut step = Timespec::default();
    let to = place(&mut step);
    assert_eq!(p.ask(request::CLOCK_GETRES, [STEADY, to]), Ok(0));
    assert!(step.seconds == 0 && step.nanoseconds > 0);
}

/// A pause is never too short, and "exact to about 1 ms".
#[test]
fn pauses_have_the_right_length() {
    let p = Program::new();
    for milliseconds in [0, 1, 15, 999, 7_200_000] {
        let (seconds, rest) = (milliseconds / 1_000, milliseconds % 1_000 * 1_000_000);
        let took = duration(p, || assert_eq!(p.sleep(seconds, rest).0, Ok(0)));
        let least = u64::try_from(milliseconds).unwrap();
        assert!(
            (least..least + 2).contains(&took),
            "{took} instead of {least}"
        );
    }
    for (seconds, nanoseconds) in [(-1, 0), (0, -1), (0, 1_000_000_000)] {
        assert_eq!(p.sleep(seconds, nanoseconds).0, Err(Errno::EINVAL));
    }
}

/// `clock_nanosleep` with `TIMER_ABSTIME` waits until a time, and not at all if that is over.
#[test]
fn pauses_until_a_time() {
    let p = Program::new();
    for clock in [DATE, STEADY] {
        for (from_now, least) in [(40 * MS, 40), (0, 0)] {
            let end = time(p, clock).unwrap() + from_now;
            let end = [end / 1_000_000_000, end % 1_000_000_000];
            let words = [clock, 1, address(&end), 0];
            let took = duration(p, || {
                assert_eq!(p.ask(request::CLOCK_NANOSLEEP, words), Ok(0))
            });
            assert!(
                (least..least + 2).contains(&took),
                "{took} instead of {least}"
            );
        }
        let long_ago = [1_u64, 0];
        let words = [clock, 1, address(&long_ago), 0];
        assert_eq!(p.ask(request::CLOCK_NANOSLEEP, words), Ok(0));
    }
    let end = [1_u64, 0];
    assert_eq!(
        p.ask(request::CLOCK_NANOSLEEP, [2, 0, address(&end), 0]),
        Err(Errno::EINVAL)
    );
}

/// An alarm interrupts a pause, and one without a handler ends the program.
#[test]
fn an_alarm_comes_in_time() {
    let p = Program::new();
    p.handle(ALARM, RESTART, || {});
    assert_eq!(set_alarm(p, 25, 0), [0; 4]);
    let took = duration(p, || assert_eq!(p.sleep(9, 0).0, Err(Errno::EINTR)));
    assert!((25..27).contains(&took), "{took}");
    assert_eq!(p.take_ran(), [ALARM]);
    // It comes only once.
    assert_eq!(p.sleep(1, 0).0, Ok(0));
    p.action(ALARM, 0, 0, 0).unwrap();
    set_alarm(p, 25, 0);
    assert_eq!(until_end(|| p.sleep(9, 0)), End::Ended);
}

/// `setitimer` with an interval comes again and again, `getitimer` shows the rest, and 0 ends it.
#[test]
fn an_alarm_with_an_interval() {
    let p = Program::new();
    p.handle(ALARM, 0, || {});
    set_alarm(p, 10, 100);
    let ends: Vec<u64> = (0..4)
        .map(|_| {
            duration(p, || {
                assert_eq!(p.ask(request::PAUSE, []), Err(Errno::EINTR))
            })
        })
        .collect();
    assert!((10..12).contains(&ends[0]), "{ends:?}");
    assert!(
        ends[1..].iter().all(|end| (98..=102).contains(end)),
        "{ends:?}"
    );
    p.pass(30 * MS);
    let mut left = [0_i64; 4];
    let to = place(&mut left);
    assert_eq!(p.ask(request::GETITIMER, [0, to]), Ok(0));
    assert_eq!(left[..3], [0, 100_000, 0]);
    assert!((65_000..=72_000).contains(&left[3]), "{left:?}");
    assert_eq!(set_alarm(p, 0, 0)[1], 100_000);
    p.take_ran();
    assert_eq!(p.sleep(1, 0).0, Ok(0));
    assert!(p.take_ran().is_empty());
}

/// While the alarm is blocked, it waits, and comes once.
#[test]
fn a_blocked_alarm_waits() {
    let p = Program::new();
    p.handle(ALARM, 0, || {});
    p.mask(0, &[ALARM]);
    set_alarm(p, 5, 5);
    assert_eq!(p.sleep(0, 50_000_000).0, Ok(0));
    assert_eq!(p.pending(), 1 << (ALARM - 1));
    set_alarm(p, 0, 0);
    p.mask(1, &[ALARM]);
    assert_eq!(p.take_ran(), [ALARM]);
}

/// Only `ITIMER_REAL` works. "The others fail with `EINVAL`."
#[test]
fn other_timers_are_missing() {
    let p = Program::new();
    let mut time = [0_i64; 4];
    for timer in [1, 2, 3] {
        assert_eq!(
            p.ask(request::SETITIMER, [timer, address(&time), 0]),
            Err(Errno::EINVAL)
        );
        assert_eq!(
            p.ask(request::GETITIMER, [timer, place(&mut time)]),
            Err(Errno::EINVAL)
        );
    }
    let wrong = [0_i64, 0, 0, 1_000_000];
    assert_eq!(
        p.ask(request::SETITIMER, [0, address(&wrong), 0]),
        Err(Errno::EINVAL)
    );
}

/// A program that only looks at the clock still learns of signals, "in `clock_gettime`".
#[test]
fn looking_at_the_clock_runs_handlers() {
    let p = Program::new();
    p.handle(10, 0, || {});
    let child = p.fork().unwrap();
    child.send(PROGRAM, 10);
    p.pass(11 * MS);
    time(p, STEADY).unwrap();
    assert_eq!(p.take_ran(), [10]);
    p.handle(ALARM, 0, || {});
    set_alarm(p, 20, 0);
    for _ in 0..50 {
        p.pass(MS);
        time(p, STEADY).unwrap();
    }
    assert_eq!(p.take_ran(), [ALARM]);
}

/// `sigwait` without a limit gets the alarm, however long the program takes between two looks at the
/// clock. The signal comes from the layer itself, so nothing else wakes the program up.
#[test]
fn sigwait_gets_an_alarm_at_any_moment() {
    for due in 1..60 {
        let p = Program::new();
        let wanted = set(&[ALARM]);
        p.mask(0, &[ALARM]);
        p.tick.set(1_000);
        let timer = [0_i64, 0, 0, due];
        p.ask(request::SETITIMER, [0, address(&timer), 0]).unwrap();
        let words = [address(&wanted), 0, 0, 8];
        assert_eq!(p.ask(request::RT_SIGTIMEDWAIT, words), Ok(ALARM), "{due}");
        p.finish();
    }
}

/// A new clock server does not know the program yet, so the layer tells it.
#[test]
fn a_sleep_after_the_clock_has_ended() {
    let p = Program::new();
    assert_eq!(p.sleep(0, 50_000_000).0, Ok(0));
    p.end_server("clock");
    p.start_clock();
    let before = p.now();
    assert_eq!(p.sleep(0, 50_000_000).0, Ok(0));
    assert!((50..52).contains(&((p.now() - before) / MS)));
}

/// Without a clock server, a pause still ends, although nobody wakes the program up.
#[test]
fn a_sleep_without_a_clock() {
    let p = Program::new();
    assert_eq!(p.sleep(0, 5_000_000).0, Ok(0));
    p.end_server("clock");
    let before = p.now();
    assert_eq!(p.sleep(0, 50_000_000).0, Ok(0));
    assert!((50..53).contains(&((p.now() - before) / MS)));
}

/// The clock server cannot wait for more than 49 days at once.
#[test]
fn a_sleep_of_100_days() {
    const DAY: u64 = 86_400_000 * MS;
    let p = Program::new();
    let before = p.now();
    assert_eq!(p.sleep(100 * 86_400, 0).0, Ok(0));
    assert_eq!((p.now() - before) / DAY, 100);
}
