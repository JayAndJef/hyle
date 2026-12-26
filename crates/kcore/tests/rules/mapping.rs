//! `map_page` and `map_table`. See `docs/spec/address-spaces.md`, and the
//! sections with these names in `docs/spec/syscalls.md`.

use abi::Error;
use kcore::cap::Rights;

use super::{ADDRESS, READ, READ_WRITE, look_up, make, map_three_tables, object_in};
use crate::common::model::{Access, By, Entry, Kind, entry_address, indices};
use crate::common::{DEVICE, SPACE, at, check_spaces, own, some};

/// The table under "Example" in address-spaces.md, line by line.
#[test]
fn the_example_with_a_page_at_one_tebibyte() {
    check_spaces(|os| {
        make(os, Kind::Page, 1, 60);
        make(os, Kind::PageTable, 3, 61);
        let space = object_in(os, SPACE);
        let [page, upper, middle, lowest] = [60, 61, 62, 63].map(|slot| object_in(os, slot));
        let missing = os.map_page(60, 3, 0x100_0000_0000, READ_WRITE);
        assert_eq!(missing, Err(Error::NoPageTable));

        // "Slot 61 is now the PageTable of level 3", 62 of level 2, 63 of 1.
        let [four, three, two, one] = indices(0x100_0000_0000);
        let places = [(space, four), (upper, three), (middle, two)];
        for (table, (above, index)) in (61..).zip(places) {
            assert_eq!(os.map_table(table, 3, 0x100_0000_0000), Ok(()));
            let expected = Entry {
                leads_to: object_in(os, table),
                access: Access::Table,
                device: false,
                combine: false,
                device_level: None,
                by: By::Slot(at(table)),
            };
            assert_eq!(os.entry(above, index), Some(expected));
            let mapped = os.cap(at(table)).mapped;
            assert_eq!(mapped, Some(entry_address(above, index)));
        }
        assert_eq!(os.map_page(60, 3, 0x100_0000_0000, READ_WRITE), Ok(()));
        assert_eq!(look_up(os, space, 0x100_0000_0000), Some(page));
        let second = os.map_page(60, 3, 0x100_0000_1000, READ);
        assert_eq!(second, Err(Error::AlreadyMapped));

        // "Slot 63 is unmapped, and the address is gone. Slot 60 is still mapped
        // in slot 63."
        assert_eq!(os.delete(own(62)), Ok(()));
        assert_eq!(os.cap(at(63)).mapped, None);
        assert_eq!(look_up(os, space, 0x100_0000_0000), None);
        let mapped = os.cap(at(60)).mapped;
        assert_eq!(mapped, Some(entry_address(lowest, one)));
        let full = os.map_table(63, 3, 0x100_0000_0000);
        assert_eq!(full, Err(Error::TableNotEmpty));
        // "Slot 60 is unmapped too. Both can be used again."
        assert_eq!(os.unmap(63), Ok(()));
        assert_eq!(os.cap(at(60)).mapped, None);
        assert_eq!(os.entry(lowest, one), None);
        assert_eq!(os.map_table(63, 3, 0x100_0000_0000), Ok(()));
        assert_eq!(os.cap(at(63)).mapped, Some(entry_address(upper, three)));
    });
}

/// "A program that gets `NoPageTable` can therefore call `map_table` and try
/// again, at most three times."
#[test]
fn three_tables_are_always_enough() {
    check_spaces(|os| {
        make(os, Kind::Page, 1, 10);
        make(os, Kind::PageTable, 4, 11);
        for table in 11..14 {
            let mapped = os.map_page(10, SPACE, ADDRESS, READ);
            assert_eq!(mapped, Err(Error::NoPageTable));
            assert_eq!(os.map_table(table, SPACE, ADDRESS), Ok(()));
        }
        assert_eq!(os.map_page(10, SPACE, ADDRESS, READ), Ok(()));
        // Check 5: "`AddressInUse` if all three PageTables exist."
        let fourth = os.map_table(14, SPACE, ADDRESS);
        assert_eq!(fourth, Err(Error::AddressInUse));
    });
}

