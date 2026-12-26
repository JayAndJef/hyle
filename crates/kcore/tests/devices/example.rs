//! The example of `device-spaces.md`, step by step, with all its numbers.

use crate::numbers::*;
use crate::os::check;

#[test]
fn the_example_of_the_page() {
    check(|os| {
        const DISK: u16 = 24;
        const AT: u64 = 0x1000_0000;
        // "The Page for the disk is in slot 60, and is mapped for the driver. A copy of its
        // capability is in slot 61."
        os.makes(PAGE, 60);
        os.makes(ADDRESS_SPACE, 50);
        os.maps_tables(50, 0x40_0000, 51);
        os.does(MAP_PAGE, &[60, 50, 0x40_0000, READ | WRITE]);
        os.does(COPY, &[60, 61, READ | WRITE, 0]);
        let page = os.model.object(60).unwrap();
        // 1. A DeviceSpace in slot 70.
        os.does(RETYPE, &[8, 9, 0, 1, 70]);
        // 2. "The disk is connected, and still reaches nothing."
        os.does(CONNECT_DEVICE, &[7, 24, 70]);
        os.is_blocked(DISK, AT);
        // 3. Three PageTables, and no more.
        os.makes(PAGE_TABLE, 71);
        os.makes(PAGE_TABLE, 72);
        os.makes(PAGE_TABLE, 73);
        os.makes(PAGE_TABLE, 74);
        for table in [71, 72, 73] {
            os.does(MAP_TABLE, &[table, 70, AT]);
            os.is_blocked(DISK, AT);
        }
        assert_eq!(os.call(MAP_TABLE, &[74, 70, AT]), ADDRESS_IN_USE);
        // 4. "The disk reaches this Page at 0x1000_0000."
        os.does(MAP_PAGE, &[61, 70, AT, READ | WRITE]);
        os.reaches(DISK, AT, page, true);
        os.reaches(DISK, AT + 0xfff, page + 0xfff, true);
        // 5. "The address and the value for the disk."
        os.does(MESSAGE_OF, &[4, 128, 7, 24]);
        os.can_send(DISK, 128, true);
        // 6. "No RAM changes."
        os.is_blocked(DISK, AT + 0x1000);
        // 7. "The disk reaches nothing any more. […] `unmap(0:61)` makes the copy ready for
        // another mapping."
        os.does(REVOKE, &[70]);
        os.does(DELETE, &[70]);
        os.is_blocked(DISK, AT);
        os.can_send(DISK, 128, false);
        os.does(UNMAP, &[61]);
        os.makes(DEVICE_SPACE, 70);
        // The copy is not mapped any more, so the next check is the one that fails.
        assert_eq!(os.call(MAP_PAGE, &[61, 70, AT, READ]), NO_PAGE_TABLE);
        assert_eq!(os.call(MAP_PAGE, &[60, 70, AT, READ]), ALREADY_MAPPED);
    });
}
