//! `fork`, and `wait` with its relatives. The copy itself is [`Other`](crate::world::Other),
//! because a test cannot run the other side of `fork`.

use std::cell::Cell;
use std::rc::Rc;

use unix::errno::Errno;
use unix::numbers::request;
use unix::signals::RESTART;

use crate::lost_signals::at_every_moment;
use crate::program::{Ended, Program, set};
use crate::world::{PROGRAM, jump, until_jump};

/// `WNOHANG`.
const NEVER_WAIT: u64 = 1;
/// `WEXITED`.
const EXITED: u64 = 4;
/// `WNOWAIT`.
const KEEP: u64 = 0x0100_0000;
/// `P_ALL`: any child.
const ALL: u64 = 0;
/// `P_PID`: one child.
const ONE: u64 = 1;
/// `P_PGID`: a child in this group.
const GROUP: u64 = 2;
/// `SIGCHLD`.
const CHILD: u64 = 17;

/// A handler for `SIGCHLD` may leave `wait4` with `longjmp`, as that of `bash` does. The result of
/// the child is still there afterwards.
#[test]
fn a_handler_that_jumps_away_loses_no_child() {
    for flags in [0, RESTART] {
        at_every_moment(2, |p| {
            p.handle(CHILD, flags, || jump());
            let child = p.fork().unwrap();
            let wait = move || {
                let expected = Ended {
                    program: child.number,
                    status: 7 << 8,
                };
                match until_jump(|| p.wait(-1, 0)) {
                    // With `siglongjmp`, the signals are blocked as before.
                    None => {
                        p.mask(1, &[CHILD]);
                        assert_eq!(p.wait(-1, 0), Ok(Some(expected)));
                    }
                    Some(answer) => assert_eq!(answer, Ok(Some(expected))),
                }
            };
            (move || child.exit(7), wait)
        });
    }
}

/// The same for `waitid`.
#[test]
fn a_handler_that_leaves_waitid_loses_no_child() {
    at_every_moment(2, |p| {
        p.handle(CHILD, 0, || jump());
        let child = p.fork().unwrap();
        let wait = move || {
            let wait = || p.wait_id(ALL, 0, EXITED);
            let info = until_jump(wait).unwrap_or_else(|| {
                p.mask(1, &[CHILD]);
                wait()
            });
            assert_eq!(u64::from(info.unwrap().program), child.number);
        };
        (move || child.exit(7), wait)
    });
}

/// A handler that comes back does not lose it either: `wait4` returns the child, or `EINTR` and the
/// child the next time.
#[test]
fn a_handler_that_comes_back_loses_no_child() {
    for flags in [0, RESTART] {
        at_every_moment(2, |p| {
            p.handle(CHILD, flags, || {});
            let child = p.fork().unwrap();
            let wait = move || {
                let mut answer = p.wait(-1, 0);
                if flags == 0 && answer == Err(Errno::EINTR) {
                    answer = p.wait(-1, 0);
                }
                assert_eq!(answer.unwrap().unwrap().program, child.number);
                // The signal comes once, at the latest now.
                p.mask(0, &[]);
                assert_eq!(p.take_ran(), [CHILD]);
                assert_eq!(p.wait(-1, 0), Err(Errno::ECHILD));
            };
            (move || child.exit(0), wait)
        });
    }
}

/// The usual handler for `SIGCHLD` fetches all children itself. The one that waits then finds none.
#[test]
fn a_handler_can_fetch_the_child() {
    at_every_moment(2, |p| {
        let fetched = Rc::new(Cell::new(0));
        let result = fetched.clone();
        p.handle(CHILD, RESTART, move || {
            while let Ok(Some(ended)) = p.wait(-1, NEVER_WAIT) {
                result.set(ended.program);
            }
        });
        let child = p.fork().unwrap();
        let wait = move || {
            let answer = p.wait(-1, 0);
            p.mask(0, &[]);
            match answer {
                Err(errno) => assert_eq!((errno, fetched.get()), (Errno::ECHILD, child.number)),
                Ok(ended) => assert_eq!((ended.unwrap().program, fetched.get()), (child.number, 0)),
            }
        };
        (move || child.exit(0), wait)
    });
}

/// "The lowest 8 bits reach the parent", and each child once.
#[test]
fn wait_returns_each_child_once_with_its_code() {
    let p = Program::new();
    let first = p.fork().unwrap();
    let second = p.fork().unwrap();
    assert_eq!(p.wait(-1, NEVER_WAIT), Ok(None));
    first.exit(0x1ff);
    second.end_by(9);
    let first = Ended {
        program: first.number,
        status: 0xff00,
    };
    let second = Ended {
        program: second.number,
        status: 9,
    };
    let found = [p.wait(-1, 0), p.wait(-1, 0)].map(|ended| ended.unwrap().unwrap());
    assert!(
        found == [first, second] || found == [second, first],
        "{found:?}"
    );
    assert_eq!(p.wait(-1, 0), Err(Errno::ECHILD));
    assert_eq!(p.wait(-1, NEVER_WAIT), Err(Errno::ECHILD));
}

