//! The checks of `retype` and what it makes. See `docs/spec/syscalls.md`,
//! "retype".

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{object, small_table};
use crate::common::model::{Held, Kind, SLOT};
use crate::common::{
    Call, DEVICE, DEVICE_START, HUGE, HUGE_START, LARGE, LARGE_START, SMALL, SMALL_START, at,
    check, inside, own, retype,
};

/// The numbers of the types, and their sizes from the table in objects.md.
const TYPES: [(u64, Kind, u64, u8); 10] = [
    (0, Kind::Untyped, 9, 9),
    (1, Kind::CapTable, 8, 8),
    (2, Kind::Thread, 0, 11),
    (3, Kind::Endpoint, 0, 6),
    (4, Kind::Notification, 0, 6),
    (5, Kind::Reply, 0, 6),
    (6, Kind::PageTable, 0, 13),
    (7, Kind::Page, 0, 12),
    (8, Kind::AddressSpace, 0, 13),
    (9, Kind::DeviceSpace, 0, 13),
];

/// "`type` is a number: 0 Untyped, 1 CapTable, …". objects.md: "A new object's
/// first capability has every right", and "An Untyped made by retype starts with
/// `used` 0".
#[test]
fn each_type_number_makes_its_type_with_full_rights_and_no_badge() {
    check(|os| {
        for (kind, expected, size, bits) in TYPES {
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
            let call = Call::Retype {
                source: own(SMALL),
                kind,
                size,
                count: 1,
                target: own(10),
            };
            assert_eq!(os.finish(&call, 100), Ok(()));
            let cap = os.cap(at(10));
            assert_eq!((cap.kind, cap.address), (expected, SMALL_START));
            assert_eq!(cap.bits, bits);
            let has_rights = [Kind::Endpoint, Kind::Notification, Kind::Page].contains(&expected);
            assert_eq!(cap.rights, has_rights.then_some(Rights::ALL));
            assert_eq!((cap.badge, cap.used, cap.device), (0, 0, false));
            assert_eq!(os.cap(at(SMALL)).used, 1 << bits);
        }
    });
}

/// objects.md: Untyped sizes go from 2^6 to 2^47, CapTable sizes from 64 × 2^1
/// to 64 × 2^41. "For types with one fixed size it must be 0. For a Thread it is 11,
/// or 12", and "0 means 11".
#[test]
#[cfg_attr(miri, ignore = "it only decodes numbers, which touches no RAM")]
fn only_the_listed_sizes_are_allowed() {
    check(|os| {
        for (kind, _, _, _) in TYPES {
            for size in (0..=64).chain([256 + 12, 1 << 32, u64::MAX]) {
                let allowed = match kind {
                    0 => (6..=47).contains(&size),
                    1 => (7..=47).contains(&size),
                    2 => matches!(size, 0 | 11 | 12),
                    _ => size == 0,
                };
                // With a count of 0, no other check comes between.
                let call = Call::Retype {
                    source: own(9),
                    kind,
                    size,
                    count: 0,
                    target: own(10),
                };
                let error = if allowed {
                    Error::InvalidCount
                } else {
                    Error::InvalidSize
                };
                assert_eq!(os.finish(&call, 1), Err(error), "type {kind}, size {size}");
            }
        }
    });
}

/// Check 1 has three errors in this order: `InvalidType`, `InvalidSize`,
/// `InvalidCount`. All of them come before finding the slots.
#[test]
fn the_numbers_are_checked_first_and_in_order() {
    check(|os| {
        let mut fails = |kind, size, count| {
            let call = Call::Retype {
                source: own(0),
                kind,
                size,
                count,
                target: own(0),
            };
            os.finish(&call, 1).unwrap_err()
        };
        assert_eq!(fails(10, 99, 0), Error::InvalidType);
        assert_eq!(fails(u64::MAX, 0, 1), Error::InvalidType);
        assert_eq!(fails(1 << 32, 6, 1), Error::InvalidType);
        assert_eq!(fails(0, 5, 0), Error::InvalidSize);
        assert_eq!(fails(3, 6, 257), Error::InvalidSize);
        assert_eq!(fails(3, 0, 0), Error::InvalidCount);
        assert_eq!(fails(3, 0, 257), Error::InvalidCount);
        assert_eq!(fails(3, 0, u64::MAX), Error::InvalidCount);
        assert_eq!(fails(3, 0, 256), Error::InvalidSlot);
    });
}

/// Check 2: "`source` holds an Untyped: `EmptySlot`, `WrongKind`."
#[test]
fn the_source_must_be_an_untyped() {
    check(|os| {
        object(os, Kind::Page, 10);
        let empty = os.retype(own(9), Kind::Endpoint, 0, 1, own(11));
        assert_eq!(empty, Err(Error::EmptySlot));
        for source in [1, 10] {
            let made = os.retype(own(source), Kind::Endpoint, 0, 1, own(11));
            assert_eq!(made, Err(Error::WrongKind));
        }
    });
}

