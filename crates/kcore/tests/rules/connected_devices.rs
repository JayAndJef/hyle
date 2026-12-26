//! `connect_device`, and `message_of` on a computer with an IOMMU. See
//! `docs/spec/device-spaces.md`, "Connecting a device" and "Interrupts as messages", and
//! rules 22, 30 and 31 in `docs/spec/invariants.md`.
//!
//! The harness keeps what the IOMMUs were told, and compares it with the model whenever it
//! calls `take_flush`.

use abi::Error;
use kcore::cap::Rights;

use super::driver::{driver_scene, message_for, name, narrow};
use super::make;
use super::scene::SPARE;
use crate::common::model::Kind;
use crate::common::{
    CONNECT_DEVICE, Demand, INTERRUPTS, LINKS, Os, PLACES, PORTS, REFUSED, SPACE, at,
    check_devices, check_devices_with_iommu, own,
};

/// The places of a disk and of a network card.
const DISK: u64 = 24;
const CARD: u64 = 0x100;

/// The slots of two DeviceSpaces.
const FIRST: u64 = 120;
const SECOND: u64 = 121;

/// `connect_device(devices, place, space)`
fn connect_device(os: &mut Os, devices: u64, place: u64, space: u64) -> Result<(), Error> {
    let (result, work) = os.demand(&Demand {
        number: CONNECT_DEVICE,
        arguments: [devices, place, space, 0xbad],
    });
    assert_eq!(work, None);
    result
}

/// Runs a test with the objects of a driver and two DeviceSpaces.
fn check_connected(test: impl Fn(&mut Os)) {
    check_devices_with_iommu(|os| {
        driver_scene(os);
        make(os, Kind::DeviceSpace, 2, FIRST);
        test(os);
    });
}

/// Returns the slot of the kernel's list that a connection has.
fn slot_in_list(connection: u8) -> u64 {
    LINKS + 64 * (2 + u64::from(connection))
}

/// Returns what the IOMMUs know about a place: the top table and the connection.
fn told(os: &mut Os, place: u64) -> Option<(u64, u8)> {
    os.take_flush();
    let place = u16::try_from(place).unwrap();
    os.told().devices.get(&place).copied()
}

/// Returns the place that can send this message.
fn sender(os: &mut Os, number: u64) -> Option<u64> {
    os.take_flush();
    os.told().messages.get(&number).copied().map(u64::from)
}

/// "The kernel keeps a copy of the capability for the DeviceSpace, as a child of the one
/// given. So revoking that one ends the connection, and deleting it does not."
#[test]
fn a_connection_is_a_child_of_the_capability() {
    check_connected(|os| {
        let top = os.cap(at(FIRST)).address;
        assert_eq!(told(os, DISK), None);
        assert_eq!(connect_device(os, PLACES, DISK, FIRST), Ok(()));
        assert_eq!(told(os, DISK), Some((top, 0)));
        assert_eq!(os.children(at(FIRST)), [slot_in_list(0)]);
        assert_eq!(os.cap(slot_in_list(0)).address, top);

        assert_eq!(os.revoke(own(FIRST)), Ok(()));
        assert_eq!(told(os, DISK), None);

        assert_eq!(connect_device(os, PLACES, DISK, FIRST), Ok(()));
        assert_eq!(os.delete(own(FIRST)), Ok(()));
        assert_eq!(told(os, DISK), Some((top, 0)));
        // "With 0 instead of a DeviceSpace, it ends the connection." This was the last
        // capability.
        assert_eq!(connect_device(os, PLACES, DISK, 0), Ok(()));
        assert_eq!(told(os, DISK), None);
        // "That is no error if there is none."
        assert_eq!(connect_device(os, PLACES, DISK, 0), Ok(()));
    });
}

