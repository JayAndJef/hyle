//! Every error of the calls that can name a DeviceSpace, in the order of the page: each call
//! below has all later mistakes too, as far as they can come together.

use crate::numbers::*;
use crate::os::{Os, check, check_on};

const EMPTY: u64 = 400;
const PAST: u64 = LAST + 1;
/// A slot in a table that is no table.
const IN_PAGE: u64 = 60 << 32 | 1;
/// A slot in an empty slot.
const IN_NOTHING: u64 = EMPTY << 32 | 1;

/// - 60 a Page, 61 a copy that can only be read, 62 a Page of device memory
/// - 70 and 71 DeviceSpaces, 72 an AddressSpace
/// - 80 to 82 PageTables for `0x1000_0000` in 70, 83 a free one, and 84 one that is not mapped
///   but not empty
fn scene(os: &mut Os) {
    os.makes(PAGE, 60);
    os.does(COPY, &[60, 61, READ, 0]);
    os.does(RETYPE, &[DEVICE_POOL, PAGE, 0, 1, 62]);
    os.makes(DEVICE_SPACE, 70);
    os.makes(DEVICE_SPACE, 71);
    os.makes(ADDRESS_SPACE, 72);
    assert_eq!(os.maps_tables(70, 0x1000_0000, 80), 3);
    os.does(RETYPE, &[POOL, PAGE_TABLE, 0, 5, 83]);
    for table in [84, 85, 86] {
        os.does(MAP_TABLE, &[table, 71, 0]);
    }
    // Then 84 is unmapped together with the DeviceSpace, and holds 85.
    os.does(DELETE, &[71]);
}

#[track_caller]
fn all_fail(os: &mut Os, number: u64, cases: &[(&[u64], u64)]) {
    for (arguments, error) in cases {
        assert_eq!(
            os.call(number, arguments),
            *error,
            "{number} {arguments:x?}"
        );
    }
}

#[test]
fn errors_of_map_page() {
    check(|os| {
        scene(os);
        const AT: u64 = 0x1000_0000;
        all_fail(
            os,
            MAP_PAGE,
            &[
                // 1. The numbers, before any slot.
                (&[PAST, PAST, AT + 1, 0], INVALID_ADDRESS),
                (&[PAST, PAST, PROGRAM_END, 0], INVALID_ADDRESS),
                (&[PAST, PAST, u64::MAX, READ], INVALID_ADDRESS),
                (&[PAST, PAST, AT, 0], INVALID_ACCESS),
                (&[PAST, PAST, AT, WRITE], INVALID_ACCESS),
                (&[PAST, PAST, AT, READ | 16], INVALID_ACCESS),
                // Finding the slots. An address that only a DeviceSpace refuses comes later.
                (&[PAST, IN_PAGE, DEVICE_END, READ | EXTRA], INVALID_SLOT),
                (&[IN_NOTHING, PAST, DEVICE_END, READ | EXTRA], EMPTY_SLOT),
                (&[IN_PAGE, PAST, DEVICE_END, READ | EXTRA], WRONG_KIND),
                (&[EMPTY, PAST, DEVICE_END, READ | EXTRA], INVALID_SLOT),
                (&[EMPTY, 0, DEVICE_END, READ | EXTRA], INVALID_SLOT),
                // 2. The kinds, first of the Page.
                (&[EMPTY, EMPTY, DEVICE_END, READ | EXTRA], EMPTY_SLOT),
                (&[70, EMPTY, DEVICE_END, READ | EXTRA], WRONG_KIND),
                (&[60, EMPTY, DEVICE_END, READ | EXTRA], EMPTY_SLOT),
                (&[60, POOL, DEVICE_END, READ | EXTRA], WRONG_KIND),
                // What a DeviceSpace refuses: first the address, then the access.
                (&[62, 70, DEVICE_END, READ | EXTRA], INVALID_ADDRESS),
                (&[62, 70, PROGRAM_END - 0x1000, READ], INVALID_ADDRESS),
                (&[62, 70, MESSAGE_START, READ | EXTRA], INVALID_ADDRESS),
                (&[62, 70, MESSAGE_LAST & !0xfff, READ], INVALID_ADDRESS),
                (&[60, 70, AT, READ | EXTRA], INVALID_ACCESS),
                (&[60, 70, AT, READ | COMBINE], INVALID_ACCESS),
                (&[62, 70, AT, READ], INVALID_ACCESS),
                (&[62, 70, AT, READ | COMBINE], INVALID_ACCESS),
            ],
        );
        // 3. The rights come before 4., also for a capability that is mapped.
        os.does(MAP_PAGE, &[61, 70, AT, READ]);
        all_fail(
            os,
            MAP_PAGE,
            &[
                (&[61, 70, MESSAGE_START, READ | WRITE], INVALID_ADDRESS),
                (&[61, 70, 0, READ | WRITE], INVALID_ACCESS),
                // 4. comes before 5.
                (&[61, 70, 0, READ], ALREADY_MAPPED),
                (&[60, 70, 0, READ], NO_PAGE_TABLE),
                (&[60, 70, AT + 0x20_0000, READ], NO_PAGE_TABLE),
                (&[60, 70, AT, READ], ADDRESS_IN_USE),
            ],
        );
        // The pages next to those that are refused are fine, apart from the missing tables.
        for address in [
            MESSAGE_START - 0x1000,
            MESSAGE_LAST + 1,
            DEVICE_END - 0x1000,
        ] {
            assert_eq!(os.call(MAP_PAGE, &[60, 70, address, READ]), NO_PAGE_TABLE);
        }
        // Programs still can use what a DeviceSpace refuses.
        for address in [MESSAGE_START, DEVICE_END] {
            assert_eq!(os.call(MAP_PAGE, &[60, 72, address, READ]), NO_PAGE_TABLE);
        }
        os.does(MAP_PAGE, &[60, 70, AT + 0x1000, READ | WRITE]);
    });
}