/// "`map_table` always fills the highest missing level." How many tables an
/// address needs depends on what it shares with those that are mapped.
#[test]
fn addresses_share_the_tables_above_them() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 9, 10);
        make(os, Kind::Page, 5, 20);
        map_three_tables(os, 10, SPACE, ADDRESS);
        assert_eq!(os.map_page(20, SPACE, ADDRESS, READ), Ok(()));
        let mut tables = 13..;
        // The next Page, the next 2 MiB, the next 1 GiB, the next 512 GiB.
        for (page, (shift, needed)) in (21..).zip([(12, 0), (21, 1), (30, 2), (39, 3)]) {
            let address = ADDRESS + (1 << shift);
            for table in tables.by_ref().take(needed) {
                let missing = os.map_page(page, SPACE, address, READ);
                assert_eq!(missing, Err(Error::NoPageTable));
                assert_eq!(os.map_table(table, SPACE, address), Ok(()));
            }
            assert_eq!(os.map_page(page, SPACE, address, READ), Ok(()));
        }
        let space = object_in(os, SPACE);
        for (page, shift) in (21..).zip([12, 21, 30, 39]) {
            let object = object_in(os, page);
            assert_eq!(look_up(os, space, ADDRESS + (1 << shift)), Some(object));
        }
    });
}

/// "A program address is below `0x7fff_ffff_f000`. The last Page below
/// `0x8000_0000_0000` is refused."
#[test]
fn the_last_page_and_everything_above_are_refused() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        make(os, Kind::Page, 1, 13);
        for address in [0x7fff_ffff_f000, 1 << 47, 0xffff_8000_0000_0000, !4095] {
            let table = os.map_table(10, SPACE, address);
            assert_eq!(table, Err(Error::InvalidAddress));
            let page = os.map_page(13, SPACE, address, READ);
            assert_eq!(page, Err(Error::InvalidAddress));
        }
        map_three_tables(os, 10, SPACE, 0x7fff_ffff_efff);
        let page = os.map_page(13, SPACE, 0x7fff_ffff_e000, READ);
        assert_eq!(page, Ok(()));
        let object = object_in(os, 13);
        let space = object_in(os, SPACE);
        assert_eq!(look_up(os, space, 0x7fff_ffff_e000), Some(object));
    });
}

/// `map_page` needs a multiple of 4,096, and `map_table` does not.
#[test]
fn only_a_page_needs_a_whole_address() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        make(os, Kind::Page, 1, 13);
        map_three_tables(os, 10, SPACE, ADDRESS + 4095);
        for offset in [1, 8, 2048, 4095] {
            let page = os.map_page(13, SPACE, ADDRESS + offset, READ);
            assert_eq!(page, Err(Error::InvalidAddress));
        }
        assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
    });
}

/// "The capability must have every right that `access` asks for", and `map_page`
/// does not map with fewer rights instead (decision 37). Every combination.
#[test]
fn a_mapping_allows_what_was_asked_if_the_capability_does() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        map_three_tables(os, 10, SPACE, ADDRESS);
        make(os, Kind::Page, 1, 13);
        let (page, lowest) = (object_in(os, 13), object_in(os, 12));
        let index = indices(ADDRESS)[3];
        for had in some((0..8).rev()).map(Rights::from_bits) {
            assert_eq!(os.copy(own(13), own(14), had, 0), Ok(()));
            for asked in [1, 3, 5, 7].map(Rights::from_bits) {
                let mapped = os.map_page(14, SPACE, ADDRESS, asked);
                if had.intersect(asked) == asked {
                    assert_eq!(mapped, Ok(()));
                    let expected = Entry {
                        leads_to: page,
                        access: Access::Page {
                            write: asked.write,
                            execute: asked.extra,
                        },
                        device: false,
                        combine: false,
                        device_level: None,
                        by: By::Slot(at(14)),
                    };
                    assert_eq!(os.entry(lowest, index), Some(expected));
                    assert_eq!(os.unmap(14), Ok(()));
                } else {
                    assert_eq!(mapped, Err(Error::InvalidAccess));
                    assert_eq!(os.entry(lowest, index), None);
                }
            }
            assert_eq!(os.delete(own(14)), Ok(()));
        }
    });
}

