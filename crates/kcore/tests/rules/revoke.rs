//! `revoke`. See `docs/spec/syscalls.md`, "revoke", "Long calls" and "Example:
//! taking memory back".

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{object, small_table};
use crate::common::model::{Held, Kind, SLOT};
use crate::common::{
    LARGE, LARGE_START, Os, PLENTY, ROOT, SMALL, SMALL_START, TABLE, at, check, inside, of_thread,
    own, retype, revoke, some,
};

/// Sets up the example: the server's Page in `0:50` and the shell's copy with
/// only the Read right in slot 7 of its table, which `0:8` names.
fn share_a_page(os: &mut Os) -> u64 {
    assert_eq!(os.retype(own(LARGE), Kind::CapTable, 9, 1, own(8)), Ok(()));
    object(os, Kind::Page, 50);
    let read = Rights {
        read: true,
        ..Rights::NONE
    };
    assert_eq!(os.copy(own(50), inside(8, 7), read, 0), Ok(()));
    let shell = LARGE_START + 7 * SLOT;
    assert_eq!(os.cap(at(50)).address, 0x4a_2000);
    assert_eq!(os.cap(shell).address, 0x4a_2000);
    assert_eq!(os.cap(shell).rights, Some(read));
    assert_eq!(os.children(at(90)), [at(50)]);
    assert_eq!(os.children(at(50)), [shell]);
    shell
}

/// The example, row 1: "The shell's slot 7 is empty. The server still has the
/// Page."
#[test]
fn the_example_with_revoke_of_the_page() {
    check(|os| {
        let shell = share_a_page(os);
        assert_eq!(os.revoke(own(50)), Ok(()));
        assert_eq!(os.held(shell), Held::Empty);
        assert_eq!(os.cap(at(50)).rights, Some(Rights::ALL));
    });
}

/// The example, row 2: "The shell keeps its copy, now a child of slot 90. The
/// Page lives on."
#[test]
fn the_example_with_delete_of_the_page() {
    check(|os| {
        let shell = share_a_page(os);
        assert_eq!(os.write_page(own(50), 0, b"shared"), Ok(()));
        assert_eq!(os.delete(own(50)), Ok(()));
        assert_eq!(os.children(at(90)), [shell]);
        let mut bytes = [0; 6];
        assert_eq!(os.read_page(inside(8, 7), 0, &mut bytes), Ok(()));
        assert_eq!(&bytes, b"shared");
    });
}

/// The example, row 3: "Slots 50 and 7 are empty and the Page is destroyed. The
/// RAM can be reused."
#[test]
fn the_example_with_revoke_of_the_untyped() {
    check(|os| {
        let shell = share_a_page(os);
        assert_eq!(os.revoke(own(90)), Ok(()));
        assert_eq!(os.held(shell), Held::Empty);
        assert!(os.is_empty(50));
        assert_eq!(os.retype(own(90), Kind::Page, 0, 2, own(50)), Ok(()));
    });
}

/// "deletes all descendants of a capability … The capability itself stays." Its
/// parent and siblings stay too.
#[test]
fn a_revoke_deletes_descendants_and_nothing_else() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        for (source, target) in [(10, 11), (10, 12), (12, 13), (13, 14), (10, 15)] {
            assert_eq!(os.copy(own(source), own(target), Rights::ALL, 0), Ok(()));
        }
        assert_eq!(os.revoke(own(12)), Ok(()));
        assert_eq!(os.children(at(10)), [15, 12, 11].map(at));
        assert_eq!(os.children(at(12)), []);
        // Without children there is nothing to do.
        assert_eq!(os.run(&revoke(own(12)), 1), Ok(Progress::Done));
    });
}

/// "If the slot is empty, the error is `EmptySlot`."
#[test]
fn an_empty_slot_cannot_be_revoked() {
    check(|os| {
        assert_eq!(os.run(&revoke(own(9)), 1), Err(Error::EmptySlot));
    });
}