#[test]
fn errors_of_map_table() {
    check(|os| {
        scene(os);
        const AT: u64 = 0x1000_0000;
        all_fail(
            os,
            MAP_TABLE,
            &[
                (&[PAST, PAST, PROGRAM_END], INVALID_ADDRESS),
                (&[PAST, IN_PAGE, DEVICE_END], INVALID_SLOT),
                (&[EMPTY, IN_NOTHING, DEVICE_END], EMPTY_SLOT),
                (&[EMPTY, EMPTY, DEVICE_END], EMPTY_SLOT),
                (&[60, EMPTY, DEVICE_END], WRONG_KIND),
                (&[80, EMPTY, DEVICE_END], EMPTY_SLOT),
                (&[80, 60, DEVICE_END], WRONG_KIND),
                // "Both `map_page` and `map_table` refuse these addresses."
                (&[80, 70, DEVICE_END], INVALID_ADDRESS),
                (&[80, 70, MESSAGE_START + 5], INVALID_ADDRESS),
                (&[80, 70, MESSAGE_LAST], INVALID_ADDRESS),
                (&[80, 70, 0], ALREADY_MAPPED),
                (&[84, 70, AT], TABLE_NOT_EMPTY),
                (&[83, 70, AT], ADDRESS_IN_USE),
            ],
        );
        // The address need not be a multiple of 4,096.
        os.does(MAP_TABLE, &[83, 70, AT + 0x20_0001]);
        os.makes(PAGE_TABLE, 90);
        os.does(MAP_TABLE, &[90, 72, DEVICE_END]);
    });
}

