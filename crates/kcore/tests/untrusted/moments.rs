//! When the processor must forget its guesses: "A marked Thread is about to run, and another
//! Thread has run since it last did, or it has never run." Each test says by hand what the kernel
//! must answer: `is(place, forget, is_marked)`.
//!
//! The first program, at place 0, has the highest priority. It waits for [`BELL`], which the
//! interrupt signals, or for [`OTHER_BELL`], which almost nobody signals.

use crate::numbers::*;
use crate::os::*;

/// Marks the Thread at place 1, starts these, and lets the first program wait for the interrupt.
fn begin(os: &mut Os, places: &[usize]) {
    os.does(&[distrust(1)]);
    for place in places {
        os.does(&[start(*place)]);
    }
    os.leaves_with(&wait(BELL));
}

/// "Or it has never run."
#[test]
fn before_the_first_run() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        os.is(1, true, true);
    });
}

/// "If a call returns to the same program at once, the second step is left out."
#[test]
fn a_call_that_returns_at_once() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        for ask in [signal(OTHER_BELL), start(1), set_priority(1, 5)] {
            os.does(&[ask]);
            os.is(1, false, true);
        }
        // Nobody else is Ready.
        os.asks(&yield_now());
        os.is(1, false, true);
        // Also if it fails.
        os.fails(&distrust(1), NOT_STOPPED);
        os.is(1, false, true);
    });
}

/// An interrupt or the timer arrives, and the same Thread goes on.
#[test]
fn an_interrupt_that_wakes_nobody() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        os.timer();
        os.is(1, false, true);
        // Nobody else is Ready, so it gets a new turn.
        os.turn_ends();
        os.is(1, false, true);
        os.interrupt();
        // This was the first program, which waits again.
        os.is(0, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.interrupt();
        os.is(1, false, true);
    });
}

/// An interrupt wakes a better Thread. The marked one goes on later.
#[test]
fn an_interrupt_that_wakes_somebody() {
    check(&Scene::new(&[5, 6]), |os| {
        begin(os, &[1, 2]);
        os.is(2, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.does(&[signal(OTHER_BELL)]);
        os.is(2, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
    });
}

/// "It does not matter whether the processor has slept in between." Nobody else has run.
#[test]
fn sleep_alone_is_no_reason() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        os.interrupt();
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        for _ in 0..3 {
            os.leaves_with(&wait(BELL));
            os.sleeps();
            os.timer();
            os.sleeps();
            os.interrupt();
            os.is(1, false, true);
        }
    });
}

/// The same, but somebody else has run before the processor slept.
#[test]
fn sleep_hides_nobody() {
    check(&Scene::new(&[5, 4]), |os| {
        begin(os, &[1, 2]);
        os.is(1, true, true);
        os.interrupt();
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.leaves_with(&wait(BELL));
        os.is(2, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.sleeps();
        os.interrupt();
        os.is(1, true, true);
    });
}

/// Turns: each time that the other one has run, the marked one starts without old guesses. The
/// one without a mark never needs that.
#[test]
fn turns_of_two() {
    check(&Scene::new(&[5, 5]), |os| {
        begin(os, &[1, 2]);
        for _ in 0..3 {
            os.is(1, true, true);
            os.timer();
            os.is(1, false, true);
            os.turn_ends();
            os.is(2, false, false);
            os.timer();
            os.is(2, false, false);
            os.turn_ends();
        }
    });
}

/// Another marked Thread is another Thread too.
#[test]
fn turns_of_two_marked() {
    check(&Scene::new(&[5, 5]), |os| {
        os.does(&[distrust(2)]);
        begin(os, &[1, 2]);
        for _ in 0..3 {
            os.is(1, true, true);
            os.turn_ends();
            os.is(2, true, true);
            os.turn_ends();
        }
    });
}

/// A Thread that is Ready but has not run is no reason.
#[test]
fn others_must_have_run() {
    check(&Scene::new(&[5, 4, 5]), |os| {
        begin(os, &[1, 2]);
        os.is(1, true, true);
        os.does(&[start(3)]);
        os.is(1, false, true);
        os.does(&[stop(3), stop(2)]);
        os.is(1, false, true);
    });
}

/// It ran without a mark, was stopped, and has one now.
#[test]
fn a_mark_that_comes_later() {
    check(&Scene::new(&[5]), |os| {
        os.does(&[start(1)]);
        os.leaves_with(&wait(BELL));
        os.is(1, false, false);
        os.interrupt();
        os.does(&[stop(1), distrust(1), start(1)]);
        os.is(0, false, false);
        os.leaves_with(&wait(BELL));
        os.is(1, true, true);
        os.does(&[signal(OTHER_BELL)]);
        os.is(1, false, true);
    });
}

/// It was marked and stopped, and has not run when somebody starts it again.
#[test]
fn stopped_and_started() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        os.is(1, true, true);
        os.leaves_with(&stop(1));
        os.sleeps();
        os.interrupt();
        os.does(&[start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
    });
}

