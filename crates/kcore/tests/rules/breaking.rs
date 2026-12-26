//! `check_all` must report the rules of M3 when they are broken. These tests
//! write into the RAM of the core, behind its back, and undo it again.
//!
//! `check_all` cannot see the rules 2, 22 and 23. Rule 5 follows from others.

use super::{ADDRESS, READ, make, map_three_tables, object_in, thread};
use crate::common::kernel::offset;
use crate::common::machine::{ADDRESS as ADDRESS_BITS, ODD};
use crate::common::model::{Kind, SLOT, entry_address, indices};
use crate::common::{BOOT_TABLES, Os, SMALL_START, SPACE, TABLE, THREAD_START, at, on_core, own};

/// Changes one word, expects that `check_all` reports one of the `rules`, and
/// changes the word back.
#[track_caller]
pub(super) fn breaks(os: &Os, at: u64, value: u64, rules: &[u8]) {
    assert_eq!(os.check_all(), Ok(()), "before the change");
    let ram = os.ram().unwrap();
    let old = ram.read(at);
    assert_ne!(old, value, "this changes nothing");
    ram.write(at, value);
    let found = os.check_all();
    ram.write(at, old);
    let expected = |rule: &u8| {
        let start = format!("check_all: rule {rule} is broken");
        found
            .as_ref()
            .is_err_and(|broken| broken.starts_with(&start))
    };
    assert!(
        rules.iter().any(expected),
        "{at:#x} = {value:#x} breaks {rules:?}, and check_all says {found:?}"
    );
    assert_eq!(os.check_all(), Ok(()), "after the change");
}

/// Changes one word in a way that breaks nothing.
#[track_caller]
pub(super) fn is_fine(os: &Os, at: u64, value: u64) {
    let ram = os.ram().unwrap();
    let old = ram.read(at);
    ram.write(at, value);
    assert_eq!(os.check_all(), Ok(()), "{at:#x} = {value:#x}");
    ram.write(at, old);
}

/// Maps three tables (slots 10 to 12) and a Page (slot 13) at [`ADDRESS`], and
/// leaves a Page (14) and a PageTable (15) unmapped. Returns the entries on the
/// way.
fn whole_map(os: &mut Os) -> [u64; 4] {
    make(os, Kind::PageTable, 3, 10);
    make(os, Kind::Page, 2, 13);
    make(os, Kind::PageTable, 1, 15);
    map_three_tables(os, 10, SPACE, ADDRESS);
    assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
    [10, 11, 12, 13].map(|slot| os.cap(at(slot)).mapped.unwrap())
}

/// "The back link of the entry names the capability's slot", and "An entry is
/// empty exactly if its back link is 0, and then the entry itself is 0 too."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_back_link_breaks_rule_6() {
    on_core(|os| {
        let entries = whole_map(os);
        for (entry, slot) in entries.into_iter().zip(10..) {
            let link = entry + offset::BACK_LINK;
            assert_eq!(os.ram().unwrap().read(link), at(slot) + 1);
            // None, boot, an empty slot, and a slot with another mapping or none.
            let other = if slot == 13 { 12 } else { 13 };
            for wrong in [
                0,
                u64::MAX,
                at(20) + 1,
                at(other) + 1,
                at(14) + 1,
                at(1) + 1,
            ] {
                breaks(os, link, wrong, &[6]);
            }
        }
        // An empty entry with a back link, and a cleared one without.
        let empty = entries[3] + 8;
        breaks(os, empty + offset::BACK_LINK, at(13) + 1, &[6]);
        breaks(os, empty, 0x4b_8000, &[6]);
        breaks(os, entries[3], 0, &[6]);
    });
}

/// "The entry points to the capability's object and allows no more than its
/// rights."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_entry_breaks_rule_6() {
    on_core(|os| {
        let entries = whole_map(os);
        let ram = os.ram().unwrap();
        for entry in entries {
            let value = ram.read(entry);
            breaks(os, entry, value ^ 0x1000, &[6, 19]);
            // The bits that the processor sets are ignored.
            for bit in [1 << 62, 1 << 2, 1 << 62 | 1 << 2] {
                is_fine(os, entry, value ^ bit);
            }
        }
        // A copy with only Read, mapped as writable and executable.
        let page = object_in(os, 13);
        assert_eq!(os.copy(own(13), own(16), READ, 0), Ok(()));
        assert_eq!(os.map_page(16, SPACE, ADDRESS + 0x1000, READ), Ok(()));
        let entry = os.cap(at(16)).mapped.unwrap();
        for access in &ODD.tables.pages[1..] {
            breaks(os, entry, page | access, &[6]);
        }
        // Slot 13 has every right, so more access there is allowed.
        is_fine(os, entries[3], page | ODD.tables.pages[3]);
    });
}

