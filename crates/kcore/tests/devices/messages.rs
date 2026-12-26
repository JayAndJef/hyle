//! "Interrupts as messages", one test for each statement.

use std::collections::BTreeSet;

use crate::numbers::*;
use crate::os::{Os, check, check_on};
use crate::paper::Paper;
use crate::unit::{Outcome, Sent};

const SPACE_SLOT: u64 = 70;
const DISK: u16 = 24;
const OTHER: u16 = 25;

fn connected(os: &mut Os) {
    os.makes(DEVICE_SPACE, SPACE_SLOT);
    for place in [DISK, OTHER] {
        os.does(CONNECT_DEVICE, &[DEVICES, place.into(), SPACE_SLOT]);
    }
}

fn gives(os: &mut Os, number: u64, place: u16) {
    os.does(MESSAGE_OF, &[INTERRUPTS, number, DEVICES, place.into()]);
}

/// "A device can send only the interrupts that were given to it."
#[test]
fn a_device_sends_what_it_was_given() {
    check(|os| {
        connected(os);
        gives(os, 129, DISK);
        os.can_send(DISK, 129, true);
        os.can_send(OTHER, 129, false);
        gives(os, 175, OTHER);
        os.can_send(DISK, 175, false);
        os.can_send(OTHER, 175, true);
        // A second time changes nothing, not even the answer.
        let before = os.last_message;
        gives(os, 175, OTHER);
        assert_eq!(os.last_message, before);
        os.can_send(OTHER, 175, true);
    });
}

/// "A number belongs to at most one device. If it belonged to another one, that one cannot send
/// it any more when the call returns."
#[test]
fn a_number_belongs_to_one_device() {
    check(|os| {
        connected(os);
        gives(os, 129, DISK);
        let old = os.last_message;
        gives(os, 129, OTHER);
        os.can_send(OTHER, 129, true);
        os.can_send(DISK, 129, false);
        // Also with what it was told at first.
        let sent = os.message(DISK, old);
        assert!(sent.iter().all(|sent| *sent == Sent::Blocked));
        gives(os, 129, DISK);
        os.can_send(DISK, 129, true);
    });
}

/// "When the connection of the device ends, also by `revoke`, it loses its numbers."
#[test]
fn a_device_loses_its_numbers_with_its_connection() {
    check(|os| {
        for is_revoked in [false, true] {
            os.does(RETYPE, &[POOL, DEVICE_SPACE, 0, 1, SPACE_SLOT]);
            os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), SPACE_SLOT]);
            gives(os, 128, DISK);
            gives(os, 130, DISK);
            if is_revoked {
                os.does(REVOKE, &[SPACE_SLOT]);
            } else {
                os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), 0]);
            }
            os.can_send(DISK, 128, false);
            // A new connection does not bring them back.
            os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), SPACE_SLOT]);
            os.can_send(DISK, 128, false);
            os.can_send(DISK, 130, false);
            os.does(REVOKE, &[SPACE_SLOT]);
            os.does(DELETE, &[SPACE_SLOT]);
        }
    });
}

/// "It keeps them if a capability for the Interrupts is deleted or revoked."
#[test]
fn a_number_outlives_the_permission() {
    check(|os| {
        connected(os);
        os.does(NARROW, &[INTERRUPTS, 20, 140, 2]);
        os.does(NARROW, &[DEVICES, 21, DISK.into(), 1]);
        os.does(MESSAGE_OF, &[20, 141, 21, DISK.into()]);
        os.does(DELETE, &[20]);
        os.does(REVOKE, &[INTERRUPTS]);
        os.does(REVOKE, &[DEVICES]);
        os.can_send(DISK, 141, true);
    });
}

/// "A new DeviceSpace for the same device changes nothing about them."
#[test]
fn a_new_space_keeps_the_numbers() {
    check(|os| {
        connected(os);
        gives(os, 131, DISK);
        os.makes(DEVICE_SPACE, 71);
        os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), 71]);
        os.can_send(DISK, 131, true);
        // Deleting the capability ends nothing either.
        os.does(DELETE, &[71]);
        os.can_send(DISK, 131, true);
    });
}

/// "48, for all devices together." So one device can have all of them, too.
#[test]
fn one_device_can_have_all_numbers() {
    check(|os| {
        connected(os);
        for number in FIRST_MESSAGE..AFTER_MESSAGES {
            gives(os, number, DISK);
        }
        for number in FIRST_MESSAGE..AFTER_MESSAGES {
            os.can_send(DISK, number, true);
            os.can_send(OTHER, number, false);
        }
        os.does(CONNECT_DEVICE, &[DEVICES, DISK.into(), 0]);
        for number in FIRST_MESSAGE..AFTER_MESSAGES {
            os.can_send(DISK, number, false);
        }
    });
}

/// "Without an IOMMU, `message_of` checks the same permissions, but needs no connection." And
/// DeviceSpaces can be made and filled, because no page says that they cannot.
#[test]
fn a_computer_without_an_iommu() {
    check_on(&Scene::without_iommu(), |os| {
        gives(os, 128, DISK);
        gives(os, 128, OTHER);
        gives(os, 175, 0xffff);
        let connect = |space| [DEVICES, DISK.into(), space];
        assert_eq!(os.call(CONNECT_DEVICE, &connect(0)), NO_IOMMU);
        os.makes(DEVICE_SPACE, SPACE_SLOT);
        os.makes(PAGE, 60);
        os.maps_tables(SPACE_SLOT, 0x1000_0000, 80);
        os.does(MAP_PAGE, &[60, SPACE_SLOT, 0x1000_0000, READ | WRITE]);
        assert_eq!(os.call(CONNECT_DEVICE, &connect(SPACE_SLOT)), NO_IOMMU);
        os.does(DELETE, &[81]);
        os.does(UNMAP, &[82]);
        os.does(MAP_TABLE, &[82, SPACE_SLOT, 0x1000_0000]);
        os.does(REVOKE, &[POOL]);
        // The checks of both permissions.
        os.does(NARROW, &[DEVICES, 21, DISK.into(), 1]);
        let other = [INTERRUPTS, 128, 21, OTHER.into()];
        assert_eq!(os.call(MESSAGE_OF, &other), OUT_OF_RANGE);
    });
}

/// "Some parts of the chipset have the same place as an interrupt controller. They can send any
/// interrupt, but not reach RAM, and nobody can connect them."
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_interrupt_controller_sends_everything_and_reaches_nothing() {
    let (entry, empty) = crate::real::controller();
    let mut paper = Paper::new(entry, Vec::new());
    let ram = |at: u64| (empty..empty + 4096).contains(&at).then_some(0);
    for address in [0, 0x1000_0000, 0x7f_ffff_f000, 1 << 48] {
        for is_write in [false, true] {
            let outcomes = paper.access(&ram, Scene::CONTROLLER, address, is_write);
            assert_eq!(outcomes, BTreeSet::from([Outcome::Blocked]), "{address:#x}");
        }
    }
    let sent = paper.message(&ram, Scene::CONTROLLER, MESSAGE_START, 0x30);
    assert_eq!(sent, BTreeSet::from([Sent::Unchecked]));
}
