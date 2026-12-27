//! Handlers, blocked signals and those that wait, and who is interrupted.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use unix::errno::Errno;
use unix::numbers::request;
use unix::signals::{Action, RESTART};

use crate::memory::{address, place};
use crate::program::{Answer, IN, Program, Wish, set};
use crate::world::{End, PROGRAM, until_end};

/// `SIGUSR1`.
const ONE: u64 = 10;
/// `SIGUSR2`.
const TWO: u64 = 12;
/// `SIGPIPE`.
const PIPE: u64 = 13;
/// `SIGTERM`.
const TERM: u64 = 15;
/// `SIGCONT`.
const CONTINUE: u64 = 18;
/// `SA_NODEFER`.
const NO_DEFER: u64 = 0x4000_0000;
/// `SA_RESETHAND`.
const RESET: u64 = 0x8000_0000;
/// `SA_ONSTACK`.
const ON_STACK: u64 = 0x0800_0000;

/// `raise`.
fn raise(p: &Program, signal: u64) -> Answer {
    p.kill(i64::try_from(PROGRAM).unwrap(), signal)
}

/// A blocked signal waits, once, and `sigpending` shows it.
#[test]
fn blocked_signals_wait() {
    let p = Program::new();
    p.handle(ONE, 0, || {});
    p.handle(TWO, 0, || {});
    assert_eq!(p.mask(0, &[ONE, TWO]), 0);
    assert_eq!(p.pending(), 0);
    for _ in 0..3 {
        raise(p, ONE).unwrap();
    }
    let child = p.fork().unwrap();
    child.send(PROGRAM, TWO);
    assert_eq!(p.pending(), set(&[ONE, TWO]));
    assert!(p.take_ran().is_empty());
    assert_eq!(p.mask(1, &[ONE]), set(&[ONE, TWO]));
    assert_eq!(p.take_ran(), [ONE]);
    assert_eq!(p.pending(), set(&[TWO]));
    assert_eq!(p.mask(2, &[]), set(&[TWO]));
    assert_eq!(p.take_ran(), [TWO]);
    assert_eq!(p.pending(), 0);
}

/// POSIX: before `raise` returns, the handler has run. The same goes for `kill` to oneself.
#[test]
fn raise_runs_the_handler_at_once() {
    let p = Program::new();
    p.handle(ONE, 0, || {});
    assert_eq!(raise(p, ONE), Ok(0));
    assert_eq!(p.take_ran(), [ONE]);
    assert_eq!(p.ask(request::TKILL, [PROGRAM, ONE]), Ok(0));
    assert_eq!(p.take_ran(), [ONE]);
}

/// A signal without a handler ends the program, and 17, 23 and 28 do not. An ignored one is lost,
/// also if it was blocked.
#[test]
fn signals_without_a_handler() {
    for signal in [1, 2, 3, 6, 9, 11, PIPE, 14, TERM, 34, 64] {
        let p = Program::new();
        assert_eq!(until_end(|| raise(p, signal)), End::Ended, "{signal}");
        p.finish();
    }
    let p = Program::new();
    for signal in [17, CONTINUE, 23, 28] {
        assert_eq!(raise(p, signal), Ok(0), "{signal}");
        p.mask(0, &[]);
    }
    p.action(TERM, 1, 0, 0).unwrap();
    raise(p, TERM).unwrap();
    p.handle(TWO, 0, || {});
    p.mask(0, &[TWO, TERM]);
    raise(p, TWO).unwrap();
    // POSIX: setting it to be ignored throws away what waits.
    p.action(TWO, 1, 0, 0).unwrap();
    p.handle(TWO, 0, || {});
    p.mask(2, &[]);
    assert!(p.take_ran().is_empty());
}

/// A blocked signal without a handler ends the program when it is let through.
#[test]
fn a_blocked_signal_ends_the_program_later() {
    let p = Program::new();
    p.mask(0, &[TERM]);
    raise(p, TERM).unwrap();
    assert_eq!(p.pending(), set(&[TERM]));
    assert_eq!(until_end(|| p.mask(1, &[TERM])), End::Ended);
}

