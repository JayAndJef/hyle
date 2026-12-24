//! The registers for floating point and vectors, and the two sizes of a Thread. See
//! `docs/spec/threads.md`, "Floating point and vector registers", and rule 26 in
//! `docs/spec/invariants.md`.
//!
//! In these tests a program runs whenever the kernel chooses a Thread. It looks at its
//! registers, and then fills them with a number that no other run uses.

use kcore::cap::Rights;

use super::{make, object_in};
use crate::common::model::{Contents, Kind, Vectors};
use crate::common::{LARGE, Os, ROOMY, ROOMY_START, SPACE, at, check_spaces, own};

/// Makes a Thread of this size that can run, in the program's own slot `slot`. Returns
/// its address.
fn make_thread(os: &mut Os, source: u64, size: u64, slot: u64) -> u64 {
    assert_eq!(
        os.retype(own(source), Kind::Thread, size, 1, own(slot)),
        Ok(())
    );
    assert_eq!(os.attach(slot, 1, 1), Ok(()));
    assert_eq!(os.attach(slot, 2, SPACE), Ok(()));
    assert_eq!(os.set_priority(slot, 5), Ok(()));
    assert_eq!(os.start(slot), Ok(()));
    object_in(os, slot)
}

/// Lets the kernel choose a Thread, which must be this one, and returns what its
/// program finds and what it leaves there.
fn run(os: &mut Os, thread: u64) -> (Vectors, Contents) {
    assert_eq!(os.schedule(), Some(thread));
    (os.found.unwrap(), Contents::Mark(os.mark))
}

const fn finds(is_large: bool, contents: Contents) -> Vectors {
    Vectors { is_large, contents }
}

/// The example: "A keeps them", "It is 0", "B keeps it, and A finds its own again".
#[test]
fn each_thread_keeps_its_own_values() {
    check_spaces(|os| {
        let a = make_thread(os, ROOMY, 11, 10);
        let b = make_thread(os, ROOMY, 12, 11);
        let (found, first_of_a) = run(os, a);
        assert_eq!(found, finds(false, Contents::First));
        // A call that returns to the same Thread changes nothing.
        let (found, of_a) = run(os, a);
        assert_eq!(found, finds(false, first_of_a));
        os.yield_now();
        let (found, of_b) = run(os, b);
        assert_eq!(found, finds(true, Contents::First));
        os.yield_now();
        let (found, next_of_a) = run(os, a);
        assert_eq!(found, finds(false, of_a));
        os.yield_now();
        assert_eq!(run(os, b).0, finds(true, of_b));
        os.yield_now();
        assert_eq!(run(os, a).0, finds(false, next_of_a));
    });
}

/// Rule 26: "a new Thread never gets those of a dead one". Here it has the same
/// address, and nobody else has run in between.
#[test]
fn a_new_thread_in_the_same_place_finds_the_first_values() {
    check_spaces(|os| {
        for size in [11, 12, 12, 11] {
            let object = make_thread(os, ROOMY, size, 10);
            assert_eq!(object, ROOMY_START);
            assert_eq!(run(os, object).0, finds(size == 12, Contents::First));
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
            assert_eq!(os.schedule(), None);
            assert_eq!(os.found, None);
        }
    });
}

/// Rule 26: "values are never stored into RAM that has become something else".
#[test]
fn the_values_of_a_dead_thread_are_written_nowhere() {
    check_spaces(|os| {
        let old = make_thread(os, ROOMY, 12, 10);
        assert_eq!(run(os, old).0, finds(true, Contents::First));
        // The processor still has its values when its RAM is used again.
        assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        make(os, Kind::Page, 1, 20);
        assert_eq!(object_in(os, 20), old);
        let next = make_thread(os, LARGE, 11, 10);
        assert_eq!(run(os, next).0, finds(false, Contents::First));
        let mut bytes = [1; 4096];
        assert_eq!(os.read_page(own(20), 0, &mut bytes), Ok(()));
        assert_eq!(bytes, [0; 4096]);
    });
}

/// syscalls.md, `set_registers`: "All other registers and flags become as at the start
/// of the first program, also those for floating point".
#[test]
fn set_registers_gives_the_first_values_again() {
    check_spaces(|os| {
        for (size, slot) in [(11, 10), (12, 11)] {
            let object = make_thread(os, ROOMY, size, slot);
            let (_, own_values) = run(os, object);
            // Stopping and starting it keeps them.
            assert_eq!((os.stop(slot), os.start(slot)), (Ok(()), Ok(())));
            assert_eq!(run(os, object).0, finds(size == 12, own_values));
            assert_eq!(os.stop(slot), Ok(()));
            assert_eq!(os.set_registers(slot, 0x1000, 0, 0), Ok(()));
            assert_eq!(os.start(slot), Ok(()));
            assert_eq!(run(os, object).0, finds(size == 12, Contents::First));
            assert_eq!(os.stop(slot), Ok(()));
        }
    });
}

/// threads.md: the size "is chosen when it is made and never changes". objects.md: a
/// Thread has "2,048 or 4,096" bytes.
#[test]
fn a_thread_has_the_size_that_was_asked_for() {
    check_spaces(|os| {
        for (size, bits) in [(0, 11), (11, 11), (12, 12)] {
            let made = os.retype(own(ROOMY), Kind::Thread, size, 2, own(10));
            assert_eq!(made, Ok(()));
            let [first, second] = [10, 11].map(|slot| os.cap(at(slot)));
            assert_eq!((first.bits, second.bits), (bits, bits));
            assert_eq!(second.address - first.address, 1 << bits);
            assert_eq!(os.thread(first.address).is_large, bits == 12);
            assert_eq!(os.set_registers(10, 0x1000, 0, 0), Ok(()));
            assert_eq!(os.thread(first.address).is_large, bits == 12);
            // A dying Thread keeps its size, and so does a copy of its capability.
            assert_eq!(os.copy(own(10), own(12), Rights::NONE, 0), Ok(()));
            assert_eq!(os.cap(at(12)).bits, bits);
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
    });
}