/// "One capability, one mapping. […] To map a Page twice, copy its capability and
/// map the copy." syscalls.md: "A copy of a Page capability starts unmapped."
#[test]
fn a_page_is_mapped_twice_through_a_copy() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        map_three_tables(os, 10, SPACE, ADDRESS);
        make(os, Kind::Page, 1, 13);
        assert_eq!(os.map_page(13, SPACE, ADDRESS, READ_WRITE), Ok(()));
        assert_eq!(os.copy(own(13), own(14), Rights::ALL, 0), Ok(()));
        assert_eq!(os.cap(at(14)).mapped, None);
        let next = ADDRESS + 0x1000;
        assert_eq!(
            os.map_page(13, SPACE, next, READ),
            Err(Error::AlreadyMapped)
        );
        assert_eq!(os.map_page(14, SPACE, next, READ), Ok(()));
        let (space, page) = (object_in(os, SPACE), object_in(os, 13));
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
        assert_eq!(look_up(os, space, next), Some(page));
        assert_ne!(os.cap(at(13)).mapped, os.cap(at(14)).mapped);
    });
}

/// "An AddressSpace can be copied, because several Threads can run in it." Both
/// capabilities name the same tables.
#[test]
fn a_copy_of_an_address_space_names_the_same_map() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        make(os, Kind::Page, 1, 13);
        assert_eq!(os.copy(own(SPACE), own(14), Rights::NONE, 0), Ok(()));
        map_three_tables(os, 10, 14, ADDRESS);
        assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
        let other = os.map_page(13, 14, ADDRESS, READ);
        assert_eq!(other, Err(Error::AlreadyMapped));
    });
}

/// The same address in two address spaces has nothing in common.
#[test]
fn address_spaces_are_separate() {
    check_spaces(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        make(os, Kind::PageTable, 6, 10);
        make(os, Kind::Page, 2, 16);
        map_three_tables(os, 10, SPACE, ADDRESS);
        assert_eq!(os.map_page(16, SPACE, ADDRESS, READ), Ok(()));
        assert_eq!(os.map_page(17, 9, ADDRESS, READ), Err(Error::NoPageTable));
        map_three_tables(os, 13, 9, ADDRESS);
        assert_eq!(os.map_page(17, 9, ADDRESS, READ), Ok(()));
        for (slot, page) in [(SPACE, 16), (9, 17)] {
            let (space, page) = (object_in(os, slot), object_in(os, page));
            assert_eq!(look_up(os, space, ADDRESS), Some(page));
        }
    });
}