/// While a handler runs, its signal is blocked, and what `sa_mask` names. Then all is as before.
#[test]
fn a_handler_blocks_its_signal() {
    for (flags, blocked) in [(0, set(&[3, ONE, TWO])), (NO_DEFER, set(&[3, TWO]))] {
        let p = Program::new();
        p.mask(0, &[3]);
        let seen = Rc::new(Cell::new(0));
        let result = seen.clone();
        let handler = p.handler(move |_| result.set(p.mask(0, &[])));
        p.action(ONE, handler, flags, set(&[TWO])).unwrap();
        raise(p, ONE).unwrap();
        assert_eq!(seen.get(), blocked);
        assert_eq!(p.mask(0, &[]), set(&[3]));
        p.finish();
    }
}

/// A signal that comes in a handler runs in it if it is not blocked, and otherwise directly after.
#[test]
fn handlers_inside_of_handlers() {
    for (mask, expected) in [(0, "(1 (2) 1)"), (set(&[TWO]), "(1 1) (2)")] {
        let p = Program::new();
        let text = Rc::new(RefCell::new(String::new()));
        let write = |bytes: &'static str| {
            let text = text.clone();
            move || text.borrow_mut().push_str(bytes)
        };
        let (begin, end) = (write("(1 "), write("1) "));
        let handler = p.handler(move |_| {
            begin();
            raise(p, TWO).unwrap();
            end();
        });
        p.action(ONE, handler, 0, mask).unwrap();
        p.handle(TWO, 0, write("(2) "));
        raise(p, ONE).unwrap();
        assert_eq!(text.borrow().trim(), expected);
        p.finish();
    }
}

/// `SA_RESETHAND` handles one signal, and the next one ends the program.
#[test]
fn a_handler_for_one_time() {
    let p = Program::new();
    p.handle(ONE, RESET, || {});
    raise(p, ONE).unwrap();
    assert_eq!(p.take_ran(), [ONE]);
    let mut old = Action::default();
    let to = place(&mut old);
    assert_eq!(p.ask(request::RT_SIGACTION, [ONE, 0, to, 8]), Ok(0));
    assert_eq!(old.handler, 0);
    assert_eq!(until_end(|| raise(p, ONE)), End::Ended);
}

/// `sigaction` returns what was set before, and 9 and 19 cannot be handled or blocked.
#[test]
fn settings_for_signals() {
    let p = Program::new();
    let action = Action {
        handler: p.handler(|_| {}),
        flags: RESTART,
        restorer: 0,
        mask: set(&[TWO]),
    };
    let mut old = Action::default();
    let (from, to) = (address(&action), place(&mut old));
    assert_eq!(p.ask(request::RT_SIGACTION, [ONE, from, to, 8]), Ok(0));
    assert_eq!(old, Action::default());
    let to = place(&mut old);
    assert_eq!(p.ask(request::RT_SIGACTION, [ONE, 0, to, 8]), Ok(0));
    assert_eq!(
        (old.handler, old.flags, old.mask),
        (action.handler, RESTART, set(&[TWO]))
    );
    for signal in [0, 9, 19, 65, u64::MAX] {
        let answer = p.ask(request::RT_SIGACTION, [signal, from, 0, 8]);
        assert_eq!(answer, Err(Errno::EINVAL), "{signal}");
    }
    let all = u64::MAX;
    assert_eq!(
        p.ask(request::RT_SIGPROCMASK, [2, address(&all), 0, 8]),
        Ok(0)
    );
    assert_eq!(p.mask(0, &[]) & set(&[9, 19]), 0);
    assert_eq!(p.mask(0, &[]) | set(&[9, 19]), all);
    assert_eq!(
        p.ask(request::RT_SIGPROCMASK, [7, address(&all), 0, 8]),
        Err(Errno::EINVAL)
    );
    // "A handler for them can be set, and never runs."
    for signal in [20, 21, 22] {
        assert_eq!(p.ask(request::RT_SIGACTION, [signal, from, 0, 8]), Ok(0));
        assert_eq!(raise(p, signal), Err(Errno::EINVAL), "{signal}");
    }
}

