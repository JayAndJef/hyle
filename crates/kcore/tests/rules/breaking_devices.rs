//! `check_all` must report what M5 has changed in the rules 10, 11 and 13, and the rules
//! 24 and 25, when they are broken. As in `breaking`, these tests write into the RAM of
//! the core, behind its back, and undo it again.
//!
//! They do not know where a slot keeps the numbers of a range. They search for them, so
//! the ranges here have numbers that nothing else in the slot has.

use kcore::cap::Rights;

use super::breaking::{breaks, is_fine};
use super::driver::{
    DISC, KEYBOARD, MESSAGE, SERIAL, connect, connection_slot, driver_scene, narrow,
};
use super::scene::{BADGED_BELL, BELL, ENDPOINT, SPARE};
use super::{ADDRESS, READ, make, map_three_tables};
use crate::common::model::{Kind, Place, SLOT};
use crate::common::{
    CONNECTIONS, DEVICE, DEVICE_START, INTERRUPTS, Os, PORTS, ROOMY_START, SPACE, at,
    on_core_with_devices, own,
};

/// Finds the word of a slot that holds a value. There must be exactly one.
#[track_caller]
fn word_with(os: &Os, slot: u64, value: u64) -> u64 {
    let ram = os.ram().unwrap();
    let words = (0..SLOT).step_by(8).map(|byte| slot + byte);
    let found: Vec<u64> = words.filter(|word| ram.read(*word) == value).collect();
    assert_eq!(found.len(), 1, "{value:#x} in the slot {slot:#x}");
    found[0]
}

/// The words of a slot that do not hold its links: "Bytes 8, 16, 24, 32: the links".
fn words_without_links(slot: u64) -> [u64; 4] {
    [0, 40, 48, 56].map(|byte| slot + byte)
}

/// Lets the slot `to` hold what `from` holds, in the place in the tree where `to` is.
/// Expects that this breaks one of the rules, and undoes it.
#[track_caller]
fn replacing_breaks(os: &Os, to: u64, from: u64, rules: &[u8]) {
    let ram = os.ram().unwrap();
    assert_eq!(os.check_all(), Ok(()), "before the change");
    let old = words_without_links(to).map(|word| ram.read(word));
    for (to, from) in words_without_links(to)
        .into_iter()
        .zip(words_without_links(from))
    {
        ram.write(to, ram.read(from));
    }
    let found = os.check_all();
    for (word, value) in words_without_links(to).into_iter().zip(old) {
        ram.write(word, value);
    }
    let expected = |rule: &u8| {
        let start = format!("check_all: rule {rule} is broken");
        found
            .as_ref()
            .is_err_and(|broken| broken.starts_with(&start))
    };
    assert!(
        rules.iter().any(expected),
        "{from:#x} in {to:#x} breaks {rules:?}, and check_all says {found:?}"
    );
    assert_eq!(os.check_all(), Ok(()), "after the change");
}

/// Rule 13: "A range of Interrupts lies within 0 to 175, one of Ports within 0 to 65,535,
/// and neither is empty."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn an_impossible_range_breaks_rule_13() {
    on_core_with_devices(|os| {
        for (slot, limit) in [(INTERRUPTS, 176), (PORTS, 65_536)] {
            let count = word_with(os, at(slot), limit);
            for wrong in [0, limit + 1, 1 << 32, u64::MAX] {
                breaks(os, count, wrong, &[13]);
            }
            is_fine(os, count, 1);
            is_fine(os, count, limit - 1);
        }
        // Below another range, rule 10 is broken too. The sums do not fit into 64 bits.
        driver_scene(os);
        for (source, first, count) in [(INTERRUPTS, 100, 7), (PORTS, 0x3f8, 8)] {
            assert_eq!(narrow(os, source, SPARE, first, count), Ok(()));
            let first = word_with(os, at(SPARE), first);
            let count = word_with(os, at(SPARE), count);
            for wrong in [0, 65_537, u64::MAX, u64::MAX - 2] {
                breaks(os, count, wrong, &[13, 10]);
            }
            for wrong in [65_536, u64::MAX, u64::MAX - 6] {
                breaks(os, first, wrong, &[13, 10]);
            }
            assert_eq!(os.delete(own(SPARE)), Ok(()));
        }
    });
}