/// "After revoking an Untyped, all its RAM can be used again." Here it holds
/// objects of every type, nested Untypeds, full containers and dying ones.
#[test]
fn after_a_revoke_all_ram_can_be_used_again() {
    check(|os| {
        for steps in some([1, 2, 5, PLENTY]) {
            let made = os.retype(own(LARGE), Kind::Untyped, 14, 2, own(10));
            assert_eq!(made, Ok(()));
            assert_eq!(os.retype(own(10), Kind::CapTable, 9, 2, own(12)), Ok(()));
            assert_eq!(os.retype(own(10), Kind::Thread, 0, 2, own(14)), Ok(()));
            assert_eq!(os.retype(own(10), Kind::PageTable, 0, 1, own(16)), Ok(()));
            assert_eq!(
                os.retype(own(11), Kind::Endpoint, 0, 5, inside(12, 2)),
                Ok(())
            );
            assert_eq!(os.copy(own(13), of_thread(14, 1), Rights::ALL, 0), Ok(()));
            assert_eq!(
                os.copy(inside(12, 2), of_thread(14, 3), Rights::ALL, 9),
                Ok(())
            );
            assert_eq!(os.move_cap(own(15), inside(13, 7)), Ok(()));
            // A dying table and a dying Thread with something in it.
            assert_eq!(os.delete(own(12)), Ok(()));
            assert_eq!(os.delete(own(14)), Ok(()));
            assert_eq!(os.dying().len(), 2);

            assert_eq!(os.finish(&revoke(own(LARGE)), steps), Ok(()));
            assert_eq!(os.children(at(LARGE)), []);
            assert_eq!(os.dying(), []);
            let whole = retype(own(LARGE), Kind::Untyped, 15, 1, own(10));
            assert_eq!(os.finish(&whole, steps), Ok(()));
            assert_eq!(os.revoke(own(LARGE)), Ok(()));
        }
    });
}

/// The design: a run "ends when it finishes a container, and returns
/// `Unfinished`", also if that was the last work.
#[test]
fn a_run_ends_when_it_finishes_a_container() {
    check(|os| {
        small_table(os, 10);
        small_table(os, 11);
        let call = revoke(own(SMALL));
        for left in [1, 0] {
            assert_eq!(os.run(&call, PLENTY), Ok(Progress::Unfinished));
            assert_eq!(os.children(at(SMALL)).len(), left);
            assert_eq!(os.dying(), []);
        }
        assert_eq!(os.run(&call, 1), Ok(Progress::Done));
    });
}

/// "Each run continues where the last one stopped": any number of steps before
/// each interrupt leads to the same state.
#[test]
fn an_interrupted_revoke_ends_in_the_same_state() {
    check(|os| {
        let mut expected = None;
        for steps in some(1..=30) {
            for then in [1, PLENTY] {
                small_table(os, 10);
                small_table(os, 11);
                object(os, Kind::Endpoint, 12);
                assert_eq!(os.copy(own(12), inside(10, 1), Rights::ALL, 3), Ok(()));
                assert_eq!(os.copy(own(11), inside(10, 5), Rights::ALL, 0), Ok(()));
                assert_eq!(os.copy(own(10), inside(11, 7), Rights::ALL, 0), Ok(()));
                let call = revoke(own(SMALL));
                if os.run(&call, steps) == Ok(Progress::Unfinished) {
                    assert_eq!(os.finish(&call, then), Ok(()));
                }
                let after = os.picture();
                assert_eq!(expected.get_or_insert(after.clone()), &after);
            }
        }
    });
}

/// "Revoke from outside": "Revoking it then destroys that table, and the
/// capability with it. The call stops with `EmptySlot`, and descendants it has
/// not reached stay."
///
/// The Untyped lies in each slot of the table once, and the first run stops after
/// every number of steps. If it stops before it reaches the Untyped, the call
/// fails because its table is gone, and `sweep` deletes the Untyped later.
#[test]
fn a_revoke_from_inside_its_own_descendant_fails() {
    check(|os| {
        for index in some(1..=7) {
            for steps in some((1..=9).chain([PLENTY])) {
                let trap = inside(10, index);
                let made = os.retype(own(SMALL), Kind::Untyped, 12, 1, own(9));
                assert_eq!(made, Ok(()));
                assert_eq!(os.retype(own(9), Kind::CapTable, 9, 1, own(10)), Ok(()));
                assert_eq!(os.retype(own(9), Kind::Reply, 0, 1, own(11)), Ok(()));
                assert_eq!(os.move_cap(own(9), trap), Ok(()));

                assert_eq!(os.finish(&revoke(trap), steps), Err(Error::EmptySlot));
                assert!(os.is_empty(10) && !os.is_empty(11));
                assert_eq!(os.sweep(PLENTY), Progress::Done);
                assert_eq!(os.children(at(SMALL)), [at(11)]);
                assert_eq!(os.revoke(own(SMALL)), Ok(()));
                assert!(os.is_empty(11));
            }
        }
    });
}