/// Runs a request that waits, while a signal comes. Returns the answer and how long it took.
fn interrupted(p: &'static Program, flags: u64, request: impl FnOnce() -> Answer) -> (Answer, u64) {
    p.handle(ONE, flags, || {});
    let child = p.fork().unwrap();
    p.after(20, move || child.send(PROGRAM, ONE));
    let before = p.now();
    let answer = request();
    assert_eq!(p.take_ran(), [ONE]);
    (answer, (p.now() - before) / 1_000_000)
}

/// `read`, `write`, `readv` and `wait4` end with `EINTR`, or go on with `SA_RESTART`.
#[test]
fn restart_goes_on() {
    for flags in [0, RESTART] {
        for case in 0..4 {
            let p = Program::new();
            let [from, to] = p.pipe(0).unwrap();
            let [full_from, full_to] = p.pipe(0).unwrap();
            p.write(full_to, &[0; 65_536]).unwrap();
            let (stream, full) = (p.stream(to), p.stream(full_from));
            let child = p.fork().unwrap();
            // What it waits for comes after the signal.
            p.after(50, move || {
                child.write(stream, b"abc");
                child.read(full, 9_000);
                child.exit(0);
            });
            let mut bytes = [0_u8; 9];
            let list = [[place(&mut bytes), 9]];
            let (answer, time) = interrupted(p, flags, || match case {
                0 => p.read(from, 9).map(|bytes| bytes.len() as u64),
                1 => p.write(full_to, b"abc"),
                2 => p.ask(request::READV, [from, address(&list), 1]),
                _ => {
                    // The other child of `interrupted` stays.
                    let one = i64::try_from(child.number).unwrap();
                    p.wait(one, 0).map(|_| 3)
                }
            });
            if flags == RESTART {
                assert_eq!((answer, time), (Ok(3), 50), "case {case}");
            } else {
                assert_eq!((answer, time), (Err(Errno::EINTR), 20), "case {case}");
            }
            p.finish();
        }
    }
}

/// `poll`, `select`, `nanosleep`, `pause` and `sigsuspend` always end with `EINTR`.
#[test]
fn some_requests_never_go_on() {
    for flags in [0, RESTART] {
        for case in 0..5 {
            let p = Program::new();
            let [from, _to] = p.pipe(0).unwrap();
            let none = 0_u64;
            let (answer, time) = interrupted(p, flags, || match case {
                0 => p.poll(&mut [Wish::new(from, IN)], 500),
                1 => {
                    let mut set = [0_u64; 16];
                    set[0] = 1 << from;
                    p.ask(request::SELECT, [from + 1, place(&mut set), 0, 0, 0])
                }
                2 => p.ask(request::PAUSE, []),
                3 => p.ask(request::RT_SIGSUSPEND, [address(&none), 8]),
                _ => {
                    let (answer, rest) = p.sleep(1, 0);
                    // Of a second, 980 ms are left.
                    let left = rest.seconds * 1_000 + rest.nanoseconds / 1_000_000;
                    assert!((979..=980).contains(&left), "{rest:?}");
                    answer
                }
            });
            assert_eq!((answer, time), (Err(Errno::EINTR), 20), "case {case}");
            p.finish();
        }
    }
}

/// A `write` that has already written something returns how much, and no `EINTR`.
#[test]
fn an_interrupted_write_counts() {
    let p = Program::new();
    let [_from, to] = p.pipe(0).unwrap();
    let (answer, time) = interrupted(p, 0, || p.write(to, &[0; 100_000]));
    assert_eq!((answer, time), (Ok(65_536), 20));
}

/// An ignored or blocked signal interrupts nobody.
#[test]
fn only_a_handler_interrupts() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    let stream = p.stream(to);
    p.action(ONE, 1, 0, 0).unwrap();
    p.handle(TWO, 0, || {});
    p.mask(0, &[TWO]);
    let child = p.fork().unwrap();
    p.after(5, move || child.send(PROGRAM, ONE));
    p.after(6, move || child.send(PROGRAM, TWO));
    p.after(7, move || child.send(PROGRAM, CONTINUE));
    p.after(9, move || child.write(stream, b"x"));
    assert_eq!(p.read(from, 1), Ok(b"x".to_vec()));
    assert!(p.take_ran().is_empty());
}

