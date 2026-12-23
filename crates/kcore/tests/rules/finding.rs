//! Finding slots. See `docs/spec/syscalls.md`, "Naming a slot".

use abi::Error;
use kcore::cap::Rights;

use super::{object, small_table};
use crate::common::model::{Kind, Place, SLOT};
use crate::common::{
    LARGE, LARGE_START, SMALL, SMALL_START, at, check, inside, of_thread, own, retype, revoke,
};

/// "`8:5` is slot 5 of the table that the caller's slot 8 names."
#[test]
fn a_slot_in_another_table_is_found_through_its_capability() {
    check(|os| {
        small_table(os, 8);
        assert_eq!(os.find(inside(8, 5)), Ok(SMALL_START + 5 * SLOT));
    });
}

/// `InvalidSlot`: "An index is past the end of its table, or `index` is 0."
/// objects.md: a CapTable of 64 × 2^n bytes holds 2^n − 1 slots.
#[test]
fn a_table_of_every_size_ends_after_its_last_slot() {
    check(|os| {
        for bits in 7..=12 {
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
            let made = os.retype(own(SMALL), Kind::CapTable, bits, 1, own(8));
            assert_eq!(made, Ok(()));
            let last = (1 << (bits - 6)) - 1;
            assert_eq!(os.find(inside(8, last)), Ok(SMALL_START + last * SLOT));
            for index in [0, last + 1, 1 << 58, u64::MAX] {
                assert_eq!(os.find(inside(8, index)), Err(Error::InvalidSlot));
            }
        }
    });
}

/// `EmptySlot`: "The slot `table` is empty." `WrongKind`: "The slot `table` holds
/// something other than a CapTable." Both come before the index is looked at.
#[test]
fn a_table_is_checked_before_the_index() {
    check(|os| {
        object(os, Kind::Thread, 10);
        object(os, Kind::Endpoint, 11);
        for index in [0, 1, 1000] {
            assert_eq!(os.find(inside(9, index)), Err(Error::EmptySlot));
            for other in [10, 11, SMALL] {
                assert_eq!(os.find(inside(other, index)), Err(Error::WrongKind));
            }
        }
    });
}

/// objects.md: a Thread holds three slots. The design has `thread_slot` for them.
#[test]
fn a_thread_has_exactly_three_slots() {
    check(|os| {
        object(os, Kind::Thread, 10);
        small_table(os, 11);
        for index in 1..=3 {
            assert_eq!(
                os.find(of_thread(10, index)),
                Ok(SMALL_START + index * SLOT)
            );
        }
        for index in [0, 4, u64::MAX] {
            assert_eq!(os.find(of_thread(10, index)), Err(Error::InvalidSlot));
        }
        assert_eq!(os.find(of_thread(12, 0)), Err(Error::EmptySlot));
        assert_eq!(os.find(of_thread(11, 0)), Err(Error::WrongKind));
    });
}

/// "For `retype`, the same goes for every slot after `target` that it needs."
#[test]
fn every_target_slot_of_a_retype_must_exist() {
    check(|os| {
        small_table(os, 8);
        let mut make = |first, count| {
            let target = inside(8, first);
            os.retype(own(LARGE), Kind::Endpoint, 0, count, target)
        };
        for (first, count) in [(0, 1), (8, 1), (7, 2), (1, 8), (0, 8), (1, 256)] {
            assert_eq!(make(first, count), Err(Error::InvalidSlot));
        }
        // The last index would wrap around to a valid one.
        assert_eq!(make(u64::MAX, 3), Err(Error::InvalidSlot));
        assert_eq!(make(1, 7), Ok(()));
    });
}

/// The same table errors apply to the targets of a retype.
#[test]
fn the_target_table_of_a_retype_must_be_a_table() {
    check(|os| {
        object(os, Kind::Thread, 10);
        for (table, error) in [(9, Error::EmptySlot), (10, Error::WrongKind)] {
            let made = os.retype(own(LARGE), Kind::Endpoint, 0, 1, inside(table, 1));
            assert_eq!(made, Err(error));
        }
    });
}