/// "every capability that records a mapping names an entry for programs, in a
/// live PageTable or AddressSpace". The third word of a slot is the entry, plus 1.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_mapping_in_a_capability_breaks_rule_6() {
    on_core(|os| {
        let entries = whole_map(os);
        // The entry of a PageTable that is not live any more.
        let gone = object_in(os, 15);
        assert_eq!(os.delete(own(15)), Ok(()));
        let kernels = entry_address(object_in(os, SPACE), 300);
        let ram = os.ram().unwrap();
        // The word that holds the mapping is the only one with this value.
        let word = |slot: u64, value: u64| {
            let words = (0..SLOT).step_by(8).map(move |byte| at(slot) + byte);
            let mut same = words.filter(|word| ram.read(*word) == value);
            let found = same.next().unwrap();
            assert_eq!(same.next(), None);
            found
        };
        for (entry, slot) in entries.into_iter().zip(10..) {
            let mapping = word(slot, entry + 1);
            // Not mapped, another entry, the kernel's half, a dead table, and
            // other RAM.
            for wrong in [0, entry + 9, kernels + 1, gone + 1, SMALL_START + 1] {
                breaks(os, mapping, wrong, &[6]);
            }
        }
    });
}

/// Rule 16, one word of a Thread after another: its state, its priority and its
/// links.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_wrong_thread_breaks_rule_16() {
    on_core(|os| {
        let objects = [10, 11, 12, 13, 14].map(|slot| thread(os, slot, 5));
        for slot in 10..=13 {
            assert_eq!(os.start(slot), Ok(()));
        }
        let [runs, first, middle, last, stopped] = objects;
        assert_eq!(os.schedule(), Some(runs));
        assert_eq!(os.queue(5), [first, middle, last]);
        let wrong = |thread: u64, field: u64, values: &[u64]| {
            for value in values {
                breaks(os, thread + field, *value, &[16]);
            }
        };
        // "The current Thread is Running, and no other one is."
        wrong(runs, offset::STATE, &[0, 1, 10]);
        for waits in [first, middle, last] {
            wrong(waits, offset::STATE, &[0, 2, 10, u64::MAX]);
        }
        wrong(stopped, offset::STATE, &[1, 2, 10]);
        // "The rest of a turn is at most a whole turn, and for a Ready Thread at
        // least 1." The current one can have used all of it.
        for thread in objects {
            wrong(thread, offset::TURN, &[ODD.turn + 1, u64::MAX]);
        }
        wrong(middle, offset::TURN, &[0]);
        is_fine(os, runs + offset::TURN, 0);
        // "A Ready Thread is in the queue of its priority". "Every priority is at
        // most 63."
        wrong(middle, offset::PRIORITY, &[4, 6, 64]);
        for thread in [runs, stopped] {
            wrong(thread, offset::PRIORITY, &[64, u64::MAX]);
        }
        // "The links of a queue agree in both directions, its ends are the ones
        // the kernel remembers".
        for (thread, field) in [
            (first, offset::NEXT),
            (middle, offset::NEXT),
            (middle, offset::PREVIOUS),
            (last, offset::PREVIOUS),
        ] {
            wrong(thread, field, &[0, thread + 1, stopped + 1, runs + 1]);
        }
        // The last one leads to the first one, and the other way round.
        wrong(first, offset::PREVIOUS, &[0, middle + 1, stopped + 1]);
        wrong(last, offset::NEXT, &[0, middle + 1, stopped + 1]);
        // "A Thread in no queue and in no list of callers has no links."
        for thread in [runs, stopped] {
            for field in [offset::NEXT, offset::PREVIOUS] {
                wrong(thread, field, &[first + 1, thread + 1]);
            }
        }
    });
}

