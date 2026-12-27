//! Whoever waits comes back, at whatever moment the thing happens.
//!
//! A server signals a program only once. If that falls between a try and the wait, and the layer
//! looks for signals there, the signal is used up. Then nobody signals again, so the layer has to
//! try once more. Each test lets the thing happen after 0 steps of the program, then after 1, and
//! so on, until the program really waits before it. If one of these moments is bad, the program waits for
//! ever, and [the computer](crate::world::Computer) panics.

use unix::errno::Errno;
use unix::numbers::request;
use unix::signals::RESTART;

use crate::memory::address;
use crate::program::{IN, OUT, Program, Wish, set};
use crate::world::PROGRAM;

/// More steps than any request here needs.
const MOST: usize = 60;

/// Tries every moment. `prepare` returns what happens, and what the program does. That one has to
/// check its result. There have to be at least so many moments before it waits: more than 2 if it
/// asks a server, because then a step is before the request, behind it, and at the look for signals.
pub fn at_every_moment<E: FnOnce() + 'static, R: FnOnce()>(
    least: usize,
    prepare: impl Fn(&'static Program) -> (E, R),
) {
    for count in 0..MOST {
        let program = Program::new();
        let (event, request) = prepare(program);
        program.at_step(count, event);
        request();
        let was_late = program.was_late();
        program.finish();
        if was_late {
            assert!(count >= least, "only {count} moments");
            return;
        }
    }
    panic!("too many moments");
}

/// `read` from a pipe, and somebody writes.
#[test]
fn read_gets_what_is_written_at_any_moment() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        let stream = p.stream(to);
        let child = p.fork().unwrap();
        let read = move || assert_eq!(p.read(from, 10), Ok(b"hello".to_vec()));
        (move || child.write(stream, b"hello"), read)
    });
}

/// `read` from a pipe, and the last writer goes away.
#[test]
fn read_sees_the_end_at_any_moment() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        let child = p.fork().unwrap();
        p.close(to).unwrap();
        let read = move || assert_eq!(p.read(from, 10), Ok(Vec::new()));
        (move || child.exit(0), read)
    });
}

/// `write` into a full pipe, and somebody reads.
#[test]
fn write_gets_room_at_any_moment() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        let stream = p.stream(from);
        let child = p.fork().unwrap();
        assert_eq!(p.write(to, &[1; 65_536]), Ok(65_536));
        let write = move || assert_eq!(p.write(to, b"more"), Ok(4));
        let read = move || assert_eq!(child.read(stream, 8_192).unwrap().len(), 8_192);
        (read, write)
    });
}

/// `poll` with two pipes, and one of them gets something.
#[test]
fn poll_sees_a_pipe_at_any_moment() {
    at_every_moment(3, |p| {
        let [first, _] = p.pipe(0).unwrap();
        let [second, to] = p.pipe(0).unwrap();
        let stream = p.stream(to);
        let child = p.fork().unwrap();
        let poll = move || {
            let mut wishes = [Wish::new(first, IN), Wish::new(second, IN)];
            assert_eq!(p.poll(&mut wishes, -1), Ok(1));
            assert_eq!(wishes.map(|wish| wish.found), [0, IN]);
        };
        (move || child.write(stream, b"x"), poll)
    });
}

/// `poll` with a full pipe, and somebody reads.
#[test]
fn poll_sees_room_at_any_moment() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        let stream = p.stream(from);
        let child = p.fork().unwrap();
        assert_eq!(p.write(to, &[1; 65_536]), Ok(65_536));
        let poll = move || {
            let mut wishes = [Wish::new(to, OUT)];
            assert_eq!(p.poll(&mut wishes, -1), Ok(1));
            assert_eq!(wishes[0].found, OUT);
        };
        let read = move || assert_eq!(child.read(stream, 65_536).unwrap().len(), 65_536);
        (read, poll)
    });
}

