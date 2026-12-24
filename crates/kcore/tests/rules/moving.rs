//! `move` and `delete`. See the sections of the same names in
//! `docs/spec/syscalls.md`.

use abi::Error;
use kcore::cap::Rights;

use super::{object, small_table};
use crate::common::model::{Held, Kind, SLOT};
use crate::common::{LARGE, LARGE_START, ROOT, SMALL, SMALL_START, at, check, inside, own};

/// "Its parent, children, rights, badge and mapping stay the same. The source
/// becomes empty." It also keeps its place among its siblings, or rule 11 would
/// break. `mapping_ends` tests the mapping.
#[test]
fn a_moved_capability_keeps_its_relatives_rights_and_badge() {
    check(|os| {
        object(os, Kind::Reply, 9);
        object(os, Kind::Endpoint, 10);
        object(os, Kind::Reply, 11);
        let write = Rights {
            write: true,
            ..Rights::NONE
        };
        assert_eq!(os.copy(own(10), own(20), Rights::ALL, 0), Ok(()));
        assert_eq!(os.copy(own(10), own(21), write, 6), Ok(()));
        assert_eq!(os.copy(own(10), own(22), Rights::ALL, 0), Ok(()));
        assert_eq!(os.copy(own(21), own(30), Rights::ALL, 0), Ok(()));
        assert_eq!(os.copy(own(21), own(31), Rights::ALL, 0), Ok(()));

        let before = os.cap(at(21));
        assert_eq!(os.move_cap(own(21), own(40)), Ok(()));
        assert!(os.is_empty(21));
        assert_eq!(os.cap(at(40)), before);
        assert_eq!((before.rights, before.badge), (Some(write), 6));
        assert_eq!(os.children(at(10)), [22, 40, 20].map(at));
        assert_eq!(os.children(at(40)), [31, 30].map(at));

        assert_eq!(os.move_cap(own(10), own(41)), Ok(()));
        assert_eq!(os.children(at(SMALL)), [9, 41, 11].map(at));
        assert_eq!(os.children(at(41)), [22, 40, 20].map(at));
    });
}

/// An Untyped can be moved, though not copied. `used` goes with it.
#[test]
fn a_moved_untyped_keeps_its_children_and_used() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Reply, 0, 3, own(10)), Ok(()));
        let before = os.cap(at(SMALL));
        assert_eq!(os.move_cap(own(SMALL), own(20)), Ok(()));
        assert_eq!(os.cap(at(20)), before);
        assert_eq!(before.used, 192);
        assert_eq!(os.children(at(20)), [10, 11, 12].map(at));
        assert_eq!(os.children(ROOT)[0], at(20));
        assert_eq!(os.retype(own(20), Kind::Reply, 0, 1, own(13)), Ok(()));
        assert_eq!(os.cap(at(13)).address, SMALL_START + 192);
    });
}

/// "Checks, in order: `source` holds a capability (`EmptySlot`), `target` is
/// empty (`SlotInUse`). Moving a capability to its own slot fails with
/// `SlotInUse`."
#[test]
fn a_move_checks_the_source_then_the_target() {
    check(|os| {
        object(os, Kind::Reply, 10);
        assert_eq!(os.move_cap(own(9), own(10)), Err(Error::EmptySlot));
        assert_eq!(os.move_cap(own(9), own(9)), Err(Error::EmptySlot));
        assert_eq!(os.move_cap(own(10), own(1)), Err(Error::SlotInUse));
        assert_eq!(os.move_cap(own(10), own(10)), Err(Error::SlotInUse));
    });
}

/// "Copies of the capability keep working. Its children become children of its
/// parent, in the same place among the parent's children."
#[test]
fn deleting_hands_the_children_to_the_parent_in_place() {
    check(|os| {
        object(os, Kind::Reply, 9);
        object(os, Kind::Endpoint, 10);
        object(os, Kind::Reply, 11);
        for copy in [20, 21, 22] {
            assert_eq!(os.copy(own(10), own(copy), Rights::ALL, 0), Ok(()));
        }
        for copy in [30, 31] {
            assert_eq!(os.copy(own(21), own(copy), Rights::ALL, 0), Ok(()));
        }
        // A child with siblings on both sides, then a first and a last child.
        assert_eq!(os.delete(own(21)), Ok(()));
        assert_eq!(os.children(at(10)), [22, 31, 30, 20].map(at));
        assert_eq!(os.delete(own(22)), Ok(()));
        assert_eq!(os.delete(own(20)), Ok(()));
        assert_eq!(os.children(at(10)), [31, 30].map(at));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.children(at(SMALL)), [9, 31, 30, 11].map(at));
        assert_eq!(os.cap(at(30)).address, SMALL_START + SLOT);
        // Of two copies that are now siblings, either can go first.
        assert_eq!(os.delete(own(31)), Ok(()));
        assert_eq!(os.copy(own(30), own(31), Rights::ALL, 0), Ok(()));
        assert_eq!(os.children(at(30)), [at(31)]);
    });
}

