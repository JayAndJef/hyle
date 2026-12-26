//! "Connecting a device" and "DeviceSpaces", one test for each statement.

use crate::numbers::*;
use crate::os::{Os, check};

const PAGE_SLOT: u64 = 60;
const FIRST: u64 = 70;
const SECOND: u64 = 71;
const TABLES: u64 = 80;
const ADDRESS: u64 = 0x1000_0000;
/// Two devices.
const DISK: u16 = 24;
const OTHER: u16 = 25;

/// A DeviceSpace in slot `space`, with a new Page in slot `page` at [`ADDRESS`]. Returns where
/// the Page is.
fn furnish(os: &mut Os, space: u64, page: u64, tables: u64) -> u64 {
    os.makes(DEVICE_SPACE, space);
    os.makes(PAGE, page);
    os.maps_tables(space, ADDRESS, tables);
    os.does(MAP_PAGE, &[page, space, ADDRESS, READ | WRITE]);
    os.model.object(page).unwrap()
}

fn connect(os: &mut Os, place: u16, space: u64) {
    os.does(CONNECT_DEVICE, &[DEVICES, place.into(), space]);
}

/// "Each device is blocked as long as it is not connected." And "a device that gives this place
/// in its accesses reaches what is mapped there, and nothing else".
#[test]
fn a_device_reaches_what_is_mapped_in_its_space() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        os.is_blocked(DISK, ADDRESS);
        connect(os, DISK, FIRST);
        os.reaches(DISK, ADDRESS + 0xfff, at + 0xfff, true);
        os.is_blocked(DISK, ADDRESS + 0x1000);
        os.is_blocked(DISK, at);
        os.is_blocked(OTHER, ADDRESS);
    });
}

/// "A new `connect_device` replaces the DeviceSpace." Both spaces have other tables, so nothing
/// of the first may be left.
#[test]
fn a_new_connection_replaces_the_old_one() {
    check(|os| {
        let old = furnish(os, FIRST, PAGE_SLOT, TABLES);
        let new = furnish(os, SECOND, PAGE_SLOT + 1, TABLES + 3);
        connect(os, DISK, FIRST);
        os.reaches(DISK, ADDRESS, old, true);
        connect(os, DISK, SECOND);
        os.reaches(DISK, ADDRESS, new, true);
        // The first one still works for others, and again for this device.
        connect(os, OTHER, FIRST);
        os.reaches(OTHER, ADDRESS, old, true);
        connect(os, DISK, FIRST);
        os.reaches(DISK, ADDRESS, old, true);
    });
}

/// "With 0 instead of a DeviceSpace, it ends the connection." And "that is no error if there is
/// none".
#[test]
fn zero_ends_a_connection() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        connect(os, DISK, 0);
        connect(os, DISK, FIRST);
        connect(os, OTHER, FIRST);
        connect(os, DISK, 0);
        os.is_blocked(DISK, ADDRESS);
        os.reaches(OTHER, ADDRESS, at, true);
        connect(os, DISK, 0);
    });
}

/// "Several devices can use the same DeviceSpace." A change must reach all of them.
#[test]
fn devices_share_a_space() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        for place in [DISK, OTHER, 0xffff] {
            connect(os, place, FIRST);
        }
        os.does(UNMAP, &[PAGE_SLOT]);
        for place in [DISK, OTHER, 0xffff] {
            os.is_blocked(place, ADDRESS);
        }
        os.does(MAP_PAGE, &[PAGE_SLOT, FIRST, ADDRESS + 0x1000, READ]);
        for place in [DISK, OTHER, 0xffff] {
            os.reaches(place, ADDRESS + 0x1000, at, false);
        }
    });
}

/// "*Revoking* that one ends the connection, and *deleting* it does not."
#[test]
fn deleting_keeps_a_connection_and_revoking_ends_it() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        connect(os, DISK, FIRST);
        os.does(REVOKE, &[FIRST]);
        os.is_blocked(DISK, ADDRESS);
        connect(os, DISK, FIRST);
        // The copy in the kernel's list keeps the DeviceSpace alive, with all that is in it.
        os.does(DELETE, &[FIRST]);
        os.reaches(DISK, ADDRESS, at, true);
        // Nobody can name it now, but it still comes from the Untyped.
        os.does(UNMAP, &[PAGE_SLOT]);
        os.is_blocked(DISK, ADDRESS);
        os.does(REVOKE, &[POOL]);
        assert_eq!(os.model.connected(), []);
    });
}

/// The connection is a child of the capability that was given, and not of another one for the
/// same DeviceSpace.
#[test]
fn a_connection_ends_with_the_copy_that_was_given() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        os.does(COPY, &[FIRST, SECOND, 0, 0]);
        os.does(COPY, &[FIRST, 72, 0, 0]);
        connect(os, DISK, SECOND);
        connect(os, OTHER, 72);
        os.does(REVOKE, &[SECOND]);
        os.is_blocked(DISK, ADDRESS);
        os.reaches(OTHER, ADDRESS, at, true);
        // Moving changes nothing.
        os.does(MOVE, &[72, 73]);
        os.does(REVOKE, &[73]);
        os.is_blocked(OTHER, ADDRESS);
    });
}

