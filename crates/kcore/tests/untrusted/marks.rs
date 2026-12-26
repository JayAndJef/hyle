//! Whose mark it is: who gets one, and that nothing takes it away. From "The mark" in
//! `docs/spec/untrusted-programs.md`, and from `start` and `distrust` in `syscalls.md`.
//!
//! The first program has the highest priority. So nobody else runs until it waits.

use crate::numbers::*;
use crate::os::*;

fn copy(from: u64, to: u64) -> Ask {
    Ask::new(COPY, &[from, to, 7, 0])
}

/// "A new Thread has no mark, and neither has that of the first program."
#[test]
fn nobody_is_marked_at_first() {
    check(&Scene::new(&[5]), |os| {
        os.is(0, false, false);
        os.does(&[start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, false, false);
    });
}

/// "`distrust` sets it."
#[test]
fn distrust_marks_one_thread() {
    check(&Scene::new(&[5, 5]), |os| {
        os.does(&[distrust(1), start(1), start(2)]);
        // Neither the caller nor anybody else.
        os.is(0, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.leaves_with(&wait(BELL));
        os.is(2, false, false);
    });
}

/// "If the Thread is marked already, nothing changes."
#[test]
fn a_second_time_changes_nothing() {
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1), distrust(1), start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
    });
}

/// "Nothing takes it away as long as the Thread exists."
#[test]
fn nothing_takes_it_away() {
    let everything: [&[Ask]; 9] = [
        &[start(1), stop(1)],
        &[set_registers(1)],
        &[attach(1, 1, TABLE), attach(1, 2, SPACE)],
        &[attach(1, 3, DOOR)],
        &[set_priority(1, 9)],
        &[set_share(3, 100), use_share(1, 3)],
        &[copy(thread(1), copied(1)), Ask::new(DELETE, &[thread(1)])],
        &[
            Ask::new(MOVE, &[thread(1), SPARE]),
            Ask::new(MOVE, &[SPARE, thread(1)]),
        ],
        &[copy(thread(1), copied(1)), Ask::new(REVOKE, &[thread(1)])],
    ];
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1)]);
        for change in &everything[..6] {
            os.does(change);
        }
        // It uses a share now, so it runs at once.
        os.does(&[start(1)]);
        os.is(1, true, true);
    });
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1)]);
        os.does(everything[7]);
        os.does(everything[8]);
        os.does(everything[6]);
        // Only the copy is left.
        os.does(&[Ask::new(START, &[copied(1)])]);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
    });
}