/// If two signals come at once, one without `SA_RESTART` is enough for `EINTR`.
#[test]
fn one_signal_of_two_interrupts() {
    for (first, second) in [(0, RESTART), (RESTART, 0)] {
        let p = Program::new();
        let [from, _to] = p.pipe(0).unwrap();
        p.handle(ONE, first, || {});
        p.handle(TWO, second, || {});
        let child = p.fork().unwrap();
        p.after(5, move || {
            child.send(PROGRAM, ONE);
            child.send(PROGRAM, TWO);
        });
        assert_eq!(p.read(from, 1), Err(Errno::EINTR));
        let mut ran = p.take_ran();
        ran.sort_unstable();
        assert_eq!(ran, [ONE, TWO]);
        p.finish();
    }
}

/// `sigsuspend` runs the handler with its own set, and puts the old one back.
#[test]
fn suspend_changes_the_set_for_a_moment() {
    let p = Program::new();
    let seen = Rc::new(Cell::new(0));
    let result = seen.clone();
    p.handle(ONE, 0, move || result.set(p.mask(0, &[])));
    p.handle(TWO, 0, || {});
    p.mask(0, &[ONE, TWO]);
    raise(p, ONE).unwrap();
    raise(p, TWO).unwrap();
    let only_two = set(&[TWO]);
    let answer = p.ask(request::RT_SIGSUSPEND, [address(&only_two), 8]);
    assert_eq!(answer, Err(Errno::EINTR));
    assert_eq!(seen.get(), set(&[ONE, TWO]));
    assert_eq!(p.take_ran(), [ONE]);
    assert_eq!(p.mask(0, &[]), set(&[ONE, TWO]));
    assert_eq!(p.pending(), set(&[TWO]));
}

/// `sigtimedwait` takes a signal without a handler, waits so long, and is interrupted by others.
#[test]
fn waiting_for_a_signal() {
    let p = Program::new();
    p.handle(ONE, 0, || {});
    p.handle(TWO, 0, || {});
    p.mask(0, &[ONE]);
    let wanted = set(&[ONE, TERM]);
    let wait = |milliseconds: i64| {
        let time = [0, milliseconds * 1_000_000];
        p.ask(
            request::RT_SIGTIMEDWAIT,
            [address(&wanted), 0, address(&time), 8],
        )
    };
    let before = p.now();
    assert_eq!(wait(30), Err(Errno::EAGAIN));
    assert!((30..32).contains(&((p.now() - before) / 1_000_000)));
    assert_eq!(wait(0), Err(Errno::EAGAIN));
    raise(p, ONE).unwrap();
    assert_eq!(wait(0), Ok(ONE));
    assert_eq!(p.pending(), 0);
    assert!(p.take_ran().is_empty());
    let child = p.fork().unwrap();
    p.after(5, move || child.send(PROGRAM, TWO));
    assert_eq!(wait(500), Err(Errno::EINTR));
    assert_eq!(p.take_ran(), [TWO]);
}

/// POSIX: of several realtime signals, the one with the lowest number comes first.
#[test]
fn realtime_signals_come_in_order() {
    let p = Program::new();
    let signals = [64, 40, 35, 50];
    for signal in signals {
        let handler = p.handler(|_| {});
        p.action(signal, handler, 0, u64::MAX).unwrap();
    }
    p.mask(0, &signals);
    let child = p.fork().unwrap();
    for signal in signals {
        child.send(PROGRAM, signal);
    }
    p.mask(2, &[]);
    assert_eq!(p.take_ran(), [35, 40, 50, 64]);
}

