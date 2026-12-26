//! Device memory: how it becomes Pages, and how those are mapped. See
//! `docs/spec/devices.md`, "Device memory".
//!
//! In these tests, device memory lies outside of the RAM that the core can reach, and any
//! access there stops it. So every test here also checks that "the kernel never reads,
//! writes or clears device memory".

use abi::Error;
use kcore::cap::Rights;

use super::scene::{ENDPOINT, SPARE, TARGET, message, recv, scene, send, succeeds, waits};
use super::{ADDRESS, READ, READ_WRITE, look_up, make, map_three_tables, object_in};
use crate::common::model::{Access, By, Entry, Kind, indices};
use crate::common::{
    DEVICE, DEVICE_START, HUGE, HUGE_START, Os, SPACE, at, check, check_messages, own, some,
};

/// Makes a Page of device memory in a slot, and tables for [`ADDRESS`] in the slots 60 to
/// 62. Returns the address of the Page.
fn device_page(os: &mut Os, slot: u64) -> u64 {
    make(os, Kind::PageTable, 3, 60);
    map_three_tables(os, 60, SPACE, ADDRESS);
    let made = os.retype(own(DEVICE), Kind::Page, 0, 1, own(slot));
    assert_eq!(made, Ok(()));
    object_in(os, slot)
}

/// "It can turn them into Pages and map those like others", with every access.
#[test]
fn device_memory_is_mapped_without_caching() {
    check_messages(|os| {
        let page = device_page(os, 10);
        make(os, Kind::Page, 1, 11);
        let ram = object_in(os, 11);
        let lowest = object_in(os, 62);
        let index = indices(ADDRESS)[3];
        let format = os.layout.machine.tables;
        for (position, access) in some([1, 3, 5, 7].into_iter().enumerate()) {
            let access = Rights::from_bits(access);
            assert_eq!(os.map_page(10, SPACE, ADDRESS, access), Ok(()));
            assert_eq!(os.map_page(11, SPACE, ADDRESS + 0x1000, access), Ok(()));
            for (index, slot, leads_to, device) in
                [(index, 10, page, true), (index + 1, 11, ram, false)]
            {
                let expected = Entry {
                    leads_to,
                    access: Access::Page {
                        write: access.write,
                        execute: access.extra,
                    },
                    device,
                    combine: false,
                    device_level: None,
                    by: By::Slot(at(slot)),
                };
                assert_eq!(os.entry(lowest, index), Some(expected));
                // The same in numbers: "`TableFormat` gets the bits for a Page of device
                // memory, which `page_entry` adds."
                if let Some(memory) = os.ram() {
                    let extra = if device { format.device } else { 0 };
                    let value = memory.read(lowest + 8 * index) & !format.set_by_processor;
                    assert_eq!(value, leads_to | format.pages[position] | extra);
                }
                assert_eq!(os.unmap(slot), Ok(()));
                assert_eq!(os.entry(lowest, index), None);
            }
        }
        let space = object_in(os, SPACE);
        assert_eq!(os.map_page(10, SPACE, ADDRESS, READ), Ok(()));
        assert_eq!(look_up(os, space, ADDRESS), Some(DEVICE_START));
    });
}

/// "Bit 3 of `access` is Combine": the entry has other bits then, and the same access.
/// "It is no right, so every capability for such a Page allows it."
#[test]
fn device_memory_can_be_mapped_with_combine() {
    check_messages(|os| {
        let page = device_page(os, 10);
        assert_eq!(os.copy(own(10), own(11), READ, 0), Ok(()));
        let lowest = object_in(os, 62);
        let index = indices(ADDRESS)[3];
        let format = os.layout.machine.tables;
        for (slot, access, position) in [(10, READ_WRITE, 1), (11, READ, 0)] {
            assert_eq!(os.map_combining(slot, SPACE, ADDRESS, access), Ok(()));
            let expected = Entry {
                leads_to: page,
                access: Access::Page {
                    write: access.write,
                    execute: false,
                },
                device: true,
                combine: true,
                device_level: None,
                by: By::Slot(at(slot)),
            };
            assert_eq!(os.entry(lowest, index), Some(expected));
            if let Some(memory) = os.ram() {
                let value = memory.read(lowest + 8 * index) & !format.set_by_processor;
                assert_eq!(value, page | format.pages[position] | format.combine);
            }
            assert_eq!(os.unmap(slot), Ok(()));
        }
    });
}