/// "A device has at most one connection. A new `connect_device` replaces the DeviceSpace",
/// and "Several devices can use the same DeviceSpace."
#[test]
fn a_device_has_one_device_space() {
    check_connected(|os| {
        let [first, second] = [FIRST, SECOND].map(|slot| os.cap(at(slot)).address);
        assert_eq!(connect_device(os, PLACES, DISK, FIRST), Ok(()));
        assert_eq!(connect_device(os, PLACES, CARD, FIRST), Ok(()));
        assert_eq!(connect_device(os, PLACES, DISK, SECOND), Ok(()));
        assert_eq!(told(os, DISK), Some((second, 0)));
        assert_eq!(told(os, CARD), Some((first, 1)));
        assert_eq!(os.children(at(FIRST)), [slot_in_list(1)]);
        assert_eq!(os.children(at(SECOND)), [slot_in_list(0)]);
        // The same one again changes nothing.
        assert_eq!(connect_device(os, PLACES, CARD, FIRST), Ok(()));
        assert_eq!(told(os, CARD), Some((first, 1)));
    });
}

/// "A number belongs to at most one device", "When the connection of the device ends, also
/// by `revoke`, it loses its numbers", "A new DeviceSpace for the same device changes
/// nothing about them."
#[test]
fn numbers_follow_the_device() {
    check_connected(|os| {
        let not_connected = Err(Error::NotConnected);
        let give = |os: &mut Os, place| message_for(os, INTERRUPTS, 130, PLACES, place);
        assert_eq!(give(os, DISK), not_connected);
        assert_eq!(connect_device(os, PLACES, DISK, FIRST), Ok(()));
        assert_eq!(connect_device(os, PLACES, CARD, SECOND), Ok(()));
        assert_eq!(sender(os, 130), None);
        assert_eq!(give(os, DISK), Ok((0xfee0_0000, 2)));
        assert_eq!(sender(os, 130), Some(DISK));
        assert_eq!(give(os, CARD), Ok((0xfee0_0000, 2)));
        assert_eq!(sender(os, 130), Some(CARD));
        assert_eq!(connect_device(os, PLACES, CARD, FIRST), Ok(()));
        assert_eq!(sender(os, 130), Some(CARD));
        assert_eq!(os.revoke(own(FIRST)), Ok(()));
        assert_eq!(sender(os, 130), None);
        assert_eq!(give(os, CARD), not_connected);
        assert_eq!(give(os, DISK), not_connected);
        // The next device with this number of a connection does not inherit anything.
        assert_eq!(connect_device(os, PLACES, 7, SECOND), Ok(()));
        assert_eq!(sender(os, 130), None);
    });
}

/// "It keeps them if a capability for the Interrupts is deleted or revoked", and "The
/// connection stays if the capability for the Devices is deleted or revoked."
#[test]
fn a_connection_outlives_the_permissions() {
    check_connected(|os| {
        assert_eq!(narrow(os, PLACES, SPARE, DISK, 1), Ok(()));
        assert_eq!(narrow(os, INTERRUPTS, SPARE + 1, 130, 1), Ok(()));
        assert_eq!(connect_device(os, SPARE, DISK, FIRST), Ok(()));
        let given = message_for(os, SPARE + 1, 130, SPARE, DISK);
        assert_eq!(given, Ok((0xfee0_0000, 2)));
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.revoke(own(INTERRUPTS)), Ok(()));
        assert!(told(os, DISK).is_some());
        assert_eq!(sender(os, 130), Some(DISK));
    });
}

