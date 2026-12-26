//! `map_page`, `map_table`, `unmap`, `copy`, `move`, `delete` and `revoke` on what is mapped for
//! a device that is connected.

use crate::numbers::*;
use crate::os::{GOOD_PAGES, Os, check};

const PAGE_SLOT: u64 = 60;
const SPACE_SLOT: u64 = 70;
const TABLES: u64 = 80;
const ADDRESS: u64 = 0x1000_0000;
const DISK: u16 = 24;
const RW: u64 = READ | WRITE;

/// A device that is connected with an empty DeviceSpace. All addresses are tried from the
/// first moment on. So every table and Page that is mapped later was missing before.
fn connected(os: &mut Os) {
    os.makes(DEVICE_SPACE, SPACE_SLOT);
    os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), SPACE_SLOT]);
}

/// The same with a Page that it can write to. Returns where the Page is.
fn furnished(os: &mut Os) -> u64 {
    connected(os);
    os.makes(PAGE, PAGE_SLOT);
    os.maps_tables(SPACE_SLOT, ADDRESS, TABLES);
    os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, ADDRESS, RW]);
    os.model.object(PAGE_SLOT).unwrap()
}

/// "A new mapping works when `map_page` or `connect_device` returns."
#[test]
fn a_new_mapping_works_at_once() {
    check(|os| {
        let at = furnished(os);
        os.reaches(DISK, ADDRESS + 0x10, at + 0x10, true);
    });
}

/// "Under it are the same PageTables and Pages, with the same four levels." All addresses that
/// are not refused can be used, also the first and the last one.
#[test]
fn every_address_that_is_not_refused_can_be_used() {
    check(|os| {
        connected(os);
        let mut tables = TABLES;
        for (slot, address) in (PAGE_SLOT..).zip(GOOD_PAGES) {
            os.makes(PAGE, slot);
            tables += os.maps_tables(SPACE_SLOT, address, tables);
            os.does(DELETE, &[tables]);
            os.does(MAP_PAGE, &[slot, SPACE_SLOT, address, RW]);
            let at = os.model.object(slot).unwrap();
            os.reaches(DISK, address, at, true);
        }
    });
}

/// "`access`: Read and Write."
#[test]
fn a_device_writes_only_where_it_may() {
    check(|os| {
        let at = furnished(os);
        os.does(UNMAP, &[PAGE_SLOT]);
        os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, ADDRESS, READ]);
        os.reaches(DISK, ADDRESS, at, false);
        // And back, with nothing between them but the calls.
        os.does(UNMAP, &[PAGE_SLOT]);
        os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, ADDRESS, RW]);
        os.reaches(DISK, ADDRESS, at, true);
        // The right of the capability counts too.
        os.does(COPY, &[PAGE_SLOT, 61, READ, 0]);
        let next = ADDRESS + 0x1000;
        assert_eq!(
            os.call(MAP_PAGE, &[61, SPACE_SLOT, next, RW]),
            INVALID_ACCESS
        );
        os.does(MAP_PAGE, &[61, SPACE_SLOT, next, READ]);
        os.reaches(DISK, next, at, false);
    });
}

/// "When `unmap`, `delete`, `revoke` or `connect_device` returns, the device cannot use the old
/// mapping any more."
#[test]
fn an_old_mapping_ends_at_once() {
    check(|os| {
        let at = furnished(os);
        os.does(UNMAP, &[PAGE_SLOT]);
        os.is_blocked(DISK, ADDRESS);

        os.does(COPY, &[PAGE_SLOT, 61, RW, 0]);
        os.does(MAP_PAGE, &[61, SPACE_SLOT, ADDRESS, RW]);
        os.does(DELETE, &[61]);
        os.is_blocked(DISK, ADDRESS);

        os.does(COPY, &[PAGE_SLOT, 61, RW, 0]);
        os.does(MAP_PAGE, &[61, SPACE_SLOT, ADDRESS, RW]);
        os.does(REVOKE, &[PAGE_SLOT]);
        os.is_blocked(DISK, ADDRESS);

        os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, ADDRESS, RW]);
        os.reaches(DISK, ADDRESS, at, true);
        os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), 0]);
        os.is_blocked(DISK, ADDRESS);
    });
}