/// `waitpid` for one program does not take another one.
#[test]
fn wait_for_one_program_leaves_the_others() {
    let p = Program::new();
    let first = p.fork().unwrap();
    let second = p.fork().unwrap();
    first.exit(1);
    let to_wait = i64::try_from(second.number).unwrap();
    assert_eq!(p.wait(to_wait, NEVER_WAIT), Ok(None));
    p.after(5, move || second.exit(2));
    assert_eq!(p.wait(to_wait, 0).unwrap().unwrap().status, 2 << 8);
    assert_eq!(p.wait(to_wait, 0), Err(Errno::ECHILD));
    assert_eq!(p.wait(-1, 0).unwrap().unwrap().program, first.number);
    // Neither a stranger nor the program itself is a child.
    assert_eq!(p.wait(1, 0), Err(Errno::ECHILD));
    assert_eq!(
        p.wait(i64::try_from(PROGRAM).unwrap(), 0),
        Err(Errno::ECHILD)
    );
}

/// `waitpid` with 0 or a negative number means a group.
#[test]
fn wait_for_a_group() {
    let p = Program::new();
    let here = p.fork().unwrap();
    let there = p.fork().unwrap();
    assert_eq!(p.ask(request::SETPGID, [there.number, 0]), Ok(0));
    let group = i64::try_from(there.number).unwrap();
    assert_eq!(p.ask(request::GETPGID, [there.number]), Ok(there.number));
    there.exit(1);
    assert_eq!(p.wait(0, NEVER_WAIT), Ok(None));
    assert_eq!(p.wait(-group, 0).unwrap().unwrap().program, there.number);
    here.exit(2);
    assert_eq!(p.wait(0, 0).unwrap().unwrap().program, here.number);
    assert_eq!(p.wait(0, 0), Err(Errno::ECHILD));
}

/// A group without a child of the program is `ECHILD`, also while there are children elsewhere.
#[test]
fn wait_for_a_group_without_children() {
    let p = Program::new();
    let _child = p.fork().unwrap();
    assert_eq!(p.wait(-99_999, NEVER_WAIT), Err(Errno::ECHILD));
    assert_eq!(p.wait(-99_999, 0), Err(Errno::ECHILD));
}

/// `WUNTRACED` and `WCONTINUED` "never find anything", but `wait4` takes them. Others are `EINVAL`.
#[test]
fn wait_with_options() {
    let p = Program::new();
    let child = p.fork().unwrap();
    assert_eq!(p.wait(-1, NEVER_WAIT | 2 | 8), Ok(None));
    assert_eq!(p.wait(-1, 0x40), Err(Errno::EINVAL));
    child.exit(0);
    assert_eq!(p.wait(-1, 2 | 8).unwrap().unwrap().program, child.number);
}

/// `waitid` says who has ended and how, and with `WNOWAIT` it can do that again.
#[test]
fn waitid_describes_the_child() {
    /// `CLD_EXITED`.
    const EXIT: u32 = 1;
    /// `CLD_KILLED`.
    const SIGNAL: u32 = 2;
    let p = Program::new();
    let first = p.fork().unwrap();
    let second = p.fork().unwrap();
    // Without a result, the numbers are 0.
    let nobody = p.wait_id(ALL, 0, EXITED | NEVER_WAIT).unwrap();
    assert_eq!((nobody.signal, u64::from(nobody.program)), (0, 0));
    first.exit(0x105);
    second.end_by(15);
    for options in [EXITED | KEEP, EXITED] {
        let info = p.wait_id(ONE, first.number, options).unwrap();
        assert_eq!((info.signal, info.code), (17, EXIT));
        assert_eq!((u64::from(info.program), info.user), (first.number, 1000));
        // POSIX wants the lowest 8 bits here, or all 32.
        assert_eq!(info.status & 0xff, 5);
    }
    let info = p.wait_id(GROUP, 0, EXITED).unwrap();
    assert_eq!(
        (u64::from(info.program), info.code, info.status),
        (second.number, SIGNAL, 15)
    );
    assert_eq!(p.wait_id(ALL, 0, EXITED), Err(Errno::ECHILD));
    // It has to know what for it waits.
    assert_eq!(p.wait_id(ALL, 0, 0), Err(Errno::EINVAL));
    assert_eq!(p.wait_id(9, 0, EXITED), Err(Errno::EINVAL));
}

