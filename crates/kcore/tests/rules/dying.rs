//! Dying containers and `sweep`. See `docs/spec/objects.md`, "When an object
//! dies", and `docs/design/capabilities.md`, "Deleting".

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{object, small_table};
use crate::common::model::{Held, Kind, SLOT};
use crate::common::{
    LARGE, LARGE_START, PLENTY, ROOT, SMALL, SMALL_START, TABLE, at, check, inside, of_thread, own,
    some,
};

/// "An object is live as long as at least one capability names it." The copies
/// are a child, a child of a child, and a sibling of the deleted one.
#[test]
fn a_container_dies_with_its_last_capability_only() {
    check(|os| {
        for kind in [Kind::CapTable, Kind::Thread] {
            let size = if kind == Kind::CapTable { 9 } else { 0 };
            assert_eq!(os.retype(own(SMALL), kind, size, 1, own(10)), Ok(()));
            for (source, target) in [(10, 11), (11, 12), (10, 13)] {
                assert_eq!(os.copy(own(source), own(target), Rights::ALL, 0), Ok(()));
            }
            for slot in [11, 10, 13] {
                assert_eq!(os.delete(own(slot)), Ok(()));
                assert_eq!(os.dying(), [], "after slot {slot}");
            }
            assert_eq!(os.delete(own(12)), Ok(()));
            assert_eq!(os.dying(), [SMALL_START]);
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
    });
}

/// "A dying object takes the place of its last capability in the derivation tree." The
/// design draws the same example.
#[test]
fn a_dying_container_takes_the_place_of_its_capability() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        small_table(os, 11);
        object(os, Kind::Endpoint, 12);
        assert_eq!(os.delete(own(11)), Ok(()));
        let header = SMALL_START + 512;
        assert_eq!(os.children(at(SMALL)), [at(10), header, at(12)]);
        let tree = os.tree();
        let held = tree.iter().find(|(_, slot, _)| *slot == header);
        let dying = Held::Dying {
            kind: Kind::CapTable,
            bits: 9,
        };
        assert_eq!(held.unwrap().2, dying);
        assert_eq!(os.children(header), []);
    });
}

/// "The call does not wait until a dying container is empty", and "Until its turn
/// comes, a capability in a dying container still counts."
#[test]
fn a_capability_in_a_dying_table_counts_until_its_turn() {
    check(|os| {
        small_table(os, 8);
        // The only capability for a Thread lies in slot 2 of the table.
        let thread = os.retype(own(LARGE), Kind::Thread, 0, 1, inside(8, 2));
        assert_eq!(thread, Ok(()));
        assert_eq!(os.delete(own(8)), Ok(()));
        let slot = SMALL_START + 2 * SLOT;
        assert_eq!(os.cap(slot).kind, Kind::Thread);
        assert_eq!(os.dying(), [SMALL_START]);

        // Step 1 passes slot 1, and step 2 empties slot 2.
        assert_eq!(os.sweep(1), Progress::Unfinished);
        assert_eq!(os.dying(), [SMALL_START]);
        assert_eq!(os.sweep(1), Progress::Unfinished);
        assert_eq!(os.held(slot), Held::Empty);
        assert_eq!(os.dying(), [SMALL_START, LARGE_START]);
        // The Thread has its own place in the tree. Its turn comes next, because the
        // table has had one.
        assert_eq!(os.oldest_dying(), Some(LARGE_START));
        assert_eq!(os.children(at(LARGE)), [LARGE_START]);
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert_eq!(os.dying(), []);
        assert_eq!(os.children(at(LARGE)), []);
    });
}

/// "It takes turns: each dying object gets one step, and then the next one." And the
/// design: "`sweep` is given no slots, so it continues" after it finished a
/// container.
#[test]
fn sweep_gives_every_dying_container_a_turn() {
    check(|os| {
        for slot in [10, 11, 12] {
            small_table(os, slot);
        }
        let table = |slot: u64| SMALL_START + (slot - 10) * 512;
        for slot in [11, 10, 12] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        assert_eq!(os.oldest_dying(), Some(table(11)));
        for next in [10, 12, 11, 10] {
            assert_eq!(os.sweep(1), Progress::Unfinished);
            assert_eq!(os.oldest_dying(), Some(table(next)));
        }
        // Seven empty slots each, one step for each slot. The last step finishes a
        // table. Four steps are done, and after 14 more each table has had six.
        assert_eq!(os.sweep(14), Progress::Unfinished);
        assert_eq!(os.dying().len(), 3);
        assert_eq!(os.sweep(1), Progress::Unfinished);
        assert_eq!(os.dying(), [table(10), table(12)]);
        assert_eq!(os.sweep(1), Progress::Unfinished);
        assert_eq!(os.dying(), [table(12)]);
        assert_eq!(os.sweep(100), Progress::Done);
        assert_eq!(os.oldest_dying(), None);
        assert_eq!(os.sweep(1), Progress::Done);
    });
}

