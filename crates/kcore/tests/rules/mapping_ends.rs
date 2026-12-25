//! How a mapping ends: `unmap`, and deleting, revoking or moving a capability.
//! See `docs/spec/address-spaces.md`, "Rules", and `docs/spec/objects.md`, "When
//! an object dies".

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{ADDRESS, READ, look_up, make, map_three_tables, object_in};
use crate::common::model::{By, Held, Kind, SLOT, entry_address, indices};
use crate::common::{
    DEVICE, LARGE, Os, PLENTY, ROOMY, SMALL, SPACE, at, check_spaces, inside, of_thread, own,
    revoke, some,
};

/// Makes an AddressSpace in slot 9, the PageTables of level 3 to 1 in the slots
/// 10 to 12 and a Page in slot 13, and maps them at [`ADDRESS`].
fn whole_map(os: &mut Os) {
    make(os, Kind::AddressSpace, 1, 9);
    make(os, Kind::PageTable, 3, 10);
    make(os, Kind::Page, 1, 13);
    map_three_tables(os, 10, 9, ADDRESS);
    assert_eq!(os.map_page(13, 9, ADDRESS, READ), Ok(()));
}

/// Reports which of the slots 10 to 13 are mapped.
fn mapped(os: &mut Os) -> [bool; 4] {
    [10, 11, 12, 13].map(|slot| {
        let held = os.held(at(slot));
        held.cap().is_some_and(|cap| cap.mapped.is_some())
    })
}

/// "`unmap(slot)` removes the mapping of a Page or PageTable capability, if it has
/// one."
#[test]
fn a_page_can_be_unmapped_and_mapped_elsewhere() {
    check_spaces(|os| {
        whole_map(os);
        let space = object_in(os, 9);
        for _ in 0..2 {
            // The second time it has none.
            assert_eq!(os.unmap(13), Ok(()));
            assert_eq!(os.cap(at(13)).mapped, None);
            assert_eq!(look_up(os, space, ADDRESS), None);
        }
        assert_eq!(os.map_page(13, 9, ADDRESS + 0x5000, READ), Ok(()));
        assert_eq!(look_up(os, space, ADDRESS), None);
        let page = object_in(os, 13);
        assert_eq!(look_up(os, space, ADDRESS + 0x5000), Some(page));
    });
}

/// "Check: `slot` holds a Page or a PageTable: `EmptySlot`, `WrongKind`." A device
/// Page is a Page that is never mapped.
#[test]
fn only_pages_and_page_tables_can_be_unmapped() {
    check_spaces(|os| {
        make(os, Kind::Endpoint, 1, 10);
        assert_eq!(os.unmap(9), Err(Error::EmptySlot));
        for slot in [1, 2, SPACE, 10, SMALL] {
            assert_eq!(os.unmap(slot), Err(Error::WrongKind));
        }
        assert_eq!(os.retype(own(DEVICE), Kind::Page, 0, 1, own(11)), Ok(()));
        assert_eq!(os.unmap(11), Ok(()));
    });
}

/// "Unmapping or deleting a PageTable unmaps everything directly in it. […] What
/// lies deeper stays where it is." For the table of each level.
#[test]
fn unmapping_a_table_empties_that_table_only() {
    check_spaces(|os| {
        let after = [
            [false, false, true, true],
            [true, false, false, true],
            [true, true, false, false],
        ];
        for (table, expected) in (10..).zip(after) {
            for delete in [false, true] {
                whole_map(os);
                if delete {
                    assert_eq!(os.delete(own(table)), Ok(()));
                    assert!(os.is_empty(table));
                } else {
                    let object = object_in(os, table);
                    assert_eq!(os.unmap(table), Ok(()));
                    let index = indices(ADDRESS)[usize::try_from(table - 9).unwrap()];
                    assert_eq!(os.entry(object, index), None);
                }
                assert_eq!(mapped(os), expected, "slot {table}, deleted: {delete}");
                let space = object_in(os, 9);
                assert_eq!(look_up(os, space, ADDRESS), None);
                assert_eq!(os.revoke(own(ROOMY)), Ok(()));
            }
        }
    });
}