/// Who ignores `SIGCHLD`, or wants no results with `SA_NOCLDWAIT`, gets none. `wait` waits until all
/// children have ended, and then fails with `ECHILD`.
#[test]
fn ignored_children_leave_no_result() {
    /// `SA_NOCLDWAIT`.
    const NO_RESULTS: u64 = 2;
    for (handler, flags) in [(1, 0), (0, NO_RESULTS)] {
        let p = Program::new();
        p.action(CHILD, handler, flags, 0).unwrap();
        let first = p.fork().unwrap();
        let second = p.fork().unwrap();
        assert_eq!(p.wait(-1, NEVER_WAIT), Ok(None));
        let done = Rc::new(Cell::new(false));
        let mark = done.clone();
        p.after(3, move || first.exit(1));
        p.after(6, move || {
            second.exit(1);
            mark.set(true);
        });
        assert_eq!(p.wait(-1, 0), Err(Errno::ECHILD));
        assert!(done.get());
        p.finish();
    }
}

/// `si_pid`, `si_uid` and `si_status` of `SIGCHLD` describe the child.
#[test]
fn the_signal_names_the_child() {
    let p = Program::new();
    let found = Rc::new(Cell::new((0, 0, 0)));
    let result = found.clone();
    let handler = p.handler(move |call| {
        let info = &call.info;
        result.set((info.signal, u64::from(info.program), info.user));
    });
    p.action(CHILD, handler, 4, 0).unwrap();
    let child = p.fork().unwrap();
    child.exit(3);
    p.mask(0, &[]);
    assert_eq!(found.get(), (17, child.number, 1000));
}

/// The copy has the same streams, and "all programs that got it with `fork` share the position".
#[test]
fn a_copy_shares_the_position() {
    let p = Program::new();
    p.make_file("a", b"abcdefghi");
    let file = p.open("a", 0).unwrap();
    assert_eq!(p.read(file, 3), Ok(b"abc".to_vec()));
    let child = p.fork().unwrap();
    let mut bytes = [0; 3];
    assert_eq!(
        child.stream("files", p.stream(file)).read_now(&mut bytes),
        Ok(3)
    );
    assert_eq!(&bytes, b"def");
    assert_eq!(p.read(file, 9), Ok(b"ghi".to_vec()));
}

/// Each pair of `getpid` and its relatives fits together, and a child has a number of its own.
#[test]
fn numbers_of_programs() {
    let p = Program::new();
    assert_eq!(p.ask(request::GETPID, []), Ok(PROGRAM));
    assert_eq!(p.ask(request::GETPPID, []), Ok(1));
    let child = p.fork().unwrap().number;
    assert!(child != PROGRAM);
    let group = p.ask(request::GETPGID, [0]).unwrap();
    assert_eq!(p.ask(request::GETPGID, [PROGRAM]), Ok(group));
    assert_eq!(p.ask(request::GETPGID, [child]), Ok(group));
    assert_eq!(p.ask(request::GETSID, [child]), p.ask(request::GETSID, [0]));
    assert_eq!(p.ask(request::GETPGID, [99_999]), Err(Errno::ESRCH));
    // "Nobody can begin a new" session.
    assert_eq!(p.ask(request::SETSID, []), Err(Errno::EPERM));
    // A group that is not there, and one that cannot be.
    assert!(p.ask(request::SETPGID, [child, 99_999]).is_err());
    assert_eq!(
        p.ask(request::SETPGID, [child, u64::MAX]),
        Err(Errno::EINVAL)
    );
}

/// A session has room for 64 programs. `fork` then fails with `EAGAIN`, and works again when
/// somebody has ended and was fetched.
#[test]
fn a_session_has_64_programs() {
    let p = Program::new();
    p.set_pot(16_384);
    let children: Vec<_> = (0..63).map(|_| p.fork().unwrap()).collect();
    assert_eq!(p.fork().err(), Some(Errno::EAGAIN));
    children[5].exit(0);
    assert_eq!(p.wait(-1, 0).unwrap().unwrap().program, children[5].number);
    assert!(p.fork().is_ok());
    assert_eq!(p.fork().err(), Some(Errno::EAGAIN));
}

/// `fork` fails "with `ENOMEM` if the pot has too little left", and then there is no child.
#[test]
fn a_copy_needs_memory() {
    let p = Program::new();
    p.set_pot(100);
    assert_eq!(p.fork().err(), Some(Errno::ENOMEM));
    assert_eq!(p.wait(-1, 0), Err(Errno::ECHILD));
    p.set_pot(3_000);
    assert!(p.fork().is_ok());
}

/// A blocked `SIGCHLD` waits, and `wait` does not need it.
#[test]
fn wait_works_while_the_signal_is_blocked() {
    let p = Program::new();
    p.handle(CHILD, 0, || {});
    p.mask(0, &[CHILD]);
    let child = p.fork().unwrap();
    p.after(5, move || child.exit(0));
    assert_eq!(p.wait(-1, 0).unwrap().unwrap().program, child.number);
    assert!(p.take_ran().is_empty());
    assert_eq!(p.pending(), set(&[CHILD]));
    p.mask(1, &[CHILD]);
    assert_eq!(p.take_ran(), [CHILD]);
}