/// "no dying one, is in the queue of a priority. […] A dying Thread is Stopped."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_dying_thread_that_is_not_stopped_breaks_rule_16() {
    on_core(|os| {
        let object = thread(os, 10, 5);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.dying(), [object]);
        for state in [1, 2] {
            breaks(os, object + offset::STATE, state, &[16]);
        }
    });
}

/// Rule 19: "PageTables of levels 3 and 2 lead only to PageTables, and those of
/// level 1 only to Pages." Swaps what two capabilities are mapped to, with all
/// links right, so that only the level is wrong.
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_page_in_the_wrong_level_breaks_rule_19() {
    on_core(|os| {
        make(os, Kind::PageTable, 4, 10);
        make(os, Kind::Page, 1, 14);
        map_three_tables(os, 10, SPACE, ADDRESS);
        // Slot 13 goes next to slot 12 in the table of level 2, and the Page into
        // slot 13.
        let next = ADDRESS + (1 << 21);
        assert_eq!(os.map_table(13, SPACE, next), Ok(()));
        assert_eq!(os.map_page(14, SPACE, next, READ), Ok(()));
        let [_, _, two, one] = indices(next);
        let upper = entry_address(object_in(os, 11), two + 1);
        let lower = entry_address(object_in(os, 13), one);

        // Move the Page's mapping one level up by hand: entry, back link and the
        // capability's own word.
        let ram = os.ram().unwrap();
        let slot = at(14);
        let words = (0..SLOT).step_by(8).map(|byte| slot + byte);
        let mapping = { words }.find(|word| ram.read(*word) == lower + 1).unwrap();
        let changes = [
            (upper, ram.read(lower)),
            (upper + offset::BACK_LINK, slot + 1),
            (lower, 0),
            (lower + offset::BACK_LINK, 0),
            (mapping, upper + 1),
        ];
        let old = changes.map(|(word, _)| (word, ram.read(word)));
        for (word, value) in changes {
            ram.write(word, value);
        }
        let found = os.check_all().unwrap_err();
        assert!(found.starts_with("check_all: rule 19 is broken"), "{found}");
        for (word, value) in old {
            ram.write(word, value);
        }
        assert_eq!(os.check_all(), Ok(()));
    });
}

/// Rule 20: "The entries for the kernel in each AddressSpace are equal to those
/// that boot made, and their back links are 0."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn a_changed_kernel_entry_breaks_rule_20() {
    on_core(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        let spaces = [object_in(os, 9), BOOT_TABLES[0]];
        let ram = os.ram().unwrap();
        for space in spaces {
            for index in [256, 257, 300, 510, 511] {
                let entry = entry_address(space, index);
                let value = ram.read(entry);
                breaks(os, entry, value ^ 0x1000, &[20]);
                breaks(os, entry, value ^ 1, &[20]);
                breaks(os, entry + offset::BACK_LINK, u64::MAX, &[20]);
                breaks(os, entry + offset::BACK_LINK, at(1) + 1, &[20]);
                for bit in [1 << 62, 1 << 2] {
                    is_fine(os, entry, value ^ bit);
                }
            }
        }
    });
}

/// Rule 21: "The Pages and PageTables that boot made without a capability overlap
/// no object that a capability names, and no Untyped."
#[test]
#[cfg_attr(miri, ignore = "`check_all` takes Miri minutes, and it only reads")]
fn boot_ram_in_an_untyped_breaks_rule_21() {
    on_core(|os| {
        make(os, Kind::Page, 1, 10);
        let page = object_in(os, 10);
        let ram = os.ram().unwrap();
        // The entries for the table of level 1 and for both Pages.
        let entries = [
            entry_address(BOOT_TABLES[2], 0),
            entry_address(BOOT_TABLES[3], 1),
            entry_address(BOOT_TABLES[3], 2),
        ];
        for entry in entries {
            let bits = ram.read(entry) & !ADDRESS_BITS;
            // An Untyped, an object in one, the CapTable, and the Thread.
            // Where a PageTable is expected, the checker may first find that what is
            // there is none.
            let rules: &[u8] = if entry == entries[0] {
                &[21, 6, 19]
            } else {
                &[21]
            };
            for inside in [SMALL_START, page, TABLE, THREAD_START & ADDRESS_BITS] {
                breaks(os, entry, bits | inside, rules);
            }
        }
    });
}