/// Rule 10: "For Interrupts and Ports, which name no object: a child is of the same kind,
/// and its range lies within that of its parent."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_part_outside_its_range_breaks_rule_10() {
    on_core_with_devices(|os| {
        driver_scene(os);
        for (source, slot) in [(INTERRUPTS, SPARE), (PORTS, SPARE + 3)] {
            assert_eq!(narrow(os, source, slot, 100, 20), Ok(()));
            assert_eq!(narrow(os, slot, slot + 1, 105, 7), Ok(()));
            let first = word_with(os, at(slot + 1), 105);
            let count = word_with(os, at(slot + 1), 7);
            for wrong in [99, 114, 120, 0] {
                breaks(os, first, wrong, &[10]);
            }
            for wrong in [16, 60] {
                breaks(os, count, wrong, &[10]);
            }
            for (word, right) in [(first, 100), (first, 113), (count, 1), (count, 15)] {
                is_fine(os, word, right);
            }
        }
        // The other kind with the same numbers, both ways.
        let [of_interrupts, of_ports] = [SPARE + 1, SPARE + 4].map(at);
        replacing_breaks(os, of_interrupts, of_ports, &[10]);
        replacing_breaks(os, of_ports, of_interrupts, &[10]);
        // An object below a range, and a range below an object.
        make(os, Kind::Reply, 1, 50);
        replacing_breaks(os, of_ports, at(50), &[10, 1, 9]);
        assert_eq!(os.copy(own(50), own(51), Rights::ALL, 0), Ok(()));
        replacing_breaks(os, at(51), of_ports, &[10]);
        // Rule 11: "Interrupts and Ports are never below an Untyped".
        replacing_breaks(os, at(ENDPOINT + 3), of_ports, &[11]);
    });
}

/// Rule 11: "Interrupts and Ports are below the root only as its last children."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_range_between_objects_breaks_rule_11() {
    on_core_with_devices(|os| {
        // The Untyped of device memory comes directly before the ranges, and has no
        // children. The one before it has none either.
        let before = [crate::common::SMALL, crate::common::ROOMY].map(at);
        for slot in before {
            for range in [INTERRUPTS, PORTS] {
                replacing_breaks(os, slot, at(range), &[11]);
            }
        }
        // As the last one before the others, it is allowed.
        let ram = os.ram().unwrap();
        let slot = at(DEVICE);
        let old = words_without_links(slot).map(|word| ram.read(word));
        let new = words_without_links(at(PORTS)).map(|word| ram.read(word));
        for (word, value) in words_without_links(slot).into_iter().zip(new) {
            ram.write(word, value);
        }
        assert_eq!(os.check_all(), Ok(()));
        for (word, value) in words_without_links(slot).into_iter().zip(old) {
            ram.write(word, value);
        }
    });
}

/// Rule 24: "No device Untyped and no Page made from one overlaps RAM that the kernel can
/// reach." The last 32 KiB of RAM belong to nobody, so no other rule is broken there.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn device_memory_in_ram_breaks_rule_24() {
    on_core_with_devices(|os| {
        let start = word_with(os, at(DEVICE), DEVICE_START);
        let nobodys = ROOMY_START + 0x2_0000;
        for wrong in [nobodys, nobodys + 0x4000] {
            breaks(os, start, wrong, &[24]);
        }
        // Directly after the RAM.
        is_fine(os, start, nobodys + 0x8000);
        // In RAM that somebody uses, other rules are broken too.
        breaks(os, start, ROOMY_START, &[24, 1, 11]);
    });
}

