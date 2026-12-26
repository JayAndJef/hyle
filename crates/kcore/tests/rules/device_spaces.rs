//! DeviceSpaces: what a device can reach, and what an IOMMU may still remember. See
//! `docs/spec/device-spaces.md`, and rules 19, 22 and 30 in `docs/spec/invariants.md`.

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{READ, READ_WRITE, look_up, make, map_three_tables, object_in};
use crate::common::model::{Access, By, Entry, Kind, entry_address, indices};
use crate::common::{DEVICE, Os, PLENTY, SMALL, SPACE, at, check_with_iommu, own, retype};

/// An address that a device can use, in the last GiB but one.
const HERE: u64 = 0x7f_8765_4000;

/// The slot of the DeviceSpace.
const FOR_DEVICES: u64 = 9;

/// Makes a DeviceSpace, with three tables for [`HERE`] in the slots 10 to 12, and a Page
/// from the small Untyped in slot 13.
fn prepare(os: &mut Os) {
    make(os, Kind::DeviceSpace, 1, FOR_DEVICES);
    make(os, Kind::PageTable, 3, 10);
    map_three_tables(os, 10, FOR_DEVICES, HERE);
    let made = os.retype(own(SMALL), Kind::Page, 0, 1, own(13));
    assert_eq!(made, Ok(()));
}

/// "An entry for the IOMMU also names the level that it leads to." The harness reads the
/// bits, and the levels are written down here.
#[test]
fn each_entry_names_the_level_that_it_leads_to() {
    check_with_iommu(|os| {
        prepare(os);
        assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ_WRITE), Ok(()));
        let slots = [FOR_DEVICES, 10, 11, 12, 13];
        let [space, upper, middle, lowest, page] = slots.map(|slot| object_in(os, slot));
        let tables = [space, upper, middle, lowest];
        let below = [(3, 10, upper), (2, 11, middle), (1, 12, lowest)];
        for ((table, index), (level, slot, leads_to)) in
            tables.into_iter().zip(indices(HERE)).zip(below)
        {
            let expected = Entry {
                leads_to,
                access: Access::Table,
                device: false,
                combine: false,
                device_level: Some(level),
                by: By::Slot(at(slot)),
            };
            assert_eq!(os.entry(table, index), Some(expected));
            let mapped = os.cap(at(slot)).mapped;
            assert_eq!(mapped, Some(entry_address(table, index)));
        }
        let expected = Entry {
            leads_to: page,
            access: Access::Page {
                write: true,
                execute: false,
            },
            device: false,
            combine: false,
            device_level: Some(0),
            by: By::Slot(at(13)),
        };
        assert_eq!(os.entry(lowest, indices(HERE)[3]), Some(expected));
        assert_eq!(look_up(os, space, HERE), Some(page));
    });
}

/// "Refused: from `0x80_0000_0000` (512 GiB) on, and `0xfee0_0000` to `0xfeef_ffff`". The
/// neighbours of both are allowed, and a program can use all of them.
#[test]
fn some_addresses_are_for_no_device() {
    check_with_iommu(|os| {
        prepare(os);
        make(os, Kind::PageTable, 1, 14);
        let refused = [
            0xfee0_0000,
            0xfeef_f000,
            0x80_0000_0000,
            0x100_0000_0000,
            0x7fff_ffff_e000,
        ];
        for address in refused {
            let page = os.map_page(13, FOR_DEVICES, address, READ);
            assert_eq!(page, Err(Error::InvalidAddress));
            let table = os.map_table(14, FOR_DEVICES, address);
            assert_eq!(table, Err(Error::InvalidAddress));
            let program = os.map_page(13, SPACE, address, READ);
            assert_eq!(program, Err(Error::NoPageTable));
        }
        for address in [0xfedf_f000, 0xfef0_0000, 0x7f_ffff_f000] {
            let page = os.map_page(13, FOR_DEVICES, address, READ);
            assert_eq!(page, Err(Error::NoPageTable));
        }
    });
}