/// "errors of finding its slots in the order they are listed": `source` before
/// `target`, for every call with two slots.
#[test]
fn the_source_is_found_before_the_target() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        // Slot 9 is empty, so the source fails with `EmptySlot`.
        let (source, target) = (inside(9, 1), own(0));
        assert_eq!(
            os.copy(source, target, Rights::ALL, 0),
            Err(Error::EmptySlot)
        );
        assert_eq!(os.move_cap(source, target), Err(Error::EmptySlot));
        let made = os.retype(source, Kind::Endpoint, 0, 1, target);
        assert_eq!(made, Err(Error::EmptySlot));

        let (source, target) = (own(0), inside(9, 1));
        assert_eq!(
            os.copy(source, target, Rights::ALL, 0),
            Err(Error::InvalidSlot)
        );
        assert_eq!(os.move_cap(source, target), Err(Error::InvalidSlot));
        let made = os.retype(source, Kind::Endpoint, 0, 1, target);
        assert_eq!(made, Err(Error::InvalidSlot));
    });
}

/// "errors of finding its slots …, then the other checks": a target that does
/// not exist comes before anything about what the source holds.
#[test]
fn both_slots_are_found_before_either_is_looked_at() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        let nowhere = own(128);
        // The source is empty, an Untyped, or no Untyped.
        for source in [9, SMALL] {
            let result = os.copy(own(source), nowhere, Rights::ALL, 1);
            assert_eq!(result, Err(Error::InvalidSlot));
        }
        assert_eq!(os.move_cap(own(9), nowhere), Err(Error::InvalidSlot));
        for source in [9, 10] {
            let made = os.retype(own(source), Kind::Endpoint, 0, 1, nowhere);
            assert_eq!(made, Err(Error::InvalidSlot));
        }
    });
}

/// `delete` and `revoke` name one slot and fail in the same ways.
#[test]
fn delete_and_revoke_report_a_slot_that_is_not_found() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        let bad = [
            (own(0), Error::InvalidSlot),
            (own(128), Error::InvalidSlot),
            (inside(9, 1), Error::EmptySlot),
            (inside(10, 1), Error::WrongKind),
        ];
        for (slot, error) in bad {
            assert_eq!(os.delete(slot), Err(error));
            assert_eq!(os.revoke(slot), Err(error));
        }
    });
}

/// The design: "the caller looks the slot up again" after a run. If its table is
/// gone by then, the name leads nowhere.
#[test]
fn a_call_that_lost_its_table_fails_when_it_runs_again() {
    check(|os| {
        // The table in slot 8 holds an Untyped with two children.
        small_table(os, 8);
        let made = os.retype(own(LARGE), Kind::Untyped, 12, 1, inside(8, 1));
        assert_eq!(made, Ok(()));
        let made = os.retype(inside(8, 1), Kind::Endpoint, 0, 2, own(20));
        assert_eq!(made, Ok(()));

        let call = revoke(inside(8, 1));
        assert!(os.run(&call, 1).is_ok());
        assert_eq!(os.delete(own(8)), Ok(()));
        assert_eq!(os.finish(&call, 1), Err(Error::EmptySlot));
        // The child that the revoke had not reached is still there.
        assert!(os.is_empty(20) && !os.is_empty(21));

        // The same for a retype whose target table is gone.
        small_table(os, 8);
        let call = retype(own(LARGE), Kind::Endpoint, 0, 1, inside(8, 1));
        assert_eq!(os.delete(own(8)), Ok(()));
        assert_eq!(os.finish(&call, 1), Err(Error::EmptySlot));
    });
}

/// A table that lies in a table is reached one step at a time.
#[test]
fn tables_can_be_nested() {
    check(|os| {
        small_table(os, 8);
        let made = os.retype(own(LARGE), Kind::CapTable, 7, 1, inside(8, 7));
        assert_eq!(made, Ok(()));
        let via = SMALL_START + 7 * SLOT;
        let deep = Place::Table { via, index: 1 };
        assert_eq!(os.find(deep), Ok(LARGE_START + SLOT));
        let made = os.retype(own(LARGE), Kind::Reply, 0, 1, deep);
        assert_eq!(made, Ok(()));
        assert_eq!(os.cap(LARGE_START + SLOT).kind, Kind::Reply);
        assert_eq!(os.children(at(LARGE)), [via, LARGE_START + SLOT]);
    });
}