/// `unmap` empties a PageTable "even if the PageTable itself is not mapped".
/// Rule 19 allows such a table to hold entries, here because the one above it was
/// emptied by `unmap`.
#[test]
fn an_unmapped_table_can_be_emptied() {
    check_spaces(|os| {
        whole_map(os);
        assert_eq!(os.unmap(11), Ok(()));
        assert_eq!(mapped(os), [true, false, false, true]);
        assert_eq!(os.map_table(12, 9, ADDRESS), Err(Error::TableNotEmpty));
        assert_eq!(os.unmap(12), Ok(()));
        assert_eq!(mapped(os), [true, false, false, false]);
        // The level of a table can change once it is empty.
        assert_eq!(os.map_table(12, 9, ADDRESS), Ok(()));
        assert_eq!(os.map_table(11, 9, ADDRESS), Ok(()));
        assert_eq!(os.map_page(13, 9, ADDRESS, READ), Ok(()));
        let (upper, page) = (object_in(os, 12), object_in(os, 13));
        let entry = os.entry(upper, indices(ADDRESS)[1]);
        assert_eq!(entry.unwrap().by, By::Slot(at(11)));
        let space = object_in(os, 9);
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
    });
}

/// Entries all over a table, the first and the last included.
#[test]
fn a_full_table_is_emptied_completely() {
    for delete in [false, true] {
        empty_full_table(delete);
    }
}

/// Fills many entries of a PageTable, also the first and the last one, and then
/// deletes or unmaps it.
fn empty_full_table(delete: bool) {
    check_spaces(|os| {
        whole_map(os);
        assert_eq!(os.unmap(13), Ok(()));
        let made = os.retype(own(LARGE), Kind::CapTable, 15, 1, own(20));
        assert_eq!(made, Ok(()));
        let table = object_in(os, 12);
        let base = ADDRESS & !0x1f_ffff;
        let places: Vec<u64> = some([511, 510, 256, 64, 63, 2])
            .chain([0, 1, 255])
            .collect();
        let mut taken = 0;
        for (index, copy) in places.iter().zip(1..) {
            if os.entry(table, *index).is_some() {
                continue;
            }
            assert_eq!(os.copy(own(13), inside(20, copy), READ, 0), Ok(()));
            let mapped = os.act(&crate::common::Deed::MapPage {
                page: inside(20, copy),
                space: own(9),
                address: base + index * 4096,
                access: READ,
                combine: false,
            });
            assert_eq!(mapped, Ok(()));
            taken += 1;
        }
        assert!(taken >= 5 || !cfg!(miri));
        if delete {
            // Every step compares all capabilities with the model, so this also
            // checks that none of the Pages is mapped any more.
            assert_eq!(os.delete(own(12)), Ok(()));
            return;
        }
        assert_eq!(os.unmap(12), Ok(()));
        for index in 0..512 {
            assert_eq!(os.entry(table, index), None);
        }
        assert_eq!(os.map_table(12, 9, ADDRESS), Ok(()));
    });
}

