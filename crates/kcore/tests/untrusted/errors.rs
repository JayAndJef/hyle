//! The errors of `distrust`, in the order of `docs/spec/syscalls.md`: `thread` holds a Thread
//! (`EmptySlot`, `WrongKind`), it is Stopped (`NotStopped`), and the kernel can protect others
//! from it (`NoProtection`).

use crate::numbers::*;
use crate::os::*;

/// Runs a test with protection and without.
fn check_both(scene: &Scene, test: impl Fn(&mut Os)) {
    check(scene, &test);
    check(&scene.clone().without_protection(), &test);
}

/// The errors of finding the slot, and of what is in it.
#[test]
fn the_slot_comes_first() {
    check_both(&Scene::new(&[5]), |os| {
        for (name, error) in [
            (0, INVALID_SLOT),
            (LAST + 1, INVALID_SLOT),
            ((LAST + 1) << 32 | thread(1), INVALID_SLOT),
            (TABLE << 32, INVALID_SLOT),
            (SPARE, EMPTY_SLOT),
            (SPARE << 32 | thread(1), EMPTY_SLOT),
            (TABLE << 32 | SPARE, EMPTY_SLOT),
            (thread(1) << 32 | thread(1), WRONG_KIND),
            (TABLE, WRONG_KIND),
            (SPACE, WRONG_KIND),
            (POOL, WRONG_KIND),
            (DOOR, WRONG_KIND),
            (INTERRUPTS, WRONG_KIND),
        ] {
            os.fails(&Ask::new(DISTRUST, &[name]), error);
        }
        os.is(0, false, false);
    });
}

/// "If several apply": a Thread that is not Stopped comes before the missing protection.
#[test]
fn only_a_stopped_thread_can_be_marked() {
    // Running, which is the caller, and Ready.
    check_both(&Scene::new(&[5]), |os| {
        os.fails(&distrust(0), NOT_STOPPED);
        os.does(&[start(1)]);
        os.fails(&distrust(1), NOT_STOPPED);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, false, false);
        os.fails(&distrust(1), NOT_STOPPED);
        os.is(1, false, false);
        // The first program waits.
        os.fails(&distrust(0), NOT_STOPPED);
    });
    // Every way to wait.
    for waiting in some([call(DOOR), wait(BELL), recv(DOOR, reply_of(2)), send(DOOR)]) {
        check_both(&Scene::new(&[5, 6]), |os| {
            os.does(&[start(1), start(2)]);
            os.leaves_with(&wait(OTHER_BELL));
            os.leaves_with(&waiting);
            os.is(1, false, false);
            os.fails(&distrust(2), NOT_STOPPED);
            if waiting.0[FORMAT.number] == CALL {
                // Its message has arrived, and it waits for the answer.
                os.does(&[recv(DOOR, reply_of(1))]);
                os.fails(&distrust(2), NOT_STOPPED);
            }
        });
    }
}

/// A Thread that waits because of a fault is not Stopped. The answer decides what it is then.
#[test]
fn a_fault_can_stop_a_thread() {
    for label in some([1, 0]) {
        check(&Scene::new(&[5, 6]).with_handler(), |os| {
            os.does(&[start(1), start(2)]);
            os.leaves_with(&wait(OTHER_BELL));
            os.is(2, false, false);
            os.faults();
            os.is(1, false, false);
            os.fails(&distrust(2), NOT_STOPPED);
            os.does(&[recv(FAULTS, reply_of(1))]);
            os.fails(&distrust(2), NOT_STOPPED);
            os.asks(&reply(reply_of(1), label));
            if label == 0 {
                os.is(2, false, false);
                os.leaves_with(&wait(BELL));
                os.fails(&distrust(2), NOT_STOPPED);
            } else {
                os.is(1, false, false);
                os.does(&[distrust(2), start(2)]);
                os.is(2, true, true);
            }
        });
    }
    // "If slot 3 holds no Endpoint, the Thread is Stopped, and nobody is told."
    check(&Scene::new(&[5, 6]), |os| {
        os.does(&[start(1), start(2)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.faults();
        os.is(1, false, false);
        os.does(&[distrust(2), start(2)]);
        os.is(2, true, true);
    });
}

/// "If the Thread is marked already, nothing changes." The checks come before that.
#[test]
fn a_marked_thread_must_be_stopped_too() {
    check(&Scene::new(&[5, 6]), |os| {
        os.does(&[distrust(2), start(1), start(2)]);
        os.fails(&distrust(2), NOT_STOPPED);
        os.leaves_with(&wait(OTHER_BELL));
        os.fails(&distrust(2), NOT_STOPPED);
        os.is(2, false, true);
        os.leaves_with(&wait(BELL));
        os.fails(&distrust(2), NOT_STOPPED);
    });
}

/// "Then `distrust` fails with `NoProtection`." Everything else works, and rule 33 holds: "No
/// Thread is marked if the kernel cannot protect others from it."
#[test]
fn without_protection_nobody_is_marked() {
    check(&Scene::new(&[5, 5]).without_protection(), |os| {
        os.fails(&distrust(1), NO_PROTECTION);
        os.fails(&distrust(1), NO_PROTECTION);
        os.does(&[start(1)]);
        os.leaves_with(&wait(OTHER_BELL));
        os.is(1, false, false);
        os.fails(&distrust(2), NO_PROTECTION);
        os.does(&[start(2)]);
        os.leaves_with(&stop(1));
        os.is(2, false, false);
        os.fails(&distrust(1), NO_PROTECTION);
        assert_eq!(os.cleared(), (0, 0));
    });
}
