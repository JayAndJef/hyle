//! Where new objects go. See `docs/spec/objects.md`, "Untyped", and the table in
//! `docs/spec/syscalls.md`, "retype".

use abi::Error;

use super::object;
use crate::common::model::{Kind, SLOT};
use crate::common::{LARGE, LARGE_START, SMALL, SMALL_START, at, check, own};

/// The example in objects.md: two Pages from the 8 KiB Untyped in slot 90.
#[test]
fn the_example_with_two_pages() {
    check(|os| {
        let made = os.retype(own(90), Kind::Page, 0, 2, own(50));
        assert_eq!(made, Ok(()));
        assert_eq!(os.cap(at(90)).address, 0x4a_2000);
        assert_eq!(os.cap(at(90)).used, 8192);
        assert_eq!(os.cap(at(50)).address, 0x4a_2000);
        assert_eq!(os.cap(at(51)).address, 0x4a_3000);
        assert_eq!(os.children(at(90)), [at(50), at(51)]);

        // "Another retype of slot 90 now fails, because nothing is free."
        let made = os.retype(own(90), Kind::Endpoint, 0, 1, own(52));
        assert_eq!(made, Err(Error::NotEnoughRam));
        // "If the program revokes slot 90, slots 50 and 51 become empty."
        assert_eq!(os.revoke(own(90)), Ok(()));
        assert!(os.is_empty(50) && os.is_empty(51));
        assert_eq!(os.cap(at(90)).used, 8192);
        // "It clears the 8 KiB, lowers `used` to 0, and can use the RAM again."
        let made = os.retype(own(90), Kind::Page, 0, 2, own(50));
        assert_eq!(made, Ok(()));
        assert_eq!(os.cap(at(50)).address, 0x4a_2000);
    });
}

/// "New objects are placed at the first suitable address at or after
/// `start + used`. The `used` mark then moves to the end of the last one." And
/// "Every object starts at a multiple of its own size."
#[test]
fn objects_are_aligned_and_used_ends_at_the_last_one() {
    check(|os| {
        let steps = [
            // Kind, size, count, offset of the first object, `used` afterwards.
            (Kind::Endpoint, 0, 1, 0, 0x40),
            (Kind::CapTable, 7, 1, 0x80, 0x100),
            (Kind::Endpoint, 0, 3, 0x100, 0x1c0),
            (Kind::Thread, 0, 2, 0x800, 0x1800),
            (Kind::Reply, 0, 1, 0x1800, 0x1840),
            (Kind::Page, 0, 1, 0x2000, 0x3000),
            (Kind::Untyped, 9, 2, 0x3000, 0x3400),
            (Kind::Untyped, 14, 1, 0x4000, 0x8000),
        ];
        let mut slot = 10;
        for (kind, size, count, offset, used) in steps {
            let made = os.retype(own(LARGE), kind, size, count, own(slot));
            assert_eq!(made, Ok(()));
            for i in 0..count {
                let cap = os.cap(at(slot + i));
                assert_eq!(cap.address, LARGE_START + offset + i * cap.size());
            }
            assert_eq!(os.cap(at(LARGE)).used, used);
            slot += count;
        }
        // The last one filled the Untyped to its end.
        let made = os.retype(own(LARGE), Kind::Reply, 0, 1, own(slot));
        assert_eq!(made, Err(Error::NotEnoughRam));
    });
}

/// Objects can fit by their size, but not after they are aligned.
#[test]
fn a_gap_for_alignment_counts_as_used() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        // 8,128 bytes are free, but the first Page can only be at 0x4a3000.
        let made = os.retype(own(SMALL), Kind::Page, 0, 2, own(11));
        assert_eq!(made, Err(Error::NotEnoughRam));
        object(os, Kind::Page, 11);
        assert_eq!(os.cap(at(11)).address, SMALL_START + 0x1000);
        // The gap between the two is lost until a reset.
        let made = os.retype(own(SMALL), Kind::Endpoint, 0, 1, own(12));
        assert_eq!(made, Err(Error::NotEnoughRam));
    });
}

/// Check 5 at its limit: all of the RAM, and 64 bytes more.
#[test]
fn objects_that_fit_exactly_are_made() {
    check(|os| {
        let made = os.retype(own(SMALL), Kind::Untyped, 12, 2, own(10));
        assert_eq!(made, Ok(()));
        assert_eq!(os.retype(own(10), Kind::Reply, 0, 60, own(20)), Ok(()));
        let made = os.retype(own(10), Kind::Reply, 0, 5, own(80));
        assert_eq!(made, Err(Error::NotEnoughRam));
        assert_eq!(os.retype(own(10), Kind::Reply, 0, 4, own(80)), Ok(()));
        assert_eq!(os.cap(at(83)).address, SMALL_START + 63 * SLOT);
        assert_eq!(os.cap(at(10)).used, 4096);
    });
}

/// The table, row "None": "The objects start at its beginning", also if they
/// would fit after `used`.
#[test]
fn without_children_the_objects_start_at_the_beginning() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.cap(at(SMALL)).used, 64);
        object(os, Kind::Reply, 10);
        assert_eq!(os.cap(at(10)).address, SMALL_START);
        assert_eq!(os.cap(at(SMALL)).used, 64);
    });
}

/// The table, row "Some, and the objects fit". The place of a deleted object
/// stays unused while the Untyped has other children.
#[test]
fn with_children_the_objects_go_after_the_used_part() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Reply, 0, 3, own(10)), Ok(()));
        assert_eq!(os.delete(own(12)), Ok(()));
        assert_eq!(os.delete(own(10)), Ok(()));
        object(os, Kind::Reply, 13);
        assert_eq!(os.cap(at(13)).address, SMALL_START + 3 * SLOT);
        assert_eq!(os.children(at(SMALL)), [at(11), at(13)]);
    });
}