/// The checks of `map_page` in their order. Starts with everything wrong and
/// repairs one thing after another.
#[test]
fn map_page_checks_in_order() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        make(os, Kind::Page, 2, 13);
        assert_eq!(os.retype(own(DEVICE), Kind::Page, 0, 1, own(15)), Ok(()));
        for (source, target) in [(15, 16), (13, 17)] {
            assert_eq!(os.copy(own(source), own(target), READ, 0), Ok(()));
        }
        let mut fails = |page, space, address, access| {
            let mapped = os.map_page(page, space, address, access);
            mapped.unwrap_err()
        };
        let far = ADDRESS << 1;
        // 1. The address, before slots that are not found (128 does not exist).
        assert_eq!(fails(128, 9, far + 1, READ), Error::InvalidAddress);
        assert_eq!(fails(9, 9, 1 << 47, READ), Error::InvalidAddress);
        // 2. Both kinds, first for `page`.
        assert_eq!(fails(9, 13, far, READ), Error::EmptySlot);
        assert_eq!(fails(10, 9, far, READ), Error::WrongKind);
        assert_eq!(fails(SPACE, 9, far, READ), Error::WrongKind);
        // The capability lacks Write, but check 3 is not reached.
        assert_eq!(fails(16, 9, far, READ_WRITE), Error::EmptySlot);
        assert_eq!(fails(16, 13, far, READ_WRITE), Error::WrongKind);
        assert_eq!(fails(16, 10, far, READ_WRITE), Error::WrongKind);
        // 3. The rights, although no PageTable is there. Device memory is no error.
        assert_eq!(fails(16, SPACE, far, READ_WRITE), Error::InvalidAccess);
        assert_eq!(fails(15, SPACE, far, READ), Error::NoPageTable);
        assert_eq!(fails(17, SPACE, far, READ_WRITE), Error::InvalidAccess);

        map_three_tables(os, 10, SPACE, ADDRESS);
        assert_eq!(os.map_page(17, SPACE, ADDRESS, READ), Ok(()));
        let mut fails = |page, address, access| {
            let mapped = os.map_page(page, SPACE, address, access);
            mapped.unwrap_err()
        };
        // 3, although the capability is mapped. Then 4, although no PageTable is
        // there or the address is in use.
        assert_eq!(fails(17, far, READ_WRITE), Error::InvalidAccess);
        assert_eq!(fails(17, far, READ), Error::AlreadyMapped);
        assert_eq!(fails(17, ADDRESS, READ), Error::AlreadyMapped);
        // 5 and 6 cannot apply at once.
        assert_eq!(fails(14, far, READ), Error::NoPageTable);
        assert_eq!(fails(14, ADDRESS, READ), Error::AddressInUse);
    });
}

/// The checks of `map_table` in their order.
#[test]
fn map_table_checks_in_order() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 6, 10);
        make(os, Kind::Page, 1, 16);
        let far = ADDRESS << 1;
        let mut fails = |table, space, address| {
            let mapped = os.map_table(table, space, address);
            mapped.unwrap_err()
        };
        // 1, before slots that are not found.
        assert_eq!(fails(128, 9, 0x7fff_ffff_f000), Error::InvalidAddress);
        // 2. Both kinds, first for `table`.
        assert_eq!(fails(9, 16, far), Error::EmptySlot);
        assert_eq!(fails(16, 9, far), Error::WrongKind);
        assert_eq!(fails(SPACE, 9, far), Error::WrongKind);

        map_three_tables(os, 10, SPACE, ADDRESS);
        assert_eq!(os.map_page(16, SPACE, ADDRESS, READ), Ok(()));
        let mut fails = |table, space, address| {
            let mapped = os.map_table(table, space, address);
            mapped.unwrap_err()
        };
        // Slot 12 is mapped and not empty.
        assert_eq!(fails(12, 9, far), Error::EmptySlot);
        assert_eq!(fails(12, 13, far), Error::WrongKind);
        // 3 before 4 and 5.
        assert_eq!(fails(12, SPACE, far), Error::AlreadyMapped);
        assert_eq!(fails(12, SPACE, ADDRESS), Error::AlreadyMapped);
        // 4 before 5: slot 12 is unmapped and keeps its Page, and three other
        // tables lead to another address.
        assert_eq!(os.delete(own(11)), Ok(()));
        map_three_tables(os, 13, SPACE, far);
        for address in [far, ADDRESS] {
            let mapped = os.map_table(12, SPACE, address);
            assert_eq!(mapped, Err(Error::TableNotEmpty));
        }
        // 5.
        assert_eq!(os.unmap(12), Ok(()));
        let mapped = os.map_table(12, SPACE, far);
        assert_eq!(mapped, Err(Error::AddressInUse));
    });
}