/// The checks of `connect_device` in their order.
#[test]
fn connect_device_checks_in_order() {
    check_connected(|os| {
        assert_eq!(narrow(os, PLACES, SPARE, 16, 16), Ok(()));
        let refused = u64::from(REFUSED[1]);
        for (devices, place, space, error) in [
            (128, 65_536, 128, Error::InvalidSlot),
            (name(50, 1), 65_536, 128, Error::EmptySlot),
            (PLACES, 65_536, 128, Error::InvalidSlot),
            (50, 65_536, 50, Error::EmptySlot),
            (PORTS, 65_536, 50, Error::WrongKind),
            (PLACES, 65_536, 50, Error::OutOfRange),
            (PLACES, 1 << 32 | DISK, 50, Error::OutOfRange),
            (SPARE, 32, 50, Error::OutOfRange),
            (SPARE, 15, 0, Error::OutOfRange),
            (PLACES, refused, 50, Error::InvalidDevice),
            (PLACES, u64::from(REFUSED[0]), 0, Error::InvalidDevice),
            (PLACES, DISK, 50, Error::EmptySlot),
            (PLACES, DISK, SPACE, Error::WrongKind),
        ] {
            let result = connect_device(os, devices, place, space);
            assert_eq!(result, Err(error), "{devices}, {place}, {space}");
        }
        assert_eq!(connect_device(os, SPARE, DISK, FIRST), Ok(()));
        assert_eq!(connect_device(os, PLACES, 65_535, FIRST), Ok(()));
    });
}

/// "At most 64 devices can be connected", and `TooManyDevices` only "if space is not 0" and
/// the device is not one of them.
#[test]
#[cfg_attr(
    miri,
    ignore = "it repeats one call, which other tests make under Miri"
)]
fn at_most_64_devices_are_connected() {
    check_connected(|os| {
        for place in 0x400..0x440 {
            assert_eq!(connect_device(os, PLACES, place, FIRST), Ok(()));
        }
        let too_many = Err(Error::TooManyDevices);
        assert_eq!(connect_device(os, PLACES, DISK, FIRST), too_many);
        assert_eq!(connect_device(os, PLACES, DISK, 0), Ok(()));
        assert_eq!(connect_device(os, PLACES, 0x43f, SECOND), Ok(()));
        assert_eq!(connect_device(os, PLACES, 0x410, 0), Ok(()));
        assert_eq!(connect_device(os, PLACES, DISK, FIRST), Ok(()));
        assert_eq!(connect_device(os, PLACES, CARD, FIRST), too_many);
        // A connection that has ended by `revoke` does not count any more.
        assert_eq!(os.revoke(own(SECOND)), Ok(()));
        assert_eq!(connect_device(os, PLACES, CARD, FIRST), Ok(()));
    });
}

/// "Without an IOMMU, `message_of` checks the same permissions, but needs no connection".
/// `connect_device` returns `NoIommu` after its first check.
#[test]
fn without_an_iommu_there_are_no_connections() {
    check_devices(|os| {
        driver_scene(os);
        for space in [0, 50, SPACE] {
            let result = connect_device(os, PLACES, DISK, space);
            assert_eq!(result, Err(Error::NoIommu));
        }
        let result = connect_device(os, PLACES, 65_536, 0);
        assert_eq!(result, Err(Error::OutOfRange));
        let machine = os.layout.machine;
        let expected = (machine.message_address, machine.first_vector + 130);
        for (devices, place, result) in [
            (PLACES, DISK, Ok(expected)),
            (PLACES, 65_536, Err(Error::OutOfRange)),
            (PORTS, DISK, Err(Error::WrongKind)),
            (50, DISK, Err(Error::EmptySlot)),
            (0, DISK, Err(Error::InvalidSlot)),
        ] {
            assert_eq!(message_for(os, INTERRUPTS, 130, devices, place), result);
        }
    });
}

/// The capability is one like those for Ports: "can be copied, moved and narrowed".
#[test]
fn devices_is_a_permission_like_the_others() {
    check_connected(|os| {
        assert_eq!(os.copy(own(PLACES), own(SPARE), Rights::NONE, 0), Ok(()));
        assert_eq!(narrow(os, SPARE, SPARE + 1, 65_535, 1), Ok(()));
        let beyond = narrow(os, PLACES, SPARE + 2, 65_535, 2);
        assert_eq!(beyond, Err(Error::OutOfRange));
        assert_eq!(os.children(at(PLACES)), [at(SPARE)]);
        assert_eq!(os.revoke(own(PLACES)), Ok(()));
        assert!(os.is_empty(SPARE) && os.is_empty(SPARE + 1));
    });
}