/// Check 3: "For device memory, `type` is Page or Untyped: `DeviceMemory`."
/// objects.md: what is made from device memory is device memory too.
#[test]
fn device_memory_becomes_only_pages_and_untypeds() {
    check(|os| {
        for (_, kind, size, _) in TYPES {
            let made = os.retype(own(DEVICE), kind, size, 1, own(10));
            if matches!(kind, Kind::Page | Kind::Untyped) {
                assert_eq!(made, Ok(()));
                assert!(os.cap(at(10)).device);
                assert_eq!(os.cap(at(10)).address, DEVICE_START);
                assert_eq!(os.revoke(own(DEVICE)), Ok(()));
            } else {
                assert_eq!(made, Err(Error::DeviceMemory));
            }
        }
        // It holds through a second level.
        let made = os.retype(own(DEVICE), Kind::Untyped, 13, 1, own(10));
        assert_eq!(made, Ok(()));
        let made = os.retype(own(10), Kind::Endpoint, 0, 1, own(11));
        assert_eq!(made, Err(Error::DeviceMemory));
        let made = os.retype(own(10), Kind::Page, 0, 2, own(11));
        assert_eq!(made, Ok(()));
        assert!(os.cap(at(12)).device);
    });
}

/// Check 4: "All `count` slots from `target` on are empty: `SlotInUse`."
#[test]
fn every_target_slot_must_be_empty() {
    check(|os| {
        object(os, Kind::Endpoint, 14);
        for count in 1..=4 {
            let made = os.retype(own(LARGE), Kind::Endpoint, 0, count, own(15 - count));
            assert_eq!(made, Err(Error::SlotInUse));
        }
        // The slot of the source itself is full too.
        let made = os.retype(own(LARGE), Kind::Endpoint, 0, 1, own(LARGE));
        assert_eq!(made, Err(Error::SlotInUse));
        // Nothing was made, and the Untyped was not reset.
        assert_eq!(os.cap(at(LARGE)).used, 32768);
        assert_eq!(os.children(at(LARGE)), []);
    });
}

/// "then the other checks in the order below": each pair of neighbours in the
/// list of checks fails at once here, and the earlier one is reported.
#[test]
fn the_other_checks_come_in_their_order() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        // Checks 2 and 4.
        for (source, error) in [(9, Error::EmptySlot), (10, Error::WrongKind)] {
            let made = os.retype(own(source), Kind::Endpoint, 0, 1, own(10));
            assert_eq!(made, Err(error));
        }
        // Checks 3 and 4, then 3 and 5.
        let made = os.retype(own(DEVICE), Kind::Endpoint, 0, 1, own(10));
        assert_eq!(made, Err(Error::DeviceMemory));
        let made = os.retype(own(DEVICE), Kind::CapTable, 30, 1, own(11));
        assert_eq!(made, Err(Error::DeviceMemory));
        // Checks 4 and 5: too large for the whole Untyped, and for what is free.
        let made = os.retype(own(SMALL), Kind::Untyped, 14, 1, own(10));
        assert_eq!(made, Err(Error::SlotInUse));
        let made = os.retype(own(SMALL), Kind::Untyped, 13, 1, own(10));
        assert_eq!(made, Err(Error::SlotInUse));
    });
}

/// Check 5. `count` × `size` can be as large as 2^55 and must not wrap around.
#[test]
fn objects_larger_than_the_untyped_fail_at_once() {
    check(|os| {
        let too_large = [
            (SMALL, 14, 1),
            (SMALL, 12, 3),
            (SMALL, 47, 1),
            (SMALL, 7, 65),
        ];
        for (source, size, count) in too_large {
            let call = retype(own(source), Kind::Untyped, size, count, own(2));
            assert_eq!(os.run(&call, 1), Err(Error::NotEnoughRam));
        }
        // It fails before the reset starts.
        assert_eq!(os.cap(at(SMALL)).used, 8192);

        assert_eq!(
            os.retype(own(LARGE), Kind::CapTable, 15, 1, own(10)),
            Ok(())
        );
        for (size, count) in [(47, 256), (47, 2), (46, 3), (40, 129)] {
            let call = retype(own(HUGE), Kind::Untyped, size, count, inside(10, 1));
            assert_eq!(os.run(&call, 1), Err(Error::NotEnoughRam));
        }
    });
}

/// objects.md: the largest object has 2^47 bytes.
#[test]
fn the_largest_untyped_can_be_divided() {
    check(|os| {
        let made = os.retype(own(HUGE), Kind::Untyped, 47, 1, own(10));
        assert_eq!(made, Ok(()));
        let made = os.retype(own(10), Kind::Untyped, 45, 4, own(11));
        assert_eq!(made, Ok(()));
        assert_eq!(os.cap(at(14)).address, HUGE_START + 3 * (1 << 45));
        assert_eq!(os.cap(at(10)).used, 1 << 47);
    });
}