/// "Deleting an empty slot succeeds."
#[test]
fn deleting_an_empty_slot_succeeds() {
    check(|os| {
        let before = os.picture();
        assert_eq!(os.delete(own(9)), Ok(()));
        assert_eq!(os.picture(), before);
    });
}

/// objects.md, "When an object dies": an Endpoint, Notification, Reply, Page,
/// PageTable or AddressSpace is "finished at once", so the next retype can reset.
#[test]
fn objects_without_slots_are_finished_at_once() {
    check(|os| {
        for kind in [
            Kind::Endpoint,
            Kind::Notification,
            Kind::Reply,
            Kind::Page,
            Kind::AddressSpace,
            Kind::PageTable,
        ] {
            object(os, kind, 10);
            assert_eq!(os.cap(at(10)).address, SMALL_START);
            if kind == Kind::PageTable {
                // It has only this one capability.
                assert_eq!(os.delete(own(10)), Ok(()));
                assert_eq!(os.children(at(SMALL)), []);
                assert_eq!(os.dying(), []);
                continue;
            }
            assert_eq!(os.copy(own(10), own(11), Rights::NONE, 0), Ok(()));
            // Not while a copy is left.
            assert_eq!(os.delete(own(10)), Ok(()));
            assert_eq!(os.children(at(SMALL)), [at(11)]);
            assert_eq!(os.delete(own(11)), Ok(()));
            assert_eq!(os.children(at(SMALL)), []);
            assert_eq!(os.dying(), []);
        }
    });
}

/// objects.md: a deleted Untyped "stops existing. Everything made from it stays
/// live and becomes a child of its parent."
#[test]
fn objects_outlive_the_untyped_they_were_made_from() {
    check(|os| {
        let made = os.retype(own(LARGE), Kind::Untyped, 12, 3, own(10));
        assert_eq!(made, Ok(()));
        assert_eq!(os.retype(own(11), Kind::Thread, 0, 2, own(20)), Ok(()));
        assert_eq!(os.delete(own(11)), Ok(()));
        assert_eq!(os.children(at(LARGE)), [10, 20, 21, 12].map(at));
        // The RAM of the inner one stays in use until the outer one is reset.
        assert_eq!(os.cap(at(LARGE)).used, 3 * 4096);
        assert_eq!(os.retype(own(LARGE), Kind::Page, 0, 1, own(13)), Ok(()));
        assert_eq!(os.cap(at(13)).address, LARGE_START + 3 * 4096);
        assert_eq!(os.revoke(own(LARGE)), Ok(()));
        assert!([10, 12, 13, 20, 21].iter().all(|slot| os.is_empty(*slot)));
    });
}

/// The same for a boot Untyped, whose parent is the root.
#[test]
fn deleting_a_boot_untyped_leaves_its_objects_under_the_root() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 2, own(10)), Ok(()));
        assert_eq!(os.delete(own(SMALL)), Ok(()));
        let expected = [10, 11, 1, LARGE, crate::common::DEVICE, crate::common::HUGE];
        assert_eq!(os.children(ROOT), expected.map(at));
    });
}

/// An inner Untyped has the address of the outer one, and a Page made from it
/// has it too. The glossary: these are different objects.
#[test]
fn objects_at_the_same_address_are_told_apart() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Untyped, 13, 1, own(10)), Ok(()));
        assert_eq!(os.retype(own(10), Kind::Untyped, 12, 1, own(11)), Ok(()));
        assert_eq!(os.retype(own(11), Kind::CapTable, 12, 1, own(12)), Ok(()));
        assert_eq!(os.cap(at(12)).address, SMALL_START);
        // The table has one capability, so it dies, whatever is around it.
        assert_eq!(os.delete(own(12)), Ok(()));
        assert_eq!(os.dying(), [SMALL_START]);
        assert_eq!(os.children(at(11)), [SMALL_START]);
        assert_eq!(os.delete(own(11)), Ok(()));
        assert_eq!(os.children(at(10)), [SMALL_START]);
    });
}

/// A table is an object like others, so a slot inside it can hold the only
/// capability to the table itself.
#[test]
fn a_table_can_be_moved_into_itself() {
    check(|os| {
        small_table(os, 8);
        assert_eq!(os.move_cap(own(8), inside(8, 4)), Ok(()));
        let slot = SMALL_START + 4 * SLOT;
        assert_eq!(os.cap(slot).address, SMALL_START);
        assert_eq!(os.children(at(SMALL)), [slot]);
        assert_eq!(os.held(at(8)), Held::Empty);
        assert_eq!(os.dying(), []);
    });
}