/// `wait4`, and the child ends.
#[test]
fn wait_sees_a_child_at_any_moment() {
    at_every_moment(2, |p| {
        let child = p.fork().unwrap();
        let wait = move || {
            let ended = p.wait(-1, 0).unwrap().unwrap();
            assert_eq!((ended.program, ended.status), (child.number, 3 << 8));
        };
        (move || child.exit(3), wait)
    });
}

/// `read`, and a signal comes for which there is a handler without `SA_RESTART`.
#[test]
fn read_hears_a_signal_at_any_moment() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        p.handle(10, 0, || {});
        let child = p.fork().unwrap();
        let read = move || {
            // In the first moment it came before the request. Then POSIX lets `read` wait.
            let end = p.stream(to);
            p.after(1_000, move || child.write(end, b"x"));
            let answer = p.read(from, 1);
            assert!(answer == Err(Errno::EINTR) || answer == Ok(b"x".to_vec()));
            assert_eq!(p.take_ran(), [10]);
        };
        (move || child.send(PROGRAM, 10), read)
    });
}

/// `sigsuspend`, and the signal comes that it waits for. It was blocked, so it cannot be lost
/// before the request either.
#[test]
fn suspend_hears_a_signal_at_any_moment() {
    at_every_moment(1, |p| {
        p.handle(10, 0, || {});
        p.mask(0, &[10]);
        let child = p.fork().unwrap();
        let suspend = move || {
            let none = 0_u64;
            let answer = p.ask(request::RT_SIGSUSPEND, [address(&none), 8]);
            assert_eq!(answer, Err(Errno::EINTR));
            assert_eq!(p.take_ran(), [10]);
            assert_eq!(p.mask(0, &[]), set(&[10]));
        };
        (move || child.send(PROGRAM, 10), suspend)
    });
}

/// `sigtimedwait`, and the signal comes.
#[test]
fn sigwait_hears_a_signal_at_any_moment() {
    at_every_moment(1, |p| {
        p.mask(0, &[10]);
        let child = p.fork().unwrap();
        let wait = move || {
            let signals = set(&[10]);
            let answer = p.ask(request::RT_SIGTIMEDWAIT, [address(&signals), 0, 0, 8]);
            assert_eq!(answer, Ok(10));
        };
        (move || child.send(PROGRAM, 10), wait)
    });
}

/// `writev` with more than fits, and somebody reads all the time. Each byte arrives once.
#[test]
fn a_long_write_goes_on_after_each_wait() {
    let p = Program::new();
    let [from, to] = p.pipe(0).unwrap();
    let stream = p.stream(from);
    let child = p.fork().unwrap();
    let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    for time in 1..=30 {
        let got = got.clone();
        p.after(time, move || {
            got.borrow_mut()
                .extend(child.read(stream, 9_999).unwrap_or_default());
        });
    }
    let bytes: Vec<u8> = (0..200_000_u32)
        .map(|number| (number % 251) as u8)
        .collect();
    let parts = [
        [address(&bytes[..70_000]), 70_000],
        [0, 0],
        [address(&bytes[70_000..]), 130_000],
    ];
    assert_eq!(
        p.ask(request::WRITEV, [to, address(&parts), 3]),
        Ok(200_000)
    );
    while let Some(more) = child.read(stream, 9_999) {
        got.borrow_mut().extend(more);
    }
    assert!(*got.borrow() == bytes);
}

/// An alarm of the program itself does not use up what a server has signalled.
#[test]
fn an_alarm_loses_nothing() {
    at_every_moment(3, |p| {
        let [from, to] = p.pipe(0).unwrap();
        let stream = p.stream(to);
        p.handle(14, RESTART, || {});
        let child = p.fork().unwrap();
        // Every 2 ms, first in 1 ms.
        let times = [0_i64, 2_000, 0, 1_000];
        assert_eq!(p.ask(request::SETITIMER, [0, address(&times), 0]), Ok(0));
        let read = move || {
            p.pass(3_000_000);
            assert_eq!(p.read(from, 10), Ok(b"hello".to_vec()));
        };
        (move || child.write(stream, b"hello"), read)
    });
}
