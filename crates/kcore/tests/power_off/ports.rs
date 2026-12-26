//! What the FADT says: the ports, the command, and where the DSDT is.

use abi::PowerOff;
use kcore::acpi::{Fadt, is_dsdt, is_fadt, is_ssdt};

use super::every;
use super::tables::{BOTH, Extended, HEADER, OLD, Plan, dsdt, five_and_six, ssdt, switch, table};

/// What [`BOTH`] means with the numbers 5 and 6.
const FOUND: PowerOff = PowerOff {
    control_a: 0x2804,
    kind_a: 5,
    control_b: 0x2904,
    kind_b: 6,
    command: 0xb2,
    enable: 0xa0,
};

/// The address of the DSDT, or 0 if there is none.
fn dsdt_of(plan: &Plan) -> u64 {
    Fadt::new(&plan.bytes()).map_or(0, |fadt| fadt.dsdt().raw())
}

/// "QEMU's computer, as `cargo xtask run` starts it, has the ports `0x604` and 0, the numbers
/// 0 and 0, the command port `0xb2` and the number 2."
#[test]
fn the_computer_of_qemu() {
    // Without the helpers, so that a mistake in them shows here.
    let mut fadt = vec![0; 244];
    fadt[..4].copy_from_slice(b"FACP");
    fadt[4] = 244;
    fadt[8] = 3;
    fadt[40..44].copy_from_slice(&[0x40, 0x00, 0xfe, 0x1f]);
    fadt[46] = 9;
    fadt[48] = 0xb2;
    fadt[52] = 2;
    fadt[53] = 3;
    fadt[56..58].copy_from_slice(&[0x00, 0x06]);
    fadt[64..66].copy_from_slice(&[0x04, 0x06]);
    fadt[76..78].copy_from_slice(&[0x08, 0x06]);
    fadt[112..116].copy_from_slice(&[0xa5, 0x84, 0, 0]);
    fadt[140..144].copy_from_slice(&[0x40, 0x00, 0xfe, 0x1f]);
    fadt[148..158].copy_from_slice(&[1, 32, 0, 0, 0x00, 0x06, 0, 0, 0, 0]);
    fadt[172..182].copy_from_slice(&[1, 16, 0, 0, 0x04, 0x06, 0, 0, 0, 0]);
    super::tables::seal(&mut fadt);
    // `Name (_S5, Package (4) { 0, 0, 0, 0 })`
    let program = dsdt(&[
        0x08, b'_', b'S', b'5', b'_', 0x12, 0x06, 0x04, 0x00, 0x00, 0x00, 0x00,
    ]);
    let expected = PowerOff {
        control_a: 0x604,
        kind_a: 0,
        control_b: 0,
        kind_b: 0,
        command: 0xb2,
        enable: 2,
    };
    assert_eq!(switch(&fadt, &[program]), Some(expected));
    assert_eq!(Fadt::new(&fadt).unwrap().dsdt().raw(), 0x1ffe_0040);
}

/// "The signature `FACP`", and those of the two others.
#[test]
fn tables_are_recognised_by_their_signature() {
    let others = [
        b"FADT", b"facp", b"FACS", b"APIC", b"XSDT", b"PSDT", b"SDST",
    ];
    let tables = [b"FACP", b"DSDT", b"SSDT"].into_iter().chain(others);
    for signature in tables {
        let bytes = table(*signature, &[0; 100]);
        let found = [is_fadt(&bytes), is_dsdt(&bytes), is_ssdt(&bytes)];
        let expected = [b"FACP", b"DSDT", b"SSDT"].map(|right| right == signature);
        assert_eq!(found, expected, "{signature:?}");
        for len in 0..4 {
            let short = &bytes[..len];
            assert!(!is_fadt(short) && !is_dsdt(short) && !is_ssdt(short));
        }
    }
}

#[test]
fn an_extended_place_counts_before_the_old_one() {
    assert_eq!(BOTH.found(), Some(FOUND));
    assert_eq!(dsdt_of(&BOTH), BOTH.new_dsdt);
    // Also if there is nothing in the old one.
    let plan = Plan {
        old_dsdt: 0,
        old_a: 0,
        old_b: 0,
        ..BOTH
    };
    assert_eq!(plan.found(), Some(FOUND));
    assert_eq!(dsdt_of(&plan), BOTH.new_dsdt);
}

#[test]
fn a_table_of_the_first_version_has_only_the_old_places() {
    let expected = PowerOff {
        control_a: 0x1804,
        control_b: 0x1904,
        ..FOUND
    };
    assert_eq!(OLD.found(), Some(expected));
    assert_eq!(dsdt_of(&OLD), 0x7ffe_1100);
}

