//! What is in a Page, and the two functions that reach it. See
//! `docs/design/capabilities.md`, "Types and signatures".

use abi::Error;
use kcore::cap::Rights;

use super::object;
use crate::common::model::Kind;
use crate::common::{DEVICE, LARGE, SMALL, at, check, own};

/// Rule 3 and objects.md, "Untyped": the free part is all zero. So "a program can
/// never read old data in a new Page", whatever the RAM held before.
#[test]
fn a_new_page_is_zero_whatever_was_there_before() {
    check(|os| {
        let before = [
            (Kind::Page, 0, 2),
            (Kind::CapTable, 13, 1),
            (Kind::Thread, 0, 4),
            (Kind::Endpoint, 0, 60),
            (Kind::PageTable, 0, 1),
            (Kind::AddressSpace, 0, 1),
        ];
        for (kind, size, count) in before {
            assert_eq!(os.retype(own(SMALL), kind, size, count, own(10)), Ok(()));
            if kind == Kind::Page {
                for page in [10, 11] {
                    assert_eq!(os.write_page(own(page), 0, &[0xff; 4096]), Ok(()));
                }
            }
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
            assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 2, own(10)), Ok(()));
            for page in [10, 11] {
                let mut bytes = [1; 4096];
                assert_eq!(os.read_page(own(page), 0, &mut bytes), Ok(()));
                assert_eq!(bytes, [0; 4096], "after {kind:?}");
            }
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
    });
}

/// The same, when the old Page came from an inner Untyped that is gone. Its
/// `used` mark went with it, so the outer one must clear all of it.
#[test]
fn a_page_from_an_inner_untyped_leaves_no_data() {
    check(|os| {
        let whole = os.retype(own(LARGE), Kind::Untyped, 15, 1, own(10));
        assert_eq!(whole, Ok(()));
        assert_eq!(os.retype(own(10), Kind::Page, 0, 8, own(20)), Ok(()));
        for page in 20..28 {
            assert_eq!(os.write_page(own(page), 0, &[0xee; 4096]), Ok(()));
        }
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.revoke(own(LARGE)), Ok(()));
        assert_eq!(os.retype(own(LARGE), Kind::Page, 0, 8, own(20)), Ok(()));
        for page in 20..28 {
            let mut bytes = [1; 4096];
            assert_eq!(os.read_page(own(page), 0, &mut bytes), Ok(()));
            assert_eq!(bytes, [0; 4096]);
        }
    });
}

/// A copy names the same object (glossary), so it reaches the same bytes. They
/// stay when the original is deleted.
#[test]
fn copies_of_a_page_share_its_contents() {
    check(|os| {
        object(os, Kind::Page, 10);
        assert_eq!(os.copy(own(10), own(11), Rights::ALL, 0), Ok(()));
        assert_eq!(os.write_page(own(10), 4000, &[1, 2, 3]), Ok(()));
        assert_eq!(os.delete(own(10)), Ok(()));
        let mut bytes = [9; 5];
        assert_eq!(os.read_page(own(11), 3999, &mut bytes), Ok(()));
        assert_eq!(bytes, [0, 1, 2, 3, 0]);
    });
}

/// "Reading or writing a Page fails with `EmptySlot` or `WrongKind` for a wrong
/// slot, `DeviceMemory` for a device Page, and `InvalidSize` if the bytes do not
/// lie inside the Page."
#[test]
fn wrong_reads_and_writes_fail() {
    check(|os| {
        object(os, Kind::Page, 10);
        let table = os.retype(own(LARGE), Kind::PageTable, 0, 1, own(11));
        assert_eq!(table, Ok(()));
        assert_eq!(os.retype(own(DEVICE), Kind::Page, 0, 1, own(12)), Ok(()));
        let cases = [
            (9, 0, 1, Err(Error::EmptySlot)),
            (11, 0, 1, Err(Error::WrongKind)),
            (SMALL, 0, 1, Err(Error::WrongKind)),
            (12, 0, 1, Err(Error::DeviceMemory)),
            (10, 4095, 1, Ok(())),
            (10, 0, 4096, Ok(())),
            (10, 4096, 1, Err(Error::InvalidSize)),
            (10, 1, 4096, Err(Error::InvalidSize)),
            (10, 4090, 7, Err(Error::InvalidSize)),
            (10, u64::MAX, 2, Err(Error::InvalidSize)),
        ];
        for (page, offset, len, expected) in cases {
            let mut bytes = vec![3; len];
            assert_eq!(os.write_page(own(page), offset, &bytes), expected);
            assert_eq!(os.read_page(own(page), offset, &mut bytes), expected);
        }
        assert_eq!(os.cap(at(10)).kind, Kind::Page);
    });
}