#[test]
fn errors_of_retype_and_copy() {
    check(|os| {
        scene(os);
        all_fail(
            os,
            RETYPE,
            &[
                (&[PAST, 10, 1, 0, 0], INVALID_TYPE),
                (&[PAST, DEVICE_SPACE, 13, 0, 0], INVALID_SIZE),
                (&[PAST, DEVICE_SPACE, 0, 0, 0], INVALID_COUNT),
                (&[PAST, DEVICE_SPACE, 0, 257, 0], INVALID_COUNT),
                (&[PAST, DEVICE_SPACE, 0, 1, 0], INVALID_SLOT),
                (&[EMPTY, DEVICE_SPACE, 0, 2, LAST], INVALID_SLOT),
                (&[EMPTY, DEVICE_SPACE, 0, 1, 60], EMPTY_SLOT),
                (&[70, DEVICE_SPACE, 0, 1, 60], WRONG_KIND),
                // "It can only become Pages and smaller Untypeds."
                (&[DEVICE_POOL, DEVICE_SPACE, 0, 1, 60], DEVICE_MEMORY),
                (&[POOL, DEVICE_SPACE, 0, 1, 60], SLOT_IN_USE),
                (&[POOL, DEVICE_SPACE, 0, 256, 100], NOT_ENOUGH_RAM),
            ],
        );
        // 8,192 bytes each, at multiples of 8,192.
        os.does(RETYPE, &[POOL, UNTYPED, 14, 1, 100]);
        assert_eq!(
            os.call(RETYPE, &[100, DEVICE_SPACE, 0, 3, 101]),
            NOT_ENOUGH_RAM
        );
        os.does(RETYPE, &[100, DEVICE_SPACE, 0, 2, 101]);
        // "They have no rights and no badge", and a DeviceSpace has none either.
        all_fail(
            os,
            COPY,
            &[
                (&[70, 60, 0, 1], INVALID_BADGE),
                (&[70, 60, 0, 0], SLOT_IN_USE),
                (&[DEVICES, 60, 0, 1], INVALID_BADGE),
                (&[80, 60, 0, 1], CANNOT_COPY),
            ],
        );
        all_fail(os, UNMAP, &[(&[70], WRONG_KIND), (&[EMPTY], EMPTY_SLOT)]);
    });
}

#[test]
fn errors_of_connect_device() {
    let refused = u64::from(Scene::CONTROLLER);
    check(|os| {
        scene(os);
        os.does(NARROW, &[DEVICES, 20, 100, 100]);
        all_fail(
            os,
            CONNECT_DEVICE,
            &[
                // Both slots are looked up first.
                (&[PAST, PLACES, IN_NOTHING], INVALID_SLOT),
                (&[0, PLACES, IN_NOTHING], INVALID_SLOT),
                (&[EMPTY, PLACES, PAST], INVALID_SLOT),
                (&[EMPTY, PLACES, IN_PAGE], WRONG_KIND),
                (&[EMPTY, PLACES, EMPTY], EMPTY_SLOT),
                (&[60, PLACES, EMPTY], WRONG_KIND),
                (&[INTERRUPTS, 24, 70], WRONG_KIND),
                (&[DEVICES, PLACES, EMPTY], OUT_OF_RANGE),
                // A number that is right only in its lower bits.
                (&[DEVICES, PLACES + 24, 0], OUT_OF_RANGE),
                (&[DEVICES, u64::MAX, 0], OUT_OF_RANGE),
                (&[20, 99, EMPTY], OUT_OF_RANGE),
                (&[20, 200, EMPTY], OUT_OF_RANGE),
                (&[20, refused, 0], INVALID_DEVICE),
                (&[DEVICES, refused, EMPTY], INVALID_DEVICE),
                (&[DEVICES, Scene::IOMMU.into(), 0], INVALID_DEVICE),
                (&[DEVICES, 24, EMPTY], EMPTY_SLOT),
                // Space 72 is for programs.
                (&[DEVICES, 24, 72], WRONG_KIND),
            ],
        );
        os.does(CONNECT_DEVICE, &[20, 100, 70]);
        os.does(CONNECT_DEVICE, &[20, 199, 70]);
        os.does(CONNECT_DEVICE, &[DEVICES, 0, 70]);
        os.does(CONNECT_DEVICE, &[DEVICES, PLACES - 1, 70]);
        // The list is full, but the earlier checks still come first.
        for place in 1000..1060 {
            os.does(CONNECT_DEVICE, &[DEVICES, place, 70]);
        }
        all_fail(
            os,
            CONNECT_DEVICE,
            &[
                (&[DEVICES, refused, 70], INVALID_DEVICE),
                (&[DEVICES, 24, EMPTY], EMPTY_SLOT),
                (&[DEVICES, 24, 72], WRONG_KIND),
                (&[DEVICES, 24, 70], TOO_MANY_DEVICES),
            ],
        );
    });
    check_on(&Scene::without_iommu(), |os| {
        all_fail(
            os,
            CONNECT_DEVICE,
            &[
                (&[DEVICES, PLACES, EMPTY], OUT_OF_RANGE),
                (&[DEVICES, 24, PAST], INVALID_SLOT),
                (&[DEVICES, refused, EMPTY], NO_IOMMU),
                (&[DEVICES, 24, 0], NO_IOMMU),
            ],
        );
    });
}