/// "if the table is long enough for it": the last byte of a field decides, for each field
/// alone.
#[test]
fn an_extended_place_counts_only_if_all_of_it_is_there() {
    for length in (116..=BOTH.length).step_by(every(17)) {
        let plan = Plan { length, ..BOTH };
        let expected = PowerOff {
            control_a: if length >= 172 + 12 { 0x2804 } else { 0x1804 },
            control_b: if length >= 184 + 12 { 0x2904 } else { 0x1904 },
            ..FOUND
        };
        assert_eq!(plan.found(), Some(expected), "{length} bytes");
        let expected = if length >= 140 + 8 {
            plan.new_dsdt
        } else {
            plan.old_dsdt.into()
        };
        assert_eq!(dsdt_of(&plan), expected, "{length} bytes");
    }
}

/// "and the address there is not 0. Otherwise the old one does." Then the kind of address
/// does not matter either.
#[test]
fn an_extended_place_with_the_address_0_does_not_count() {
    for kind in [0, 1, 2, 0x7f, 0xff] {
        let nothing = Extended { kind, address: 0 };
        let plan = Plan {
            new_a: nothing,
            ..BOTH
        };
        let expected = PowerOff {
            control_a: 0x1804,
            ..FOUND
        };
        assert_eq!(plan.found(), Some(expected), "kind {kind}");
        let plan = Plan {
            new_b: nothing,
            ..BOTH
        };
        let expected = PowerOff {
            control_b: 0x1904,
            ..FOUND
        };
        assert_eq!(plan.found(), Some(expected), "kind {kind}");
    }
    let plan = Plan {
        new_dsdt: 0,
        ..BOTH
    };
    assert_eq!(plan.found(), Some(FOUND));
    assert_eq!(dsdt_of(&plan), 0x7ffe_1100);
}

/// "byte 0 is the kind of address, which must be 1 for ports", and all are 0 if "a port is
/// not in the area for ports". The old place does not help then.
#[test]
fn both_ports_must_be_in_the_area_for_ports() {
    for kind in (0..=255).filter(|kind| *kind != 1).step_by(every(50)) {
        let elsewhere = |address| Extended { kind, address };
        let first = Plan {
            new_a: elsewhere(0x2804),
            ..BOTH
        };
        assert_eq!(first.found(), None, "kind {kind}");
        let second = Plan {
            new_b: elsewhere(0x2904),
            ..BOTH
        };
        assert_eq!(second.found(), None, "kind {kind}");
        // A table that ends before the wrong field is right.
        let length = 184;
        let cut = Plan { length, ..second };
        assert_eq!(cut.found().unwrap().control_b, 0x1904);
    }
}

/// "Bit 20 of the flags is set." The other 31 mean nothing here.
#[test]
fn a_computer_with_reduced_hardware_has_no_ports() {
    for plan in [OLD, BOTH] {
        let usual = Plan { flags: 0, ..plan }.found();
        assert!(usual.is_some());
        for bit in (0..32).step_by(every(10)) {
            let flags = 1 << bit;
            let expected = if bit == 20 { None } else { usual };
            assert_eq!(Plan { flags, ..plan }.found(), expected, "bit {bit}");
            let expected = if bit == 20 { usual } else { None };
            let flags = !flags;
            assert_eq!(Plan { flags, ..plan }.found(), expected, "all but {bit}");
        }
    }
}

/// "`control_a` is 0". A second port does not replace it.
#[test]
fn without_a_first_port_nothing_is_known() {
    assert_eq!(Plan { old_a: 0, ..OLD }.found(), None);
    let neither = Plan {
        old_a: 0,
        new_a: Extended::NONE,
        ..BOTH
    };
    assert_eq!(neither.found(), None);
}

/// "Both are 0 if there is none."
#[test]
fn a_computer_can_have_no_second_port() {
    let expected = PowerOff {
        control_b: 0,
        kind_b: 0,
        ..FOUND
    };
    let plan = Plan {
        old_b: 0,
        new_b: Extended::NONE,
        ..BOTH
    };
    assert_eq!(plan.found(), Some(expected));
    let expected = PowerOff {
        control_a: 0x1804,
        ..expected
    };
    assert_eq!(Plan { old_b: 0, ..OLD }.found(), Some(expected));
}