/// "Deleting any capability for a Page, not only the last one, first removes its
/// mapping." The mapping of the other capability stays.
#[test]
fn deleting_a_capability_ends_its_own_mapping_only() {
    check_spaces(|os| {
        for (gone, stays) in [(13, 14), (14, 13)] {
            whole_map(os);
            assert_eq!(os.copy(own(13), own(14), READ, 0), Ok(()));
            assert_eq!(os.map_page(14, 9, ADDRESS + 0x1000, READ), Ok(()));
            let at_stays = os.cap(at(stays)).mapped;
            assert_eq!(os.delete(own(gone)), Ok(()));
            assert_eq!(os.cap(at(stays)).mapped, at_stays);
            let space = object_in(os, 9);
            let page = object_in(os, stays);
            for (slot, address) in [(13, ADDRESS), (14, ADDRESS + 0x1000)] {
                let expected = (slot == stays).then_some(page);
                assert_eq!(look_up(os, space, address), expected);
            }
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
    });
}

/// "When a capability for a mapped Page is deleted or revoked, no program can use
/// that mapping any more once the call returns."
#[test]
fn revoking_a_page_ends_the_mappings_of_all_copies() {
    check_spaces(|os| {
        whole_map(os);
        for (copy, source) in [(14, 13), (15, 14), (16, 13)] {
            assert_eq!(os.copy(own(source), own(copy), READ, 0), Ok(()));
            let address = ADDRESS + (copy - 13) * 0x1000;
            assert_eq!(os.map_page(copy, 9, address, READ), Ok(()));
        }
        assert_eq!(os.revoke(own(13)), Ok(()));
        let space = object_in(os, 9);
        // The capability itself stays, and so does its mapping.
        assert!(look_up(os, space, ADDRESS).is_some());
        for page in 1..=3 {
            assert_eq!(look_up(os, space, ADDRESS + page * 0x1000), None);
        }
    });
}

/// Every order in which the five objects can go.
fn orders() -> Vec<Vec<u64>> {
    let mut orders = vec![vec![]];
    for slot in 9..=13 {
        orders = orders
            .iter()
            .flat_map(|order: &Vec<u64>| {
                (0..=order.len()).map(move |place| {
                    let mut longer = order.clone();
                    longer.insert(place, slot);
                    longer
                })
            })
            .collect();
    }
    orders
}

/// "Everything mapped directly in it becomes unmapped. A PageTable is first
/// removed from the table above it." The address space, its tables and the Page
/// die in all 120 orders, and each capability forgets its entry exactly when the
/// table with that entry goes.
#[test]
fn tables_and_pages_can_die_in_every_order() {
    assert_eq!(orders().len(), 120);
    check_spaces(|os| {
        for order in some(orders()) {
            whole_map(os);
            let mut gone = Vec::new();
            for slot in &order {
                assert_eq!(os.delete(own(*slot)), Ok(()));
                gone.push(*slot);
                for (child, table) in [(10, 9), (11, 10), (12, 11), (13, 12)] {
                    let held = os.held(at(child)).cap();
                    let expected = !gone.contains(&child) && !gone.contains(&table);
                    let is_mapped = held.is_some_and(|cap| cap.mapped.is_some());
                    assert_eq!(is_mapped, expected, "{child} after {gone:?}");
                }
            }
            assert_eq!(os.children(at(ROOMY)), []);
        }
    });
}

/// "The same happens when the last capability for an AddressSpace is deleted", and
/// not before.
#[test]
fn only_the_last_capability_of_an_address_space_ends_it() {
    check_spaces(|os| {
        whole_map(os);
        assert_eq!(os.copy(own(9), own(14), Rights::ALL, 0), Ok(()));
        assert_eq!(os.delete(own(9)), Ok(()));
        assert_eq!(mapped(os), [true; 4]);
        assert_eq!(os.delete(own(14)), Ok(()));
        assert_eq!(mapped(os), [false, true, true, true]);
        // The rest can move into another one, from the bottom up.
        make(os, Kind::AddressSpace, 1, 9);
        assert_eq!(os.map_table(10, 9, ADDRESS), Err(Error::TableNotEmpty));
        for table in [10, 11, 12] {
            assert_eq!(os.unmap(table), Ok(()));
        }
        map_three_tables(os, 10, 9, ADDRESS);
        assert_eq!(os.map_page(13, 9, ADDRESS, READ), Ok(()));
    });
}

/// "Moving a capability keeps its mapping." Everything works from the new slot:
/// what is mapped in the moved table, and unmapping it.
#[test]
fn a_moved_capability_keeps_its_mapping() {
    check_spaces(|os| {
        whole_map(os);
        let entries = [10, 11, 12, 13].map(|slot| os.cap(at(slot)).mapped);
        for (slot, entry) in (10..=13).zip(entries) {
            assert_eq!(os.move_cap(own(slot), own(slot + 10)), Ok(()));
            assert_eq!(os.cap(at(slot + 10)).mapped, entry);
            assert!(os.is_empty(slot));
        }
        let space = object_in(os, 9);
        let page = object_in(os, 23);
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
        let lowest = object_in(os, 22);
        let entry = os.entry(lowest, indices(ADDRESS)[3]);
        assert_eq!(entry.unwrap().by, By::Slot(at(23)));

        // The old slot is free for something else, which is not mapped there.
        make(os, Kind::Page, 1, 13);
        assert_eq!(os.unmap(13), Ok(()));
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
        assert_eq!(os.delete(own(13)), Ok(()));
        assert_eq!(look_up(os, space, ADDRESS), Some(page));

        // Emptying a moved table reaches the moved Page.
        assert_eq!(os.unmap(22), Ok(()));
        assert_eq!(os.cap(at(23)).mapped, None);
        assert_eq!(os.delete(own(21)), Ok(()));
        assert_eq!(os.unmap(20), Ok(()));
        assert_eq!(os.entry(space, indices(ADDRESS)[0]), None);
    });
}

/// A mapped capability can lie in any slot, also one of another table or of a
/// Thread. "Until its turn comes, a capability in a dying container still
/// counts."
#[test]
fn a_mapping_lasts_until_its_dying_container_is_emptied() {
    check_spaces(|os| {
        whole_map(os);
        make(os, Kind::Thread, 1, 14);
        let holder = object_in(os, 14);
        assert_eq!(os.move_cap(own(13), of_thread(14, 3)), Ok(()));
        let entry = os.cap(holder + 3 * SLOT).mapped;
        let lowest = object_in(os, 12);
        let index = indices(ADDRESS)[3];
        assert_eq!(entry, Some(entry_address(lowest, index)));

        assert_eq!(os.delete(own(14)), Ok(()));
        assert_eq!(os.dying(), [holder]);
        assert_eq!(os.sweep(2), Progress::Unfinished);
        assert!(os.entry(lowest, index).is_some());
        // Whether the last run returns `Done` is left open.
        let _ = os.sweep(1);
        assert_eq!(os.entry(lowest, index), None);
        assert_eq!(os.dying(), []);
        assert!(os.take_flush());
    });
}

/// A PageTable in a dying table is emptied when its turn comes, and what was in it
/// can be used again.
#[test]
fn a_table_dies_inside_a_dying_container() {
    check_spaces(|os| {
        for steps in some([1, 2, 5, 33, 34, 40, PLENTY]) {
            whole_map(os);
            let made = os.retype(own(SMALL), Kind::CapTable, 9, 1, own(8));
            assert_eq!(made, Ok(()));
            for (table, index) in [(12, 2), (11, 5)] {
                assert_eq!(os.move_cap(own(table), inside(8, index)), Ok(()));
            }
            assert_eq!(os.delete(own(8)), Ok(()));
            assert_eq!(mapped(os), [true, false, false, true]);
            while os.sweep(steps) == Progress::Unfinished {}
            assert_eq!(mapped(os), [true, false, false, false]);
            assert_eq!(os.unmap(10), Ok(()));
            assert_eq!(os.map_table(10, 9, ADDRESS), Ok(()));
            assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        }
    });
}

/// "Revoking an Untyped" takes tables and Pages in whatever order the tree has
/// them, and any number of steps leads to the same end. All RAM is free again.
#[test]
fn revoking_the_untyped_of_a_map_leaves_nothing() {
    check_spaces(|os| {
        for steps in some([1, 2, 32, 33, 34, 70, PLENTY]) {
            whole_map(os);
            // One Page from other RAM, in the same table.
            let other = os.retype(own(LARGE), Kind::Page, 0, 1, own(20));
            assert_eq!(other, Ok(()));
            assert_eq!(os.map_page(20, 9, ADDRESS + 0x1000, READ), Ok(()));

            assert_eq!(os.finish(&revoke(own(ROOMY)), steps), Ok(()));
            assert_eq!(os.children(at(ROOMY)), []);
            assert_eq!(os.cap(at(20)).mapped, None);
            assert_eq!(os.held(at(13)), Held::Empty);
            let whole = os.retype(own(ROOMY), Kind::PageTable, 0, 16, own(30));
            assert_eq!(whole, Ok(()));
            for table in some(30..46) {
                let table = object_in(os, table);
                assert!(some(0..512).all(|index| os.entry(table, index).is_none()));
            }
            for untyped in [ROOMY, LARGE] {
                assert_eq!(os.revoke(own(untyped)), Ok(()));
            }
        }
    });
}

/// objects.md, on an Untyped: "Everything made from it stays live". So the map
/// stays too.
#[test]
fn a_map_outlives_the_untyped_it_was_made_from() {
    check_spaces(|os| {
        whole_map(os);
        assert_eq!(os.delete(own(ROOMY)), Ok(()));
        assert_eq!(mapped(os), [true; 4]);
        let (space, page) = (object_in(os, 9), object_in(os, 13));
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
    });
}