/// It has run, stopped itself, and gets new registers from a program without a mark.
#[test]
fn it_outlives_a_stop() {
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
        os.leaves_with(&stop(1));
        os.sleeps();
        os.interrupt();
        os.does(&[set_registers(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
    });
}

/// "The mark belongs to a Thread", and not to the capability with which somebody has set it.
#[test]
fn any_capability_marks_the_thread() {
    let names = [copied(1), TABLE << 32 | thread(1), TABLE << 32 | copied(1)];
    for name in some(names) {
        check(&Scene::new(&[5]), |os| {
            os.does(&[copy(thread(1), copied(1)), Ask::new(DISTRUST, &[name])]);
            os.does(&[Ask::new(DELETE, &[copied(1)]), start(1)]);
            os.leaves_with(&wait(OTHER_BELL));
            os.is(1, true, true);
        });
    }
}

/// "A Thread that is started by a marked one is marked too." And so on.
#[test]
fn start_passes_it_on() {
    check(&Scene::new(&[5, 5, 5, 5]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        for place in 1..4 {
            os.is(place, true, true);
            os.does(&[start(place + 1)]);
            // The one that starts it goes on, and nobody else has run.
            os.is(place, false, true);
            os.leaves_with(&stop(place));
        }
        os.is(4, true, true);
    });
}

/// "If the caller is marked as untrusted, the Thread is marked too." This holds for `attach` in
/// every state of the Thread.
#[test]
fn attach_passes_it_on() {
    check(&Scene::new(&[5, 5, 5]), |os| {
        // The second one is Ready when it happens, and the third one Stopped.
        os.does(&[distrust(1), start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.does(&[attach(2, 2, SPACE), attach(3, 1, TABLE)]);
        os.leaves_with(&stop(1));
        os.is(2, true, true);
        os.does(&[start(3)]);
        os.leaves_with(&stop(2));
        os.is(3, true, true);
    });
    // Without a mark, there is nothing to pass on.
    check(&Scene::new(&[5, 5]), |os| {
        os.does(&[start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.does(&[attach(2, 2, SPACE)]);
        os.leaves_with(&stop(1));
        os.is(2, false, false);
    });
}

/// The one that passes it on can be gone before the other one runs.
#[test]
fn a_passed_mark_outlives_its_giver() {
    check(&Scene::new(&[5, 4]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.does(&[start(2)]);
        os.leaves_with(&destroy(1));
        os.is(2, true, true);
    });
}

/// "For a Thread in any other state, the call does nothing." So it passes no mark on either.
#[test]
fn start_marks_only_a_stopped_thread() {
    // Ready.
    check(&Scene::new(&[5, 4]), |os| {
        os.does(&[distrust(1), start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.does(&[start(2)]);
        os.leaves_with(&stop(1));
        os.is(2, false, false);
    });
    // It waits, and somebody starts it who has started it before, too.
    for waiting in some([call(DOOR), wait(BELL), recv(DOOR, reply_of(2)), send(DOOR)]) {
        check(&Scene::new(&[5, 6]), |os| {
            os.does(&[distrust(1), start(1), start(2)]);
            os.leaves_with(&wait(OTHER_BELL));
            os.is(2, false, false);
            os.leaves_with(&waiting);
            os.is(1, true, true);
            os.does(&[start(2)]);
            // Whatever it waits for ends now, but it has run all the time without a mark.
            match waiting.0[FORMAT.number] {
                WAIT => os.interrupt(),
                RECV => assert_eq!(os.asks(&send(DOOR)), Answer::Result(0)),
                _ => os.does(&[recv(DOOR, reply_of(1))]),
            }
            if waiting.0[FORMAT.number] == CALL {
                os.does(&[reply(reply_of(1), 0)]);
            }
            if os.running() == Some(1) {
                os.leaves_with(&stop(1));
            }
            os.is(2, false, false);
        });
    }
    // Itself.
    check(&Scene::new(&[5]), |os| {
        os.does(&[start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.does(&[start(1)]);
        os.is(1, false, false);
    });
}

/// "A call that returns an error has changed nothing", so a `start` that fails marks nobody.
#[test]
fn a_start_that_fails_marks_nobody() {
    check(&Scene::new(&[5, 6]), |os| {
        os.does(&[destroy(2), make(2, 0), attach(2, 1, TABLE)]);
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.fails(&start(2), NOT_CONFIGURED);
        os.interrupt();
        os.does(&[attach(2, 2, SPACE), set_priority(2, 6), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(2, false, false);
    });
}

/// The mark goes from the one that starts to the one that is started, never back.
#[test]
fn starting_a_marked_one_marks_nobody() {
    check(&Scene::new(&[5, 4]), |os| {
        os.does(&[distrust(2), start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.does(&[start(2)]);
        os.is(1, false, false);
        os.leaves_with(&stop(1));
        os.is(2, true, true);
    });
}

/// "A new Thread has no mark", also where a marked one was before, and whatever its size.
#[test]
fn a_new_thread_at_the_same_address_has_none() {
    for size in some([0, 11, 12]) {
        check(&Scene::new(&[5]), |os| {
            os.does(&[distrust(1), start(1)]);
            os.leaves_with(&wait(BELL));
            os.is(1, true, true);
            os.interrupt();
            os.does(&[destroy(1), make(1, size)]);
            os.has_same_address(1);
            os.does(&[attach(1, 1, TABLE), attach(1, 2, SPACE), start(1)]);
            os.leaves_with(&wait(BELL));
            os.is(1, false, false);
        });
    }
}

/// The same if the old one has destroyed itself, or nobody names it any more.
#[test]
fn a_new_thread_after_a_quiet_death_has_none() {
    // In the second case, it fits only where the old one was.
    let again = [
        make(1, 12),
        attach(1, 1, TABLE),
        attach(1, 2, SPACE),
        start(1),
    ];
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.leaves_with(&destroy(1));
        os.interrupt();
        // It could not finish, because it was gone.
        os.does(&[destroy(1)]);
        os.does(&again);
        os.leaves_with(&wait(BELL));
        os.is(1, false, false);
    });
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1), Ask::new(DELETE, &[thread(1)])]);
        os.does(&again);
        os.has_same_address(1);
        os.leaves_with(&wait(BELL));
        os.is(1, false, false);
    });
}

/// A program can write what it likes into its Pages. If that becomes a Thread, it has no mark.
#[test]
fn old_bytes_are_no_mark() {
    for value in some([1, u64::MAX, 0x0101_0101_0101_0101]) {
        for scene in [Scene::new(&[5]), Scene::new(&[5]).without_protection()] {
            check(&scene, |os| {
                os.does(&[destroy(1)]);
                os.does(&[Ask::new(RETYPE, &[untyped(1), PAGE, 0, 1, SPARE])]);
                os.fill(1, value);
                os.does(&[destroy(1), make(1, 0)]);
                os.does(&[attach(1, 1, TABLE), attach(1, 2, SPACE), start(1)]);
                os.leaves_with(&wait(BELL));
                os.is(1, false, false);
            });
        }
    }
}

/// The page names two ways to get a mark. A message, an answer and a signal are none of them.
#[test]
fn messages_do_not_pass_it_on() {
    check(&Scene::new(&[5, 6]), |os| {
        os.does(&[distrust(1), start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.leaves_with(&recv(DOOR, reply_of(2)));
        os.is(1, true, true);
        // It calls the server, sends it something, and wakes it.
        os.leaves_with(&call(DOOR));
        os.is(2, false, false);
        os.leaves_with(&reply_recv(DOOR, reply_of(2), 0));
        os.is(1, true, true);
        assert_eq!(os.asks(&send(DOOR)), Answer::Result(0));
        os.is(2, false, false);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
        os.does(&[signal(BELL)]);
        os.is(2, false, false);
    });
}

/// A marked server does not mark its clients, also if it answers a fault.
#[test]
fn answers_do_not_pass_it_on() {
    check(&Scene::new(&[5, 6]).with_handler(), |os| {
        os.does(&[distrust(2), start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(2, true, true);
        os.leaves_with(&recv(DOOR, reply_of(2)));
        os.is(1, false, false);
        os.leaves_with(&call(DOOR));
        os.is(2, true, true);
        os.leaves_with(&reply_recv(FAULTS, reply_of(2), 0));
        os.is(1, false, false);
        os.faults();
        os.is(2, true, true);
        os.leaves_with(&reply_recv(FAULTS, reply_of(2), 0));
        os.is(1, false, false);
    });
}

/// A fault does not take it away, whether or not somebody hears of it.
#[test]
fn a_fault_does_not_take_it_away() {
    check(&Scene::new(&[5]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.faults();
        os.sleeps();
        os.interrupt();
        os.does(&[start(1)]);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
    });
}

/// "A mark changes nothing else: not what the program can do." So it can mark others itself.
#[test]
fn a_marked_one_can_mark() {
    check(&Scene::new(&[5, 4]), |os| {
        os.does(&[distrust(1), start(1)]);
        os.leaves_with(&wait(BELL));
        os.does(&[distrust(2)]);
        os.interrupt();
        os.does(&[start(2), stop(1)]);
        os.leaves_with(&wait(BELL));
        os.is(2, true, true);
    });
}

/// The caller goes on, with the rest of its turn and all registers but the result.
#[test]
fn the_caller_goes_on() {
    check(&Scene::new(&[5, 5, 5]), |os| {
        os.does(&[start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, false, false);
        let ask = distrust(3);
        let deadline = os.seen.deadline;
        os.does(std::slice::from_ref(&ask));
        os.is(1, false, false);
        assert_eq!(os.seen.deadline, deadline);
        for at in (0..ask.0.len()).filter(|at| *at != FORMAT.number) {
            assert_eq!(os.register(at), ask.0[at], "register {at}");
        }
    });
}
