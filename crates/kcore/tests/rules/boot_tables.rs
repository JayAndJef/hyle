//! The address space that boot makes. See `docs/spec/address-spaces.md`, "What the
//! first program gets", and "Boot's tables" in `docs/design/threads.md`.

use abi::Error;
use kcore::cap::Rights;

use super::{ADDRESS, READ, READ_WRITE, look_up, make, map_three_tables, object_in, thread};
use crate::common::model::{Access, By, Entry, Kind, entry_address, indices};
use crate::common::{BOOT_TABLES, LARGE, ROOT, SMALL, SPACE, at, check_spaces, own};

/// "Its AddressSpace is in slot 3." The back links of what boot filled are all
/// ones, and every other entry for programs is empty.
#[test]
fn boot_entries_are_marked() {
    check_spaces(|os| {
        let space = os.cap(at(SPACE));
        assert_eq!(space.kind, Kind::AddressSpace);
        assert_eq!(space.address, BOOT_TABLES[0]);
        let table = |leads_to| Entry {
            leads_to,
            access: Access::Table,
            device: false,
            combine: false,
            device_level: None,
            by: By::Boot,
        };
        let page = |leads_to, write, execute| Entry {
            leads_to,
            access: Access::Page { write, execute },
            device: false,
            combine: false,
            device_level: None,
            by: By::Boot,
        };
        let expected = [
            vec![(0, table(BOOT_TABLES[1]))],
            vec![(0, table(BOOT_TABLES[2]))],
            vec![(0, table(BOOT_TABLES[3]))],
            vec![
                (1, page(0x4b_8000, false, true)),
                (2, page(0x4b_9000, true, false)),
            ],
        ];
        for (table, entries) in BOOT_TABLES.into_iter().zip(expected) {
            for index in 0..256 {
                let wanted = entries.iter().find(|(at, _)| *at == index);
                assert_eq!(os.entry(table, index), wanted.map(|(_, entry)| *entry));
            }
        }
        // The space joined the tree in address order, like everything at boot.
        let children = [2, SMALL, 1, LARGE, SPACE, crate::common::ROOMY];
        let children = children.into_iter().chain([crate::common::DEVICE]);
        assert_eq!(os.children(ROOT), children.map(at).collect::<Vec<u64>>());
    });
}

/// "It can map more Pages through the same PageTables", and cannot replace what
/// boot mapped.
#[test]
fn a_program_can_map_next_to_its_own_pages() {
    check_spaces(|os| {
        make(os, Kind::Page, 1, 10);
        make(os, Kind::PageTable, 1, 11);
        for address in [0x1000, 0x2000] {
            let mapped = os.map_page(10, SPACE, address, READ);
            assert_eq!(mapped, Err(Error::AddressInUse));
            let table = os.map_table(11, SPACE, address);
            assert_eq!(table, Err(Error::AddressInUse));
        }
        // Address 0 is a program address like others.
        for address in [0, 0x3000, 0x1f_f000] {
            assert_eq!(os.map_page(10, SPACE, address, READ_WRITE), Ok(()));
            let index = indices(address)[3];
            let entry = Some(entry_address(BOOT_TABLES[3], index));
            assert_eq!(os.cap(at(10)).mapped, entry);
            assert_eq!(os.unmap(10), Ok(()));
            assert_eq!(os.entry(BOOT_TABLES[3], index), None);
        }
        // 2 MiB further on, only the lowest table is missing.
        assert_eq!(os.map_table(11, SPACE, 0x20_0000), Ok(()));
        let entry = Some(entry_address(BOOT_TABLES[2], 1));
        assert_eq!(os.cap(at(11)).mapped, entry);
        assert_eq!(os.map_page(10, SPACE, 0x20_0000, READ), Ok(()));
    });
}

/// The design: "No capability names the lower tables, so they are never finished.
/// When the AddressSpace is finished, its all-ones entries are skipped." So a Page
/// that was mapped in a table of boot stays mapped there (rule 6), and what was
/// mapped in the AddressSpace itself does not.
#[test]
fn boot_tables_outlive_their_address_space() {
    check_spaces(|os| {
        make(os, Kind::Page, 2, 10);
        make(os, Kind::PageTable, 3, 12);
        assert_eq!(os.map_page(10, SPACE, 0x3000, READ), Ok(()));
        map_three_tables(os, 12, SPACE, ADDRESS);
        assert_eq!(os.map_page(11, SPACE, ADDRESS, READ), Ok(()));

        assert_eq!(os.delete(own(SPACE)), Ok(()));
        assert!(os.is_empty(SPACE));
        assert_eq!(os.cap(at(12)).mapped, None);
        assert!(os.cap(at(13)).mapped.is_some());
        let entry = entry_address(BOOT_TABLES[3], 3);
        assert_eq!(os.cap(at(10)).mapped, Some(entry));
        // Moving and unmapping it still work.
        assert_eq!(os.move_cap(own(10), own(20)), Ok(()));
        let by = By::Slot(at(20));
        assert_eq!(os.entry(BOOT_TABLES[3], 3).unwrap().by, by);
        assert_eq!(os.unmap(20), Ok(()));
        assert_eq!(os.entry(BOOT_TABLES[3], 3), None);
        // What boot put there stays.
        assert_eq!(os.entry(BOOT_TABLES[3], 1).unwrap().by, By::Boot);
    });
}

/// As long as a Thread runs in it, the AddressSpace of boot lives. Its capability
/// in slot 3 can go.
#[test]
fn a_thread_keeps_the_boot_space_alive() {
    check_spaces(|os| {
        let runs = thread(os, 10, 1);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(runs));
        assert_eq!(os.delete(own(SPACE)), Ok(()));
        assert_eq!(os.top_table(), Some(BOOT_TABLES[0]));
        assert_eq!(look_up(os, BOOT_TABLES[0], 0x1000), Some(0x4b_8000));
        // Back into slot 3, as a copy of the copy.
        let own_copy = crate::common::of_thread(10, 2);
        assert_eq!(os.copy(own_copy, own(SPACE), Rights::ALL, 0), Ok(()));
        assert_eq!(object_in(os, SPACE), BOOT_TABLES[0]);
    });
}

/// Rule 20: "The entries for the kernel in each AddressSpace are equal to those
/// that boot made, and their back links are 0." The harness compares them after
/// every call. Here a new one takes the RAM of one that died, then 15 at once.
#[test]
fn every_new_address_space_gets_the_kernels_half() {
    check_spaces(|os| {
        for count in [1, 1, 15, 2] {
            make(os, Kind::AddressSpace, count, 10);
            for slot in 10..10 + count {
                let space = object_in(os, slot);
                assert!(
                    (0..256)
                        .step_by(51)
                        .all(|index| os.entry(space, index).is_none())
                );
                let Some(ram) = os.ram() else { continue };
                let bits = crate::common::machine::ODD.tables;
                for (index, value) in bits.kernel {
                    let entry = entry_address(space, u64::try_from(index).unwrap());
                    if value != 0 {
                        assert_eq!(ram.read(entry) & !bits.set_by_processor, value);
                        assert_eq!(ram.read(entry + 4096), 0);
                    }
                }
            }
            assert_eq!(os.revoke(own(crate::common::ROOMY)), Ok(()));
        }
    });
}