/// "If `access` has the bit for Combine, the Page is device memory: `InvalidAccess`", in
/// check 3, so after both slots and before check 4.
#[test]
fn ram_cannot_be_mapped_with_combine() {
    check_messages(|os| {
        device_page(os, 10);
        make(os, Kind::Page, 1, 11);
        let map = |os: &mut Os, space| os.map_combining(11, space, ADDRESS, READ);
        assert_eq!(map(os, 10), Err(Error::WrongKind));
        assert_eq!(map(os, SPACE), Err(Error::InvalidAccess));
        assert_eq!(os.map_page(11, SPACE, ADDRESS, READ), Ok(()));
        assert_eq!(map(os, SPACE), Err(Error::InvalidAccess));
        assert_eq!(
            os.map_combining(10, SPACE, ADDRESS, READ),
            Err(Error::AddressInUse)
        );
    });
}

/// The other checks of `map_page` are the same for device memory.
#[test]
fn a_device_page_is_checked_like_others() {
    check_messages(|os| {
        device_page(os, 10);
        assert_eq!(os.copy(own(10), own(11), READ, 0), Ok(()));
        let far = ADDRESS << 1;
        let map = |os: &mut Os, slot, address, access| os.map_page(slot, SPACE, address, access);
        let writable = map(os, 11, far, READ_WRITE);
        assert_eq!(writable, Err(Error::InvalidAccess));
        assert_eq!(map(os, 11, far, READ), Err(Error::NoPageTable));
        assert_eq!(map(os, 11, ADDRESS, READ), Ok(()));
        assert_eq!(map(os, 11, far, READ), Err(Error::AlreadyMapped));
        assert_eq!(map(os, 10, ADDRESS, READ), Err(Error::AddressInUse));
    });
}

/// Each capability has a mapping of its own, and deleting or revoking one ends it. Then
/// old translations must go, as for RAM.
#[test]
fn a_mapping_of_device_memory_ends_like_others() {
    check_messages(|os| {
        let page = device_page(os, 10);
        assert_eq!(os.copy(own(10), own(11), READ, 0), Ok(()));
        let addresses = [ADDRESS, ADDRESS + 0x3000];
        for (slot, address) in [10, 11].into_iter().zip(addresses) {
            assert_eq!(os.map_page(slot, SPACE, address, READ), Ok(()));
        }
        let space = object_in(os, SPACE);
        for address in addresses {
            assert_eq!(look_up(os, space, address), Some(page));
        }
        assert_eq!(os.move_cap(own(11), own(12)), Ok(()));
        os.take_flush();
        assert_eq!(os.revoke(own(10)), Ok(()));
        assert!(os.take_flush());
        assert_eq!(look_up(os, space, addresses[1]), None);
        assert_eq!(os.delete(own(10)), Ok(()));
        assert!(os.take_flush());
        assert_eq!(look_up(os, space, addresses[0]), None);
        // The same memory can be used again, and is still not cleared.
        let made = os.retype(own(DEVICE), Kind::Page, 0, 4, own(20));
        assert_eq!(made, Ok(()));
        assert_eq!(os.map_page(20, SPACE, ADDRESS, READ_WRITE), Ok(()));
        assert_eq!(look_up(os, space, ADDRESS), Some(page));
    });
}

