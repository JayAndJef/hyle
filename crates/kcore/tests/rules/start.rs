//! What exists after booting. See `docs/design/capabilities.md`, "The derivation
//! tree" and "Types and signatures".

use crate::common::model::{Held, Kind, SLOT};
use crate::common::{DEVICE, HUGE, LARGE, LARGE_START, ROOT, SMALL, SMALL_START, TABLE, at, check};

/// The design: `boot_table` puts a capability to the table itself in slot 1.
/// Rule 15: the other slots are zero, although RAM was dirty.
#[test]
fn the_first_table_holds_itself_in_slot_1_and_is_otherwise_empty() {
    check(|os| {
        let cap = os.cap(at(1));
        assert_eq!(
            (cap.kind, cap.address, cap.bits),
            (Kind::CapTable, TABLE, 13)
        );
        for index in 2..=127 {
            if ![SMALL, LARGE, DEVICE, HUGE].contains(&index) {
                assert!(os.is_empty(index), "slot {index}");
            }
        }
    });
}

/// The design: "Capabilities made at boot are inserted in address order." The
/// layout adds them in another order.
#[test]
fn boot_capabilities_are_children_of_the_root_in_address_order() {
    check(|os| {
        assert_eq!(os.tree()[0], (0, ROOT, Held::Root));
        let expected = [SMALL, 1, LARGE, DEVICE, HUGE].map(at);
        assert_eq!(os.children(ROOT), expected);
    });
}

/// objects.md, "Untyped": "At boot every Untyped has `used` equal to its size."
#[test]
fn a_boot_untyped_is_all_used() {
    check(|os| {
        let small = os.cap(at(SMALL));
        assert_eq!((small.kind, small.address), (Kind::Untyped, SMALL_START));
        assert_eq!((small.used, small.device), (8192, false));
        let large = os.cap(at(LARGE));
        assert_eq!((large.address, large.used), (LARGE_START, 32768));
        let device = os.cap(at(DEVICE));
        assert_eq!((device.used, device.device), (16384, true));
        assert_eq!(os.cap(at(HUGE)).used, 1 << 47);
    });
}

/// A slot is 64 bytes (glossary), and index 0 is the header (objects.md).
#[test]
fn slot_addresses_follow_the_header() {
    check(|os| {
        for index in 1..=127 {
            let slot = os.find(crate::common::own(index));
            assert_eq!(slot, Ok(TABLE + index * SLOT));
        }
    });
}
