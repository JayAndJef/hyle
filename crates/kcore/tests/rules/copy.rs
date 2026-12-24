//! `copy`. See `docs/spec/syscalls.md`, "copy", and `docs/spec/objects.md`,
//! "Rights".

use abi::Error;
use kcore::cap::Rights;

use super::{object, small_table};
use crate::common::model::{Capability, Held, Kind, SLOT};
use crate::common::{DEVICE, SMALL, SMALL_START, at, check, inside, of_thread, own, some};

/// All eight sets of rights.
fn all_rights() -> impl Iterator<Item = Rights> {
    (0..8).map(|bits| Rights {
        read: bits & 1 != 0,
        write: bits & 2 != 0,
        extra: bits & 4 != 0,
    })
}

/// "The copy has the rights that are in both the source and `rights`. Asking for
/// a right the source lacks is not an error."
#[test]
fn a_copy_has_the_rights_in_both_sets() {
    check(|os| {
        for kind in [Kind::Endpoint, Kind::Notification, Kind::Page] {
            object(os, kind, 10);
            for had in all_rights() {
                assert_eq!(os.copy(own(10), own(11), had, 0), Ok(()));
                for asked in some(all_rights()) {
                    assert_eq!(os.copy(own(11), own(12), asked, 0), Ok(()));
                    let both = Rights {
                        read: had.read && asked.read,
                        write: had.write && asked.write,
                        extra: had.extra && asked.extra,
                    };
                    assert_eq!(os.cap(at(12)).rights, Some(both));
                    assert_eq!(os.delete(own(12)), Ok(()));
                }
                assert_eq!(os.cap(at(11)).rights, Some(had));
                assert_eq!(os.delete(own(11)), Ok(()));
            }
            assert_eq!(os.cap(at(10)).rights, Some(Rights::ALL));
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
    });
}

/// "For kinds without rights, `rights` is ignored." Everything else is copied.
#[test]
fn kinds_without_rights_ignore_them() {
    check(|os| {
        for kind in [Kind::Thread, Kind::Reply, Kind::AddressSpace] {
            object(os, kind, 10);
            assert_eq!(os.copy(own(10), own(11), Rights::NONE, 0), Ok(()));
            assert_eq!(os.cap(at(11)), os.cap(at(10)));
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
        small_table(os, 10);
        assert_eq!(os.copy(own(10), own(11), Rights::NONE, 0), Ok(()));
        assert_eq!(os.cap(at(11)), os.cap(at(10)));
    });
}

/// "`badge` 0 means the copy gets the source's badge. Any other value sets the
/// copy's badge."
#[test]
fn a_badge_is_set_once_and_then_inherited() {
    check(|os| {
        for kind in [Kind::Endpoint, Kind::Notification] {
            for badge in some([1, 77, 1 << 63, u64::MAX]) {
                object(os, kind, 10);
                assert_eq!(os.copy(own(10), own(11), Rights::ALL, badge), Ok(()));
                assert_eq!(os.copy(own(11), own(12), Rights::ALL, 0), Ok(()));
                assert_eq!(os.copy(own(10), own(13), Rights::ALL, 0), Ok(()));
                let badges = [10, 11, 12, 13].map(|slot| os.cap(at(slot)).badge);
                assert_eq!(badges, [0, badge, badge, 0]);
                assert_eq!(os.revoke(own(SMALL)), Ok(()));
            }
        }
    });
}

/// "This works only for an Endpoint or Notification capability without a badge."
/// The same badge again is an error too.
#[test]
fn a_badge_cannot_be_changed_or_given_to_other_kinds() {
    check(|os| {
        for kind in [Kind::Endpoint, Kind::Notification] {
            object(os, kind, 10);
            assert_eq!(os.copy(own(10), own(11), Rights::ALL, 5), Ok(()));
            for badge in [5, 6] {
                let copied = os.copy(own(11), own(12), Rights::ALL, badge);
                assert_eq!(copied, Err(Error::InvalidBadge), "{kind:?}");
            }
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
        for kind in [Kind::Thread, Kind::Reply, Kind::Page, Kind::AddressSpace] {
            object(os, kind, 10);
            let copied = os.copy(own(10), own(12), Rights::ALL, 5);
            assert_eq!(copied, Err(Error::InvalidBadge));
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
        small_table(os, 11);
        for source in [1, 11] {
            let copied = os.copy(own(source), own(12), Rights::ALL, 5);
            assert_eq!(copied, Err(Error::InvalidBadge));
        }
    });
}

/// Check 2: "It is not an Untyped or a PageTable." address-spaces.md: "A PageTable
/// has exactly one capability", but "An AddressSpace can be copied".
#[test]
fn a_page_table_cannot_be_copied_but_an_address_space_can() {
    check(|os| {
        object(os, Kind::PageTable, 10);
        for badge in [0, 5] {
            let copied = os.copy(own(10), own(11), Rights::ALL, badge);
            assert_eq!(copied, Err(Error::CannotCopy));
        }
        // It comes before "`target` is empty".
        let copied = os.copy(own(10), own(1), Rights::ALL, 0);
        assert_eq!(copied, Err(Error::CannotCopy));
        assert_eq!(os.revoke(own(SMALL)), Ok(()));

        object(os, Kind::AddressSpace, 10);
        assert_eq!(os.copy(own(10), own(11), Rights::ALL, 0), Ok(()));
        assert_eq!(os.copy(own(11), own(12), Rights::ALL, 0), Ok(()));
        assert_eq!(os.children(at(11)), [at(12)]);
        assert_eq!(os.cap(at(12)).address, SMALL_START);
    });
}

/// Each check, together with the ones after it: `EmptySlot`, `CannotCopy`,
/// `InvalidBadge`, `SlotInUse`.
#[test]
fn the_checks_come_in_their_order() {
    check(|os| {
        object(os, Kind::Reply, 10);
        let mut copy = |source, target, badge| {
            let result = os.copy(own(source), own(target), Rights::ALL, badge);
            result.unwrap_err()
        };
        assert_eq!(copy(9, 10, 5), Error::EmptySlot);
        assert_eq!(copy(SMALL, 10, 5), Error::CannotCopy);
        assert_eq!(copy(SMALL, 11, 0), Error::CannotCopy);
        assert_eq!(copy(DEVICE, 11, 0), Error::CannotCopy);
        assert_eq!(copy(10, 1, 5), Error::InvalidBadge);
        assert_eq!(copy(10, 1, 0), Error::SlotInUse);
        assert_eq!(copy(10, 10, 0), Error::SlotInUse);
    });
}

/// "The copy is a child of the source." Decision 24: a copy of a copy is a child
/// of that copy. The design: "A copy becomes the first child of its source."
#[test]
fn a_copy_is_the_first_child_of_its_source() {
    check(|os| {
        object(os, Kind::Endpoint, 10);
        for (source, target) in [(10, 11), (10, 12), (11, 13), (13, 14), (11, 15)] {
            assert_eq!(os.copy(own(source), own(target), Rights::ALL, 0), Ok(()));
        }
        assert_eq!(os.children(at(SMALL)), [at(10)]);
        assert_eq!(os.children(at(10)), [at(12), at(11)]);
        assert_eq!(os.children(at(11)), [at(15), at(13)]);
        assert_eq!(os.children(at(13)), [at(14)]);
        assert_eq!(os.children(at(12)), []);
    });
}

/// objects.md: a device Page is a Page, so it can be copied and stays device
/// memory.
#[test]
fn a_device_page_can_be_copied() {
    check(|os| {
        assert_eq!(os.retype(own(DEVICE), Kind::Page, 0, 1, own(10)), Ok(()));
        let read_only = Rights {
            read: true,
            ..Rights::NONE
        };
        assert_eq!(os.copy(own(10), own(11), read_only, 0), Ok(()));
        let copy = Capability {
            rights: Some(read_only),
            ..os.cap(at(10))
        };
        assert!(copy.device);
        assert_eq!(os.held(at(11)), Held::Cap(copy));
    });
}

/// The design: "A Thread's slots are filled with `copy` and `move_cap`, like any
/// others."
#[test]
fn a_threads_slots_can_be_filled() {
    check(|os| {
        object(os, Kind::Thread, 10);
        small_table(os, 11);
        object(os, Kind::Endpoint, 12);
        assert_eq!(os.copy(own(11), of_thread(10, 1), Rights::ALL, 0), Ok(()));
        let again = os.copy(own(11), of_thread(10, 1), Rights::ALL, 0);
        assert_eq!(again, Err(Error::SlotInUse));
        assert_eq!(os.move_cap(own(12), of_thread(10, 3)), Ok(()));
        assert_eq!(os.cap(SMALL_START + SLOT).kind, Kind::CapTable);
        assert_eq!(os.cap(SMALL_START + 3 * SLOT).kind, Kind::Endpoint);
        assert_eq!(os.children(at(11)), [SMALL_START + SLOT]);
        // A copy out of a Thread, and a delete in it.
        assert_eq!(os.copy(of_thread(10, 3), own(12), Rights::ALL, 0), Ok(()));
        assert_eq!(os.delete(of_thread(10, 3)), Ok(()));
        assert_eq!(os.children(at(SMALL)), [10, 11, 12].map(at));
        assert_eq!(os.held(SMALL_START + 3 * SLOT), Held::Empty);
        assert_eq!(os.find(inside(11, 7)), Ok(SMALL_START + 0x800 + 7 * SLOT));
    });
}