/// If the last capability is the kernel's, the DeviceSpace ends with the connection, and what
/// is in it is unmapped.
#[test]
fn a_space_dies_with_its_last_connection() {
    check(|os| {
        furnish(os, FIRST, PAGE_SLOT, TABLES);
        connect(os, DISK, FIRST);
        connect(os, OTHER, FIRST);
        os.does(DELETE, &[FIRST]);
        connect(os, DISK, 0);
        os.makes(DEVICE_SPACE, SECOND);
        // The table of level 3 is still mapped.
        assert_eq!(os.call(MAP_TABLE, &[TABLES, SECOND, 0]), ALREADY_MAPPED);
        connect(os, OTHER, 0);
        assert_eq!(os.call(MAP_TABLE, &[TABLES, SECOND, 0]), TABLE_NOT_EMPTY);
        os.does(UNMAP, &[TABLES]);
        os.does(MAP_TABLE, &[TABLES, SECOND, 0]);
    });
}

/// "The connection stays if the capability for the Devices is deleted or revoked."
#[test]
fn a_connection_outlives_the_permission() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        os.does(NARROW, &[DEVICES, 20, DISK.into(), 1]);
        os.does(CONNECT_DEVICE, &[20, DISK.into(), FIRST]);
        os.does(DELETE, &[20]);
        os.reaches(DISK, ADDRESS, at, true);
        os.does(REVOKE, &[DEVICES]);
        os.reaches(DISK, ADDRESS, at, true);
    });
}

/// "At most 64 devices can be connected", "also for places without a device". "The device is
/// connected already, or fewer than 64 are." "A connection that has ended in this way does not
/// count any more."
#[test]
fn sixty_four_devices_can_be_connected() {
    check(|os| {
        let at = furnish(os, FIRST, PAGE_SLOT, TABLES);
        os.does(COPY, &[FIRST, SECOND, 0, 0]);
        connect(os, DISK, SECOND);
        for place in 0..63 {
            connect(os, 0x100 + place, FIRST);
        }
        let one_more = [DEVICES, 0xffff, FIRST];
        assert_eq!(os.call(CONNECT_DEVICE, &one_more), TOO_MANY_DEVICES);
        // One that is connected already, and 0.
        connect(os, DISK, SECOND);
        connect(os, 0xffff, 0);
        // The connection with number 0 becomes free.
        os.does(REVOKE, &[SECOND]);
        connect(os, 0xffff, FIRST);
        os.reaches(0xffff, ADDRESS, at, true);
        os.is_blocked(DISK, ADDRESS);
        let again = [DEVICES, DISK.into(), FIRST];
        assert_eq!(os.call(CONNECT_DEVICE, &again), TOO_MANY_DEVICES);
        connect(os, 0x120, 0);
        connect(os, DISK, FIRST);
        os.does(REVOKE, &[FIRST]);
        assert_eq!(os.model.connected(), []);
    });
}

/// A place gets the connection that another one has had. Nothing of the first may be left.
#[test]
fn a_connection_is_used_again_for_another_device() {
    check(|os| {
        furnish(os, FIRST, PAGE_SLOT, TABLES);
        let new = furnish(os, SECOND, PAGE_SLOT + 1, TABLES + 3);
        connect(os, DISK, FIRST);
        os.does(MESSAGE_OF, &[INTERRUPTS, 128, DEVICES, DISK.into()]);
        connect(os, DISK, 0);
        connect(os, OTHER, SECOND);
        os.reaches(OTHER, ADDRESS, new, true);
        os.can_send(OTHER, 128, false);
        os.is_blocked(DISK, ADDRESS);
    });
}

/// "Whoever makes a DeviceSpace needs no permission for that. It has an effect only when a
/// device is connected with it."
#[test]
fn a_space_without_a_device_changes_nothing() {
    check(|os| {
        furnish(os, FIRST, PAGE_SLOT, TABLES);
        os.does(UNMAP, &[PAGE_SLOT]);
        os.does(REVOKE, &[POOL]);
    });
}

/// The RAM of what a device has used can be used again at once, also for tables.
#[test]
fn ram_is_used_again() {
    check(|os| {
        os.does(RETYPE, &[POOL, UNTYPED, 17, 1, 50]);
        for round in 0..4 {
            os.does(RETYPE, &[50, DEVICE_SPACE, 0, 1, FIRST]);
            os.does(RETYPE, &[50, PAGE, 0, 1 + round, PAGE_SLOT]);
            os.does(RETYPE, &[50, PAGE_TABLE, 0, 3, TABLES]);
            for table in 0..3 {
                os.does(MAP_TABLE, &[TABLES + table, FIRST, ADDRESS]);
            }
            os.does(MAP_PAGE, &[PAGE_SLOT, FIRST, ADDRESS, READ | WRITE]);
            connect(os, DISK, FIRST);
            let at = os.model.object(PAGE_SLOT).unwrap();
            os.reaches(DISK, ADDRESS, at, true);
            os.does(REVOKE, &[50]);
            os.is_blocked(DISK, ADDRESS);
        }
    });
}