#[test]
fn errors_of_message_of() {
    for scene_of in [Scene::with_iommu, Scene::without_iommu] {
        check_on(&scene_of(), |os| {
            os.makes(PAGE, 60);
            os.does(NARROW, &[INTERRUPTS, 20, 130, 10]);
            os.does(NARROW, &[DEVICES, 21, 24, 1]);
            all_fail(
                os,
                MESSAGE_OF,
                &[
                    (&[PAST, 999, IN_NOTHING, PLACES], INVALID_SLOT),
                    (&[EMPTY, 999, IN_NOTHING, PLACES], EMPTY_SLOT),
                    (&[EMPTY, 999, 0, PLACES], INVALID_SLOT),
                    (&[EMPTY, 999, IN_PAGE, PLACES], WRONG_KIND),
                    (&[EMPTY, 999, EMPTY, PLACES], EMPTY_SLOT),
                    (&[DEVICES, 999, EMPTY, PLACES], WRONG_KIND),
                    (&[20, 129, EMPTY, PLACES], OUT_OF_RANGE),
                    (&[20, 140, EMPTY, PLACES], OUT_OF_RANGE),
                    (&[INTERRUPTS, 177, EMPTY, PLACES], OUT_OF_RANGE),
                    (&[INTERRUPTS, 127, EMPTY, PLACES], INVALID_INTERRUPT),
                    (&[INTERRUPTS, 176, EMPTY, PLACES], INVALID_INTERRUPT),
                    (&[INTERRUPTS, 128, EMPTY, PLACES], EMPTY_SLOT),
                    (&[INTERRUPTS, 128, INTERRUPTS, PLACES], WRONG_KIND),
                    (&[INTERRUPTS, 128, DEVICES, PLACES], OUT_OF_RANGE),
                    (&[INTERRUPTS, 128, 21, 25], OUT_OF_RANGE),
                ],
            );
            let good = [20, 139, 21, 24];
            let has_iommu = os.model.has_iommu();
            let expected = if has_iommu { NOT_CONNECTED } else { 0 };
            assert_eq!(os.call(MESSAGE_OF, &good), expected);
            if has_iommu {
                os.makes(DEVICE_SPACE, 70);
                os.does(CONNECT_DEVICE, &[21, 24, 70]);
                os.does(MESSAGE_OF, &good);
            }
        });
    }
}

/// `narrow` for Devices: "all `count` numbers from `first` on exist and are in its range".
#[test]
fn errors_of_narrow() {
    check(|os| {
        os.makes(PAGE, 60);
        os.does(NARROW, &[DEVICES, 20, 100, 100]);
        all_fail(
            os,
            NARROW,
            &[
                (&[PAST, PAST, PLACES, 0], INVALID_COUNT),
                (&[EMPTY, 60, PLACES, 1], EMPTY_SLOT),
                (&[60, 60, PLACES, 1], WRONG_KIND),
                (&[DEVICES, 60, 0, PLACES + 1], OUT_OF_RANGE),
                (&[DEVICES, 60, u64::MAX, 2], OUT_OF_RANGE),
                (&[20, 60, 99, 2], OUT_OF_RANGE),
                (&[20, 60, 199, 2], OUT_OF_RANGE),
                (&[20, 60, 199, 1], SLOT_IN_USE),
            ],
        );
        os.does(NARROW, &[DEVICES, 21, 0, PLACES]);
        os.does(NARROW, &[20, 22, 199, 1]);
        os.does(REVOKE, &[20]);
        assert!(os.model.is_empty(22));
    });
}