/// "a control port is above 65,534": it has 16 bits, so it needs the port after it too. Also
/// numbers whose lowest 16 bits look right are too high.
#[test]
fn control_ports_end_at_65534() {
    for port in [1, 0x604, 0xfffd, 0xfffe] {
        let old = Plan { old_a: port, ..OLD };
        assert_eq!(old.found().unwrap().control_a, port.into());
        let old = Plan { old_b: port, ..OLD };
        assert_eq!(old.found().unwrap().control_b, port.into());
        let wide = Extended::port(port.into());
        let new = Plan {
            new_a: wide,
            ..BOTH
        };
        assert_eq!(new.found().unwrap().control_a, port.into());
        let new = Plan {
            new_b: wide,
            ..BOTH
        };
        assert_eq!(new.found().unwrap().control_b, port.into());
    }
    for port in [0xffff, 0x1_0000, 0x1_0604, 0x8000_0604, u32::MAX] {
        assert_eq!(Plan { old_a: port, ..OLD }.found(), None, "{port:#x}");
        assert_eq!(Plan { old_b: port, ..OLD }.found(), None, "{port:#x}");
    }
    let far = [0xffff, 0x1_0000, 0x1_0604, 0x1_0000_0604, 1 << 63, u64::MAX];
    for port in far {
        let new_a = Extended::port(port);
        assert_eq!(Plan { new_a, ..BOTH }.found(), None, "{port:#x}");
        let new_b = Extended::port(port);
        assert_eq!(Plan { new_b, ..BOTH }.found(), None, "{port:#x}");
    }
}

/// "`command` is above 65,535". It has 8 bits, so the last port is allowed.
#[test]
fn the_command_port_ends_at_65535() {
    for command in [1, 0xb2, 0xfffe, 0xffff] {
        let found = Plan { command, ..BOTH }.found().unwrap();
        assert_eq!((found.command, found.enable), (command.into(), 0xa0));
    }
    for command in [0x1_0000, 0x1_00b2, 0x8000_00b2, u32::MAX] {
        assert_eq!(Plan { command, ..BOTH }.found(), None, "{command:#x}");
    }
}

/// "`command` and `enable` are both 0 if the table has 0 for `command`, or 0 for `enable` and
/// for the number that undoes it."
#[test]
fn nothing_is_handed_over_without_a_command() {
    for (command, enable, disable, expected) in [
        (0xb2, 0xa0, 0xa1, (0xb2, 0xa0)),
        (0xb2, 0xa0, 0, (0xb2, 0xa0)),
        // The number itself can be 0, if there is another one that undoes it.
        (0xb2, 0, 0xa1, (0xb2, 0)),
        (0xb2, 0, 0, (0, 0)),
        (0, 0xa0, 0xa1, (0, 0)),
        (0, 0xa0, 0, (0, 0)),
        (0, 0, 0xa1, (0, 0)),
        (0, 0, 0, (0, 0)),
        (0xb2, 0xff, 0xff, (0xb2, 0xff)),
        // "Then nothing else about them matters": no such port is needed.
        (0x1_0000, 0, 0, (0, 0)),
        (0x1_00b2, 0, 0, (0, 0)),
        (u32::MAX, 0, 0, (0, 0)),
    ] {
        for plan in [OLD, BOTH] {
            let plan = Plan {
                command,
                enable,
                disable,
                ..plan
            };
            let found = plan.found().unwrap();
            assert_eq!((found.command, found.enable), expected, "{plan:?}");
        }
    }
}

/// "A table that ends before byte 116 counts as damaged."
#[test]
fn a_table_that_ends_before_byte_116_says_nothing() {
    for length in HEADER..116 {
        for plan in [OLD, BOTH] {
            assert_eq!(Plan { length, ..plan }.found(), None, "{length} bytes");
        }
    }
    let length = 116;
    assert!(Plan { length, ..BOTH }.found().is_some());
}

/// If no place names a DSDT, the kernel must not follow any address.
#[test]
fn a_table_can_name_no_dsdt() {
    let plan = Plan {
        old_dsdt: 0,
        new_dsdt: 0,
        ..BOTH
    };
    assert_eq!(dsdt_of(&plan), 0);
    assert_eq!(dsdt_of(&Plan { old_dsdt: 0, ..OLD }), 0);
}

/// Every byte that the page does not name can be anything. Among them are the other ports of
/// the FADT, the revision, and the width in the extended places, which many computers have
/// wrong.
#[test]
fn no_other_byte_matters() {
    let bytes = BOTH.bytes();
    let is_named = |at: usize| {
        let mut fields = Plan::FIELDS.iter();
        fields.any(|(start, length)| (*start..start + length).contains(&at))
    };
    let others: Vec<usize> = (0..bytes.len()).filter(|at| !is_named(*at)).collect();
    assert_eq!(others.len(), 244 - 36 - 22 - 26);
    for at in others.into_iter().step_by(every(12)) {
        for value in [0, 1, 0xff] {
            let mut other = bytes.clone();
            other[at] = value;
            super::tables::seal(&mut other);
            let found = switch(&other, &[five_and_six()]);
            assert_eq!(found, Some(FOUND), "byte {at} is {value}");
            assert_eq!(Fadt::new(&other).unwrap().dsdt().raw(), BOTH.new_dsdt);
        }
    }
    // An SSDT without a definition changes nothing either.
    let found = switch(&bytes, &[five_and_six(), ssdt(&[])]);
    assert_eq!(found, Some(FOUND));
}