/// "`retype` hands out addresses in order, so a server can split an Untyped into halves
/// until it has the right piece." Here the Page at 0x2000 after the start.
#[test]
fn a_server_can_find_the_right_piece() {
    check(|os| {
        // 16 KiB into 2 × 8 KiB, and the second one into 2 × 4 KiB.
        let made = os.retype(own(DEVICE), Kind::Untyped, 13, 2, own(10));
        assert_eq!(made, Ok(()));
        let starts = [10, 11].map(|slot| object_in(os, slot));
        assert_eq!(starts, [DEVICE_START, DEVICE_START + 0x2000]);
        assert_eq!(os.retype(own(11), Kind::Page, 0, 1, own(12)), Ok(()));
        let page = os.cap(at(12));
        assert_eq!((page.address, page.device), (DEVICE_START + 0x2000, true));
        // From 2^47 bytes down to one Page at a chosen place: 0x1234_5678_9000 after the
        // start. In each step, the wanted half becomes the next Untyped.
        let wanted = HUGE_START + 0x1234_5678_9000;
        let mut source = HUGE;
        for bits in (12..47).rev() {
            let (first, second) = (20 + 2 * (bits % 2), 21 + 2 * (bits % 2));
            // The pieces of the step before the last are not needed any more, only their
            // memory.
            for slot in [first, second] {
                assert_eq!(os.delete(own(slot)), Ok(()));
            }
            let made = os.retype(own(source), Kind::Untyped, bits, 2, own(first));
            assert_eq!(made, Ok(()));
            let half = object_in(os, second);
            source = if wanted < half { first } else { second };
        }
        assert_eq!(os.retype(own(source), Kind::Page, 0, 1, own(13)), Ok(()));
        assert_eq!(object_in(os, 13), wanted);
        assert!(os.cap(at(13)).device);
    });
}

/// Check 3 of `retype`, also for an Untyped that was made from device memory.
#[test]
fn no_kernel_object_lies_in_device_memory() {
    check(|os| {
        let made = os.retype(own(DEVICE), Kind::Untyped, 13, 1, own(10));
        assert_eq!(made, Ok(()));
        for (kind, size) in [
            (Kind::CapTable, 7),
            (Kind::Thread, 0),
            (Kind::Endpoint, 0),
            (Kind::Notification, 0),
            (Kind::Reply, 0),
            (Kind::PageTable, 0),
            (Kind::AddressSpace, 0),
        ] {
            let made = os.retype(own(10), kind, size, 1, own(11));
            assert_eq!(made, Err(Error::DeviceMemory));
        }
        // The kernel does not look into it either.
        assert_eq!(os.retype(own(10), Kind::Page, 0, 1, own(11)), Ok(()));
        let mut byte = [0];
        let read = os.read_page(own(11), 0, &mut byte);
        assert_eq!(read, Err(Error::DeviceMemory));
        let written = os.write_page(own(11), 0, &byte);
        assert_eq!(written, Err(Error::DeviceMemory));
    });
}

/// A server can hand a Page of device memory to a driver, with fewer rights.
#[test]
fn a_device_page_can_be_sent() {
    check_messages(|os| {
        let [server, client, _] = scene(os);
        let page = device_page(os, SPARE);
        assert_eq!(os.copy(own(SPARE), own(SPARE + 1), READ, 0), Ok(()));
        let mut receives = recv(ENDPOINT, 0);
        receives.target = TARGET;
        waits(os, client, receives);
        let mut sends = send(ENDPOINT, 1);
        sends.capability = SPARE + 1;
        succeeds(os, server, sends);
        assert_eq!(message(os, client).arrived, 1);
        let cap = os.cap(at(TARGET));
        assert_eq!(
            (cap.address, cap.device, cap.rights),
            (page, true, Some(READ))
        );
        assert_eq!(os.map_page(TARGET, SPACE, ADDRESS, READ), Ok(()));
        let (lowest, index) = (object_in(os, 62), indices(ADDRESS)[3]);
        assert!(os.entry(lowest, index).unwrap().device);
        // Taking it back also takes the mapping away.
        assert_eq!(os.revoke(own(DEVICE)), Ok(()));
        assert!(os.is_empty(TARGET));
        assert_eq!(os.entry(lowest, index), None);
    });
}