/// The marked one died, and a new one lies at the same address. It has never run.
#[test]
fn a_new_thread_at_the_same_address() {
    check(&Scene::new(&[5]), |os| {
        begin(os, &[1]);
        os.is(1, true, true);
        os.interrupt();
        os.does(&[destroy(1), make(1, 0), distrust(1)]);
        os.has_same_address(1);
        os.does(&[attach(1, 1, TABLE), attach(1, 2, SPACE), start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.timer();
        os.is(1, false, true);
    });
}

/// A marked Thread makes a new one where the last one that ran before it was.
#[test]
fn a_marked_maker() {
    check(&Scene::new(&[5, 6]), |os| {
        begin(os, &[1, 2]);
        os.is(2, false, false);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.does(&[destroy(2)]);
        // It has died, but it has not run again.
        os.is(1, false, true);
        os.does(&[make(2, 0), attach(2, 1, TABLE), attach(2, 2, SPACE)]);
        os.does(&[set_priority(2, 5), start(2)]);
        os.is(1, false, true);
        os.leaves_with(&stop(1));
        os.is(2, true, true);
    });
}

/// "It does not matter whether the other program still exists."
#[test]
fn the_other_one_is_dead() {
    check(&Scene::new(&[5, 4]), |os| {
        begin(os, &[1, 2]);
        os.is(1, true, true);
        os.interrupt();
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.leaves_with(&wait(BELL));
        os.is(2, false, false);
        os.leaves_with(&destroy(2));
        os.sleeps();
        os.interrupt();
        os.is(1, true, true);
    });
}

/// A long call has several runs. The kernel is entered again for each, and returns to the same
/// Thread, until an interrupt wakes another one.
#[test]
fn a_long_call() {
    check(&Scene::new(&[5, 5]), |os| {
        begin(os, &[1]);
        os.is(1, true, true);
        os.does(&[Ask::new(COPY, &[thread(2), copied(2), 7, 0])]);
        os.does(&[Ask::new(COPY, &[thread(2), SPARE, 7, 0])]);
        assert_eq!(os.asks_with(&destroy(2), 1), Answer::Again);
        os.is(1, false, true);
        assert_eq!(os.asks_with(&destroy(2), 1), Answer::Again);
        os.is(1, false, true);
        os.interrupt();
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, true, true);
        os.does(&[destroy(2)]);
        os.is(1, false, true);
    });
}

/// A marked Thread causes a fault, and the handler runs before it goes on.
#[test]
fn a_fault() {
    check(&Scene::new(&[5, 6]).with_handler(), |os| {
        begin(os, &[1, 2]);
        os.leaves_with(&recv(FAULTS, reply_of(2)));
        os.is(1, true, true);
        os.faults();
        os.is(2, false, false);
        os.leaves_with(&reply_recv(FAULTS, reply_of(2), 0));
        os.is(1, true, true);
    });
}

/// The example of the page: "program 20 is marked, and the file server is not." 20 is at place 1
/// here, and the file server at place 2.
#[test]
fn the_example() {
    check(&Scene::new(&[5, 6]), |os| {
        begin(os, &[1, 2]);
        os.leaves_with(&recv(DOOR, reply_of(2)));
        os.is(1, true, true);
        for _ in 0..3 {
            let before = os.cleared();
            // "Forgets the guesses, and handles the call."
            os.leaves_with(&call(DOOR));
            os.is(2, false, false);
            assert_eq!(os.cleared(), (before.0 + 1, before.1));
            // "The file server runs and answers: nothing. 20 goes on: forgets the guesses again.
            // Clears the buffers."
            os.leaves_with(&reply_recv(DOOR, reply_of(2), 0));
            os.is(1, true, true);
            assert_eq!(os.cleared(), (before.0 + 2, before.1 + 1));
        }
        // "If a call returns to the same program at once, the second step is left out too."
        let before = os.cleared();
        os.does(&[signal(OTHER_BELL)]);
        assert_eq!(os.cleared(), (before.0 + 1, before.1 + 1));
    });
}

/// "The same request from a program without a mark needs none of this."
#[test]
fn the_example_without_a_mark() {
    check(&Scene::new(&[5, 6]), |os| {
        os.does(&[start(1), start(2)]);
        os.leaves_with(&wait(BELL));
        os.leaves_with(&recv(DOOR, reply_of(2)));
        for _ in 0..3 {
            os.is(1, false, false);
            os.leaves_with(&call(DOOR));
            os.is(2, false, false);
            os.leaves_with(&reply_recv(DOOR, reply_of(2), 0));
        }
        assert_eq!(os.cleared(), (0, 0));
    });
}