/// One Page takes the place of another one.
#[test]
fn an_address_gets_another_page() {
    check(|os| {
        furnished(os);
        os.makes(PAGE, 61);
        let new = os.model.object(61).unwrap();
        os.does(DELETE, &[PAGE_SLOT]);
        os.does(MAP_PAGE, &[61, SPACE_SLOT, ADDRESS, READ]);
        os.reaches(DISK, ADDRESS, new, false);
    });
}

/// "One capability has one mapping, as always. A driver and its device both need the Page, so
/// the server that maps it uses two copies of the capability."
#[test]
fn a_driver_and_its_device_share_a_page() {
    check(|os| {
        let at = furnished(os);
        os.makes(ADDRESS_SPACE, 71);
        os.maps_tables(71, ADDRESS, TABLES + 3);
        let program = [PAGE_SLOT, 71, ADDRESS, READ];
        assert_eq!(os.call(MAP_PAGE, &program), ALREADY_MAPPED);
        os.does(COPY, &[PAGE_SLOT, 61, RW | EXTRA, 0]);
        // What a program may do is still allowed for a program.
        os.does(MAP_PAGE, &[61, 71, ADDRESS, RW | EXTRA]);
        os.reaches(DISK, ADDRESS, at, true);
        os.does(UNMAP, &[61]);
        os.reaches(DISK, ADDRESS, at, true);
    });
}

/// "Moving a capability keeps its mapping."
#[test]
fn moving_keeps_a_mapping() {
    check(|os| {
        let at = furnished(os);
        os.does(MOVE, &[PAGE_SLOT, 65]);
        os.does(MOVE, &[TABLES + 1, 90]);
        os.does(MOVE, &[SPACE_SLOT, 91]);
        os.reaches(DISK, ADDRESS, at, true);
        os.does(UNMAP, &[65]);
        os.is_blocked(DISK, ADDRESS);
        os.does(MAP_PAGE, &[65, 91, ADDRESS, READ]);
        os.does(UNMAP, &[90]);
        os.is_blocked(DISK, ADDRESS);
    });
}

/// "What lies deeper stays where it is." For each level, `unmap` and `delete`.
#[test]
fn a_table_takes_away_what_is_below_it() {
    for level in [3, 2, 1] {
        for call in [UNMAP, DELETE] {
            check(|os| {
                let at = furnished(os);
                let table = TABLES + 3 - level;
                os.does(call, &[table]);
                os.is_blocked(DISK, ADDRESS);
                if level == 1 {
                    // The Page itself was unmapped.
                    if call == DELETE {
                        os.makes(PAGE_TABLE, table);
                    }
                    os.does(MAP_TABLE, &[table, SPACE_SLOT, ADDRESS]);
                    os.is_blocked(DISK, ADDRESS);
                    os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, ADDRESS, READ]);
                    os.reaches(DISK, ADDRESS, at, false);
                    return;
                }
                // The one below is unmapped, but still holds something.
                let below = table + 1;
                let again = [below, SPACE_SLOT, ADDRESS];
                assert_eq!(os.call(MAP_TABLE, &again), TABLE_NOT_EMPTY);
                os.does(UNMAP, &[below]);
                if call == DELETE {
                    os.makes(PAGE_TABLE, table);
                }
                os.does(MAP_TABLE, &[table, SPACE_SLOT, ADDRESS]);
                os.does(MAP_TABLE, &again);
                os.is_blocked(DISK, ADDRESS);
            });
        }
    }
}