/// Rule 6: "its caching fits the Page: RAM is cached, and device memory is either not
/// cached or marked for Combine."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_cached_device_page_breaks_rule_6() {
    on_core_with_devices(|os| {
        make(os, Kind::PageTable, 3, 60);
        map_three_tables(os, 60, SPACE, ADDRESS);
        assert_eq!(os.retype(own(DEVICE), Kind::Page, 0, 1, own(10)), Ok(()));
        make(os, Kind::Page, 1, 11);
        assert_eq!(os.map_page(10, SPACE, ADDRESS, READ), Ok(()));
        assert_eq!(os.map_page(11, SPACE, ADDRESS + 0x1000, READ), Ok(()));
        let format = os.layout.machine.tables;
        let [device, ram] = [10, 11].map(|slot| os.cap(at(slot)).mapped.unwrap());
        let value = os.ram().unwrap().read(device);
        breaks(os, device, value ^ format.device, &[6]);
        is_fine(os, device, value ^ format.device | format.combine);
        let value = os.ram().unwrap().read(ram);
        for wrong in [format.device, format.combine] {
            breaks(os, ram, value | wrong, &[6]);
        }
    });
}

/// Names slot `index` of the kernel's table for connections, which no program can do.
fn in_kernels_table(index: u64) -> Place {
    Place::Table {
        via: CONNECTIONS + SLOT,
        index,
    }
}

/// Asserts that this rule is broken now.
#[track_caller]
fn is_broken(os: &Os, rule: u8) {
    let found = os.check_all().unwrap_err();
    let expected = format!("check_all: rule {rule} is broken");
    assert!(found.starts_with(&expected), "{found}");
}

/// Rule 25: "Each slot of the kernel's table for interrupts is empty or holds a capability
/// for a Notification with the Write right."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_connection_with_something_else_breaks_rule_25() {
    on_core_with_devices(|os| {
        driver_scene(os);
        connect(os, KEYBOARD, BADGED_BELL);
        connect(os, 175, BELL);
        assert_eq!(os.check_all(), Ok(()));
        // Copies into a slot of the table, so that everything else is right.
        make(os, Kind::Reply, 1, SPARE + 5);
        assert_eq!(narrow(os, PORTS, SPARE + 6, 0, 1), Ok(()));
        for source in [ENDPOINT, 1, SPACE, SPARE + 5, SPARE + 6] {
            for number in [SERIAL, DISC, MESSAGE] {
                let target = in_kernels_table(number + 2);
                assert_eq!(os.copy(own(source), target, Rights::ALL, 0), Ok(()));
                is_broken(os, 25);
                assert_eq!(os.delete(target), Ok(()));
                assert_eq!(os.check_all(), Ok(()));
            }
        }
        for rights in (0..8).map(Rights::from_bits) {
            let target = in_kernels_table(SERIAL + 2);
            assert_eq!(os.copy(own(BELL), target, rights, 0), Ok(()));
            if rights.write {
                assert_eq!(os.check_all(), Ok(()));
            } else {
                is_broken(os, 25);
            }
            assert_eq!(os.delete(target), Ok(()));
        }
    });
}

/// Rule 25: "Slot 1 holds the one for the table itself, and no other capability names that
/// table."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_second_name_for_the_kernels_table_breaks_rule_25() {
    on_core_with_devices(|os| {
        let own_name = in_kernels_table(1);
        assert_eq!(os.copy(own_name, own(SPARE), Rights::ALL, 0), Ok(()));
        is_broken(os, 25);
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.check_all(), Ok(()));
        // Slot 1 is empty, or holds the name of another table.
        assert_eq!(os.move_cap(own_name, own(SPARE)), Ok(()));
        is_broken(os, 25);
        let through_spare = Place::Table {
            via: at(SPARE),
            index: 1,
        };
        assert_eq!(os.copy(own(1), through_spare, Rights::ALL, 0), Ok(()));
        is_broken(os, 25);
        assert_eq!(os.delete(through_spare), Ok(()));
        assert_eq!(os.move_cap(own(SPARE), through_spare), Ok(()));
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// The kernel's table is a CapTable like others for the rules 9 and 15: every connection is
/// in the tree, and an empty slot is all zero.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn the_kernels_table_is_checked_like_others() {
    on_core_with_devices(|os| {
        driver_scene(os);
        connect(os, KEYBOARD, BADGED_BELL);
        breaks(os, CONNECTIONS, 1, &[15]);
        breaks(os, connection_slot(SERIAL) + 8, at(BELL) + 1, &[15, 9]);
        // A badge that its parent does not have.
        let badge = word_with(os, connection_slot(KEYBOARD), 0b110);
        breaks(os, badge, 0b111, &[12]);
    });
}