/// "A device cannot execute anything", and it reaches ordinary RAM only.
#[test]
fn a_device_gets_no_more_than_read_and_write() {
    check_with_iommu(|os| {
        prepare(os);
        let made = os.retype(own(DEVICE), Kind::Page, 0, 1, own(15));
        assert_eq!(made, Ok(()));
        let execute = Rights {
            extra: true,
            ..READ
        };
        let refused = Err(Error::InvalidAccess);
        assert_eq!(os.map_page(13, FOR_DEVICES, HERE, execute), refused);
        assert_eq!(os.map_page(15, FOR_DEVICES, HERE, READ), refused);
        assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ), Ok(()));
    });
}

/// "No kernel half": the first table of a new DeviceSpace is empty, and a Page can be
/// mapped for a program and for a device through two capabilities.
#[test]
fn a_program_and_a_device_can_share_a_page() {
    check_with_iommu(|os| {
        prepare(os);
        make(os, Kind::PageTable, 3, 20);
        map_three_tables(os, 20, SPACE, super::ADDRESS);
        assert_eq!(os.copy(own(13), own(14), Rights::ALL, 0), Ok(()));
        assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ_WRITE), Ok(()));
        assert_eq!(os.map_page(14, SPACE, super::ADDRESS, READ), Ok(()));
        let [device, program, page] = [FOR_DEVICES, SPACE, 13].map(|slot| object_in(os, slot));
        assert_eq!(look_up(os, device, HERE), Some(page));
        assert_eq!(look_up(os, program, super::ADDRESS), Some(page));
        assert_eq!(os.unmap(13), Ok(()));
        assert_eq!(look_up(os, device, HERE), None);
        assert_eq!(look_up(os, program, super::ADDRESS), Some(page));
    });
}

/// Rule 22: "While one of the flags is set, no RAM is reset". The second one is set by an
/// entry that is filled or cleared, and by a DeviceSpace that is deleted.
#[test]
fn no_ram_is_reused_before_the_iommus_have_forgotten_it() {
    check_with_iommu(|os| {
        let causes: [&dyn Fn(&mut Os); 4] = [
            &|os| assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ), Ok(())),
            &|os| {
                assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ), Ok(()));
                os.take_flush();
                assert_eq!(os.unmap(13), Ok(()));
            },
            &|os| assert_eq!(os.delete(own(12)), Ok(())),
            &|os| assert_eq!(os.delete(own(FOR_DEVICES)), Ok(())),
        ];
        for cause in causes {
            prepare(os);
            os.take_flush();
            cause(os);
            assert_eq!(os.delete(own(13)), Ok(()));
            let again = retype(own(SMALL), Kind::Page, 0, 1, own(30));
            assert_eq!(os.run(&again, PLENTY), Ok(Progress::Unfinished));
            assert_eq!(os.run(&again, PLENTY), Ok(Progress::Unfinished));
            // The processor remembers nothing. Only the IOMMUs do.
            assert!(!os.take_flush());
            assert_eq!(os.finish(&again, PLENTY), Ok(()));
            for untyped in [SMALL, crate::common::ROOMY] {
                assert_eq!(os.revoke(own(untyped)), Ok(()));
            }
            os.take_flush();
        }
    });
}

/// "Can be copied", and the last capability ends every mapping in it.
#[test]
fn a_device_space_lives_as_long_as_its_last_capability() {
    check_with_iommu(|os| {
        prepare(os);
        assert_eq!(os.map_page(13, FOR_DEVICES, HERE, READ), Ok(()));
        let copied = os.copy(own(FOR_DEVICES), own(16), Rights::ALL, 0);
        assert_eq!(copied, Ok(()));
        assert_eq!(os.delete(own(FOR_DEVICES)), Ok(()));
        assert!(os.cap(at(10)).mapped.is_some());
        assert_eq!(os.delete(own(16)), Ok(()));
        // Only what was mapped in the top table itself is free now.
        assert_eq!(os.cap(at(10)).mapped, None);
        assert!(os.cap(at(11)).mapped.is_some());
        assert!(os.cap(at(13)).mapped.is_some());
    });
}