/// A PageTable that has served a program serves a device afterwards, and the other way round.
/// The entries have another form then (rule 19).
#[test]
fn a_table_can_change_its_reader() {
    check(|os| {
        let at = furnished(os);
        os.makes(ADDRESS_SPACE, 71);
        for table in [TABLES + 2, TABLES + 1, TABLES] {
            os.does(UNMAP, &[table]);
        }
        for (space, access) in [(71, RW | EXTRA), (SPACE_SLOT, RW)] {
            for table in [TABLES, TABLES + 1, TABLES + 2] {
                os.does(MAP_TABLE, &[table, space, ADDRESS]);
            }
            os.does(MAP_PAGE, &[PAGE_SLOT, space, ADDRESS, access]);
            if space == SPACE_SLOT {
                os.reaches(DISK, ADDRESS, at, true);
            } else {
                os.is_blocked(DISK, ADDRESS);
            }
            for table in [TABLES + 2, TABLES + 1, TABLES] {
                os.does(UNMAP, &[table]);
            }
        }
        os.is_blocked(DISK, ADDRESS);
    });
}

/// "Until its turn comes, a capability in a dying container still counts." That goes for a
/// mapping and for a connection.
#[test]
fn what_lies_in_a_dying_table_counts_until_it_is_emptied() {
    check(|os| {
        let at = furnished(os);
        os.does(RETYPE, &[POOL, CAP_TABLE, 9, 1, 40]);
        let inner = |slot: u64| 40 << 32 | slot;
        os.does(MOVE, &[PAGE_SLOT, inner(1)]);
        os.does(COPY, &[SPACE_SLOT, inner(2), 0, 0]);
        os.does(CONNECT_DEVICE, &[DEVICES, 25, inner(2)]);
        os.does(DELETE, &[40]);
        os.reaches(DISK, ADDRESS, at, true);
        os.reaches(25, ADDRESS, at, true);
        os.sweep();
        os.is_blocked(DISK, ADDRESS);
        // Emptying deletes a capability, and does not revoke it. So the connection stays.
        assert_eq!(os.model.connected(), [DISK, 25]);
        os.does(REVOKE, &[SPACE_SLOT]);
        assert_eq!(os.model.connected(), []);
    });
}

/// A long `revoke` that stops after each step. Between two runs, other programs can run, and
/// the IOMMU must know what has happened so far.
#[test]
fn a_revoke_that_stops_halfway_leaves_nothing_open() {
    check(|os| {
        furnished(os);
        os.does(COPY, &[SPACE_SLOT, 71, 0, 0]);
        os.does(CONNECT_DEVICE, &[DEVICES, 25, 71]);
        for number in 0..4 {
            let slot = 61 + number;
            let address = ADDRESS + 0x1000 * (number + 1);
            os.does(COPY, &[PAGE_SLOT, slot, RW, 0]);
            os.does(MAP_PAGE, &[slot, SPACE_SLOT, address, RW]);
        }
        assert_eq!(os.call_with(REVOKE, &[POOL], 1), 0);
        os.is_blocked(DISK, ADDRESS);
        assert_eq!(os.model.connected(), []);
    });
}

/// "A dying object […] still counts as a child of the Untyped it was made from, and that Untyped
/// cannot be reset", also if it is an empty CapTable. So the next object does not lie where a
/// device had its table a moment ago. This matters for physical addresses in the other tests.
#[test]
fn a_dying_table_holds_back_its_ram() {
    check(|os| {
        os.does(RETYPE, &[POOL, UNTYPED, 16, 1, 50]);
        os.does(RETYPE, &[50, CAP_TABLE, 9, 1, 40]);
        let start = os.model.object(40).unwrap();
        os.does(DELETE, &[40]);
        os.does(RETYPE, &[50, PAGE, 0, 1, PAGE_SLOT]);
        assert_eq!(os.model.object(PAGE_SLOT), Some(start + 0x1000));
        os.does(DELETE, &[PAGE_SLOT]);
        os.sweep();
        os.does(RETYPE, &[50, PAGE, 0, 1, PAGE_SLOT]);
        assert_eq!(os.model.object(PAGE_SLOT), Some(start));
    });
}