/// The same in one run, for a boot Untyped: the call itself gets as far as its
/// own capability, and the rest of the table stays for later.
#[test]
fn a_revoke_that_deletes_its_own_capability_stops_there() {
    check(|os| {
        small_table(os, 10);
        assert_eq!(os.copy(own(1), inside(10, 5), Rights::ALL, 0), Ok(()));
        assert_eq!(os.move_cap(own(SMALL), inside(10, 2)), Ok(()));
        let result = os.run(&revoke(inside(10, 2)), PLENTY);
        assert_eq!(result, Err(Error::EmptySlot));
        assert_eq!(os.held(SMALL_START + 2 * SLOT), Held::Empty);
        assert_eq!(os.cap(SMALL_START + 5 * SLOT).address, TABLE);
        assert_eq!(os.dying(), [SMALL_START]);
        assert_eq!(os.children(ROOT)[0], SMALL_START);
    });
}

/// "Long calls": "If one of them deletes the capability being revoked, the next
/// run fails with `EmptySlot`, and the remaining descendants stay."
#[test]
fn a_revoke_fails_if_its_capability_is_deleted_between_runs() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        for copy in [11, 12, 13] {
            assert_eq!(os.copy(own(10), own(copy), Rights::ALL, 0), Ok(()));
        }
        let call = revoke(own(10));
        assert_eq!(os.run(&call, 1), Ok(Progress::Unfinished));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.finish(&call, 1), Err(Error::EmptySlot));
        assert_eq!(os.children(at(SMALL)), [12, 11].map(at));
    });
}

/// "If it also puts another capability into the slot, the next run revokes that
/// one."
#[test]
fn a_revoke_continues_with_whatever_is_in_the_slot() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        object(os, Kind::Notification, 20);
        for copy in [1, 2, 3] {
            assert_eq!(os.copy(own(10), own(10 + copy), Rights::ALL, 0), Ok(()));
            assert_eq!(os.copy(own(20), own(20 + copy), Rights::ALL, 0), Ok(()));
        }
        let call = revoke(own(10));
        assert_eq!(os.run(&call, 1), Ok(Progress::Unfinished));
        assert_eq!(os.move_cap(own(10), own(15)), Ok(()));
        assert_eq!(os.move_cap(own(20), own(10)), Ok(()));
        assert_eq!(os.finish(&call, 1), Ok(()));
        assert_eq!(os.children(at(10)), []);
        assert_eq!(os.children(at(15)), [12, 11].map(at));
    });
}

/// "Another thread that holds a descendant can copy it or retype it between two
/// steps." The call deletes these new descendants too.
#[test]
fn descendants_made_between_runs_are_deleted_too() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        for copy in [11, 12, 13] {
            assert_eq!(os.copy(own(10), own(copy), Rights::ALL, 0), Ok(()));
        }
        let call = revoke(own(10));
        assert_eq!(os.run(&call, 1), Ok(Progress::Unfinished));
        assert_eq!(os.copy(own(11), own(14), Rights::ALL, 0), Ok(()));
        assert_eq!(os.copy(own(10), own(15), Rights::ALL, 0), Ok(()));
        assert_eq!(os.finish(&call, 1), Ok(()));
        assert_eq!(os.children(at(10)), []);
        assert!((11..=15).all(|slot| os.is_empty(slot)));
    });
}

/// objects.md: `revoke` empties the dying containers made from an Untyped "or of
/// one further up". A container made from other RAM is only named there, so it
/// may stay dying.
#[test]
fn a_revoke_empties_only_dying_containers_below_it() {
    check(|os| {
        small_table(os, 10);
        assert_eq!(os.retype(own(LARGE), Kind::CapTable, 9, 1, own(11)), Ok(()));
        // The only capability for the second table lies in the first one.
        assert_eq!(os.move_cap(own(11), inside(10, 1)), Ok(()));
        assert_eq!(os.revoke(own(SMALL)), Ok(()));
        assert_eq!(os.children(at(SMALL)), []);
        assert_eq!(os.dying(), [LARGE_START]);
        assert_eq!(os.children(at(LARGE)), [LARGE_START]);
        // Whoever owns that RAM finishes it.
        assert_eq!(os.revoke(own(LARGE)), Ok(()));
        assert_eq!(os.dying(), []);
    });
}