/// "The container is finished when all its slots are empty." Until then its RAM
/// is in use, and afterwards it can be reset.
#[test]
fn a_finished_container_gives_its_ram_back() {
    check(|os| {
        object(os, Kind::Thread, 10);
        assert_eq!(os.copy(own(1), of_thread(10, 2), Rights::ALL, 0), Ok(()));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert_eq!(os.children(at(SMALL)), []);
        // The copy of the first table went with it.
        assert_eq!(os.children(at(1)), []);
        assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 2, own(10)), Ok(()));
    });
}

/// "Cycles": "If a CapTable holds the only capability to itself, it is live
/// although no program can reach it." Only a revoke of the Untyped helps.
#[test]
fn a_table_that_holds_itself_lives_until_its_untyped_is_revoked() {
    check(|os| {
        for steps in some([1, 2, 3, 8, PLENTY]) {
            small_table(os, 8);
            assert_eq!(os.copy(own(8), inside(8, 7), Rights::ALL, 0), Ok(()));
            assert_eq!(os.delete(own(8)), Ok(()));
            assert_eq!(os.dying(), []);
            assert_eq!(os.sweep(PLENTY), Progress::Done);
            assert_eq!(os.cap(SMALL_START + 7 * SLOT).address, SMALL_START);
            let made = os.retype(own(SMALL), Kind::Page, 0, 2, own(9));
            assert_eq!(made, Err(Error::NotEnoughRam));
            let call = crate::common::revoke(own(SMALL));
            assert_eq!(os.finish(&call, steps), Ok(()));
            assert_eq!(os.children(at(SMALL)), []);
            assert_eq!(os.dying(), []);
        }
    });
}

/// "The same goes for two tables that name each other."
#[test]
fn two_tables_that_hold_each_other_live_until_their_untyped_is_revoked() {
    check(|os| {
        for steps in some([1, 2, 3, 8, PLENTY]) {
            small_table(os, 8);
            small_table(os, 9);
            assert_eq!(os.copy(own(8), inside(9, 1), Rights::ALL, 0), Ok(()));
            assert_eq!(os.move_cap(own(9), inside(8, 1)), Ok(()));
            assert_eq!(os.delete(own(8)), Ok(()));
            assert_eq!(os.sweep(PLENTY), Progress::Done);
            assert_eq!(os.children(at(SMALL)).len(), 2);
            let call = crate::common::revoke(own(SMALL));
            assert_eq!(os.finish(&call, steps), Ok(()));
            assert_eq!(os.children(at(SMALL)), []);
        }
    });
}

/// The design: "There is no recursion: a container that dies on the way gets its
/// own place in the tree and the list."
#[test]
fn a_chain_of_tables_dies_one_after_another() {
    check(|os| {
        for slot in 10..16 {
            assert_eq!(
                os.retype(own(SMALL), Kind::CapTable, 7, 1, own(slot)),
                Ok(())
            );
        }
        for slot in (11..16).rev() {
            assert_eq!(os.move_cap(own(slot), inside(slot - 1, 1)), Ok(()));
        }
        assert_eq!(os.delete(own(10)), Ok(()));
        for link in 0..6 {
            assert_eq!(os.dying(), [SMALL_START + link * 128]);
            // Whether the last run returns `Done` is left open.
            let _ = os.sweep(1);
        }
        assert_eq!(os.dying(), []);
    });
}

/// The first table is not special: when its last capability goes, it dies under
/// the root, and the Untypeds in it go too.
#[test]
fn the_first_table_can_die() {
    check(|os| {
        assert_eq!(os.retype(own(LARGE), Kind::CapTable, 7, 1, own(10)), Ok(()));
        assert_eq!(os.delete(own(1)), Ok(()));
        assert_eq!(os.dying(), [TABLE]);
        assert!(os.children(ROOT).contains(&TABLE));
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert_eq!(os.children(ROOT), []);
    });
}