/// Who can be reached with `kill`: "all programs of a session reach each other. For all others,
/// `kill` fails with `ESRCH`, and never with `EPERM`."
#[test]
fn whom_kill_reaches() {
    let p = Program::new();
    let first = p.fork().unwrap();
    let second = p.fork().unwrap();
    // The copies do not have this handler.
    p.handle(TERM, 0, || {});
    p.ask(request::SETPGID, [second.number, second.number])
        .unwrap();
    let number = |number: u64| i64::try_from(number).unwrap();
    // The signal 0 only looks.
    assert_eq!(p.kill(number(first.number), 0), Ok(0));
    for stranger in [1, 2, 99_999, -99_999] {
        assert_eq!(p.kill(stranger, 0), Err(Errno::ESRCH), "{stranger}");
        assert_eq!(p.kill(stranger, TERM), Err(Errno::ESRCH), "{stranger}");
    }
    assert_eq!(p.kill(number(first.number), 65), Err(Errno::EINVAL));
    for signal in [19, 20, 21, 22] {
        assert_eq!(
            p.kill(number(first.number), signal),
            Err(Errno::EINVAL),
            "{signal}"
        );
    }
    assert!(!p.has_ended(first.number));
    // The group of the program: it and the first one.
    assert_eq!(p.kill(0, TERM), Ok(0));
    assert_eq!(p.take_ran(), [TERM]);
    assert!(p.has_ended(first.number) && !p.has_ended(second.number));
    // "`kill(-1, …)` reaches all programs of the session, apart from the caller."
    p.action(TERM, 0, 0, 0).unwrap();
    let third = p.fork().unwrap();
    assert_eq!(p.kill(-number(second.number), 0), Ok(0));
    assert_eq!(p.kill(-1, TERM), Ok(0));
    assert!(p.has_ended(second.number) && p.has_ended(third.number));
}

/// A child that has ended still has its number until somebody fetches the result.
#[test]
fn kill_reaches_a_child_that_has_ended() {
    let p = Program::new();
    let child = p.fork().unwrap();
    child.exit(0);
    let number = i64::try_from(child.number).unwrap();
    assert_eq!(p.kill(number, 0), Ok(0));
    assert_eq!(p.kill(number, TERM), Ok(0));
    assert_eq!(p.wait(-1, 0).unwrap().unwrap().status, 0);
    assert_eq!(p.kill(number, 0), Err(Errno::ESRCH));
}

/// `sigaltstack` is "stored and used" for handlers with `SA_ONSTACK`.
#[test]
fn another_stack_for_handlers() {
    let p = Program::new();
    let stacks = Rc::new(RefCell::new(Vec::new()));
    for (signal, flags) in [(ONE, ON_STACK), (TWO, 0)] {
        let result = stacks.clone();
        let handler = p.handler(move |call| result.borrow_mut().push(call.stack));
        p.action(signal, handler, flags, 0).unwrap();
    }
    // `ss_sp`, `ss_flags` and `ss_size`.
    let new = [0x10_0000_u64, 0, 0x8000];
    let mut old = [9_u64; 3];
    let to = place(&mut old);
    assert_eq!(p.ask(request::SIGALTSTACK, [address(&new), to]), Ok(0));
    // `SS_DISABLE`.
    assert_eq!(old[1] & 0xffff_ffff, 2);
    let to = place(&mut old);
    assert_eq!(p.ask(request::SIGALTSTACK, [0, to]), Ok(0));
    assert_eq!((old[0], old[2]), (new[0], new[2]));
    raise(p, ONE).unwrap();
    raise(p, TWO).unwrap();
    let stacks = stacks.borrow();
    assert!(stacks[0].is_some_and(|stack| (new[0]..=new[0] + new[2]).contains(&stack)));
    assert_eq!(stacks[1], None);
    let small = [0x10_0000_u64, 0, 100];
    assert_eq!(
        p.ask(request::SIGALTSTACK, [address(&small), 0]),
        Err(Errno::ENOMEM)
    );
}

/// Writing where nobody can read: "`EPIPE`, after the signal `SIGPIPE`".
#[test]
fn nobody_reads() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    p.close(from).unwrap();
    p.action(PIPE, 1, 0, 0).unwrap();
    assert_eq!(p.write(to, b"x"), Err(Errno::EPIPE));
    p.handle(PIPE, 0, || {});
    assert_eq!(p.write(to, b"x"), Err(Errno::EPIPE));
    assert_eq!(p.take_ran(), [PIPE]);
    p.mask(0, &[PIPE]);
    assert_eq!(p.write(to, b"x"), Err(Errno::EPIPE));
    assert_eq!(p.pending(), set(&[PIPE]));
    p.mask(1, &[PIPE]);
    p.action(PIPE, 0, 0, 0).unwrap();
    assert_eq!(until_end(|| p.write(to, b"x")), End::Ended);
}