/// "`count` is from 1 to 256."
#[test]
fn one_call_can_make_256_objects() {
    check(|os| {
        assert_eq!(
            os.retype(own(LARGE), Kind::CapTable, 15, 1, own(10)),
            Ok(())
        );
        let made = os.retype(own(DEVICE), Kind::Untyped, 6, 256, inside(10, 200));
        assert_eq!(made, Ok(()));
        let slot = |index| LARGE_START + index * SLOT;
        assert_eq!(os.held(slot(199)), Held::Empty);
        assert_eq!(os.cap(slot(200)).address, DEVICE_START);
        assert_eq!(os.cap(slot(455)).address, DEVICE_START + 255 * 64);
        assert_eq!(os.held(slot(456)), Held::Empty);
        assert_eq!(os.cap(at(DEVICE)).used, 16384);
    });
}

/// "The new capabilities are children of the Untyped, after its existing
/// children."
#[test]
fn new_capabilities_become_the_last_children() {
    check(|os| {
        object(os, Kind::Endpoint, 30);
        let made = os.retype(own(SMALL), Kind::Reply, 0, 2, own(20));
        assert_eq!(made, Ok(()));
        object(os, Kind::Notification, 10);
        assert_eq!(os.children(at(SMALL)), [30, 20, 21, 10].map(at));
    });
}

/// Containers start empty (rule 15), also where a full one has been.
#[test]
fn a_new_container_has_no_capabilities() {
    check(|os| {
        for _ in 0..2 {
            let made = os.retype(own(SMALL), Kind::CapTable, 12, 1, own(10));
            assert_eq!(made, Ok(()));
            for index in 1..=63 {
                assert_eq!(os.held(SMALL_START + index * SLOT), Held::Empty);
                let copied = os.copy(own(10), inside(10, index), Rights::ALL, 0);
                assert_eq!(copied, Ok(()));
            }
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
        object(os, Kind::Thread, 10);
        for index in 1..=3 {
            assert_eq!(os.held(SMALL_START + index * SLOT), Held::Empty);
        }
    });
}

/// "Lending free RAM" in objects.md: retype an Untyped into one of the same
/// size, and take back everything through the outer one.
#[test]
fn an_untyped_of_the_same_size_can_be_lent_and_taken_back() {
    check(|os| {
        small_table(os, 8);
        let lent = inside(8, 1);
        assert_eq!(os.retype(own(LARGE), Kind::Untyped, 15, 1, lent), Ok(()));
        let slot = SMALL_START + SLOT;
        assert_eq!(os.cap(slot).address, LARGE_START);
        assert_eq!(os.retype(lent, Kind::Page, 0, 3, inside(8, 2)), Ok(()));
        // While it is lent, the owner has nothing free.
        let made = os.retype(own(LARGE), Kind::Endpoint, 0, 1, own(10));
        assert_eq!(made, Err(Error::NotEnoughRam));

        assert_eq!(os.revoke(own(LARGE)), Ok(()));
        for index in 1..=7 {
            assert_eq!(os.held(SMALL_START + index * SLOT), Held::Empty);
        }
        assert_eq!(os.retype(own(LARGE), Kind::Page, 0, 8, own(10)), Ok(()));
    });
}

/// The design: creating the objects "costs no budget", and a new Untyped needs
/// no reset. So one run with one step is enough.
#[test]
fn a_new_untyped_can_be_used_in_one_run() {
    check(|os| {
        assert_eq!(os.retype(own(LARGE), Kind::Untyped, 14, 2, own(10)), Ok(()));
        for untyped in [10, 11] {
            let call = retype(own(untyped), Kind::Endpoint, 0, 50, own(10 * untyped - 80));
            assert_eq!(os.run(&call, 1), Ok(Progress::Done), "slot {untyped}");
            assert_eq!(os.revoke(own(untyped)), Ok(()));
        }
    });
}

/// "Long calls": other threads run between two runs, and each run makes all
/// checks again.
#[test]
fn a_retype_checks_everything_again_in_each_run() {
    check(|os| {
        let call = retype(own(LARGE), Kind::Endpoint, 0, 1, own(10));
        assert_eq!(os.run(&call, 1), Ok(Progress::Unfinished));
        object(os, Kind::Reply, 10);
        assert_eq!(os.run(&call, 1), Err(Error::SlotInUse));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.run(&call, 1), Ok(Progress::Unfinished));
        assert_eq!(os.move_cap(own(LARGE), own(11)), Ok(()));
        assert_eq!(os.run(&call, 1), Err(Error::EmptySlot));
        // The moved Untyped keeps what the runs have cleared.
        let call = retype(own(11), Kind::Endpoint, 0, 1, own(10));
        assert_eq!(os.finish(&call, 1), Ok(()));
        assert_eq!(os.cap(at(10)).address, LARGE_START);
    });
}
