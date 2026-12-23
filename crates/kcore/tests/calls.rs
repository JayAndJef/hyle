//! Tests of `kcore::calls` against `docs/spec/syscalls.md` and `docs/spec/abi.md`:
//! the numbers go in as a program puts them into registers, and the results are
//! stated by hand.
//!
//! What the operations do in detail is tested in `spec.rs`. Here it is about
//! numbers, names, the order of errors, calls that end their own caller, and what
//! `handle` does with the registers of the caller.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

#[path = "common/machine.rs"]
mod machine;
#[path = "common/mem.rs"]
mod mem;

use std::num::NonZeroU32;

use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::{Outcome, call, handle};
use kcore::cap::{Cap, Rights};
use kcore::invariants::check_all;
use kcore::machine::{Machine, REGISTERS};
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;
use proptest::prelude::*;
use proptest::test_runner::Config;

use machine::{ADDRESS, BootSpace, ODD, X86, fill_boot_tables};
use mem::Ram;

const RETYPE: u64 = 1;
const COPY: u64 = 2;
const MOVE: u64 = 3;
const DELETE: u64 = 4;
const REVOKE: u64 = 5;
const MAP_PAGE: u64 = 6;
const MAP_TABLE: u64 = 7;
const UNMAP: u64 = 8;
const ATTACH: u64 = 9;
const SET_REGISTERS: u64 = 10;
const SET_PRIORITY: u64 = 11;
const START: u64 = 12;
const STOP: u64 = 13;
const YIELD: u64 = 14;

const SUCCESS: Outcome = Outcome::Return(0);
const INVALID_CALL: Outcome = Outcome::Return(1);
const INVALID_SLOT: Outcome = Outcome::Return(2);
const EMPTY_SLOT: Outcome = Outcome::Return(3);
const SLOT_IN_USE: Outcome = Outcome::Return(4);
const WRONG_KIND: Outcome = Outcome::Return(5);
const INVALID_TYPE: Outcome = Outcome::Return(6);
const INVALID_SIZE: Outcome = Outcome::Return(7);
const INVALID_COUNT: Outcome = Outcome::Return(8);
const NOT_ENOUGH_RAM: Outcome = Outcome::Return(9);
const DEVICE_MEMORY: Outcome = Outcome::Return(10);
const CANNOT_COPY: Outcome = Outcome::Return(11);
const INVALID_BADGE: Outcome = Outcome::Return(12);
const INVALID_ADDRESS: Outcome = Outcome::Return(13);
const INVALID_ACCESS: Outcome = Outcome::Return(14);
const ALREADY_MAPPED: Outcome = Outcome::Return(15);
const ADDRESS_IN_USE: Outcome = Outcome::Return(16);
const NO_PAGE_TABLE: Outcome = Outcome::Return(17);
const TABLE_NOT_EMPTY: Outcome = Outcome::Return(18);
const INVALID_PRIORITY: Outcome = Outcome::Return(19);
const NOT_STOPPED: Outcome = Outcome::Return(20);
const NOT_CONFIGURED: Outcome = Outcome::Return(21);

// The types of objects.
const UNTYPED: u64 = 0;
const CAP_TABLE: u64 = 1;
const THREAD: u64 = 2;
const ENDPOINT: u64 = 3;
const PAGE_TABLE: u64 = 6;
const PAGE: u64 = 7;
const ADDRESS_SPACE: u64 = 8;

const RAM: u64 = 0x4a_0000;
/// The 16 KiB that the Untyped in slot 4 covers.
const FREE: u64 = RAM + 0x4000;
/// The 64 KiB that the Untyped in slot 6 covers: enough for 8 tables.
const ROOMY: u64 = RAM + 0x1_0000;
/// The first program's Thread.
const FIRST: u64 = RAM + 0x800;
/// Where boot puts the tables and the only Page of the first program.
const SPACE: BootSpace = BootSpace {
    slot: 3,
    tables: [RAM + 0x2000, RAM + 0x8000, RAM + 0xa000, RAM + 0xc000],
    pages: &[(0x1000, RAM + 0xe000, 2)],
};
/// The last slot of the program's CapTable.
const LAST: u64 = 31;

/// Slot `index` of the table that the caller's slot `table` names.
const fn inside(table: u64, index: u64) -> u64 {
    table << 32 | index
}

/// A kernel whose current Thread is the first program, with priority 63:
///
/// | Slot | Holds |
/// |---|---|
/// | 1 | Its CapTable, with 31 slots |
/// | 2 | Its Thread |
/// | 3 | Its AddressSpace |
/// | 4 | An Untyped of 16 KiB |
/// | 5 | An Untyped of 8 KiB of device memory |
/// | 6 | An Untyped of 64 KiB |
struct Os {
    core: Core,
    /// Slot 1 of the program's CapTable.
    table: SlotAddr,
    machine: Machine,
    /// Declared after `core`, and so dropped after it.
    ram: Ram,
}

impl Os {
    fn boot() -> Self {
        Self::boot_on(ODD)
    }

    fn boot_on(machine: Machine) -> Self {
        let (ram, window) = Ram::new(32, RAM);
        fill_boot_tables(&ram, &machine.tables, &SPACE);
        let mut core = Core::new(window, PhysAddr::new(RAM), machine);
        let bits = |bits| SizeBits::new(bits).unwrap();
        let table = core.boot_table(PhysAddr::new(RAM + 0x1000), bits(11));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let thread = slot(&core, 2);
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(FIRST));
        let space = slot(&core, SPACE.slot);
        let top = PhysAddr::new(SPACE.tables[0]);
        core.boot_object(space, BootObject::AddressSpace, top);
        for (index, start, size, device) in [
            (4, FREE, 14, false),
            (5, 0xfee0_0000, 13, true),
            (6, ROOMY, 16, false),
        ] {
            let untyped = slot(&core, index);
            core.boot_untyped(untyped, PhysAddr::new(start), bits(size), device);
        }
        core.attach(thread, 1, table).unwrap();
        core.attach(thread, 2, space).unwrap();
        core.boot_start(thread, Priority::HIGHEST).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(FIRST)));
        let _ = core.take_flush();
        let mut os = Self {
            core,
            table,
            machine,
            ram,
        };
        os.check();
        // The first retype has to clear the RAM. Do that now, so that most calls
        // finish in one run.
        for untyped in [4, 6] {
            os.succeeds(RETYPE, &[untyped, ENDPOINT, 0, 1, 10]);
            os.succeeds(DELETE, &[10]);
        }
        os
    }

    /// Makes a call once, with a budget of `steps`. Registers that `arguments`
    /// does not mention hold rubbish.
    fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Outcome {
        let mut registers = [0xdead_beef_dead_beef; 5];
        registers[..arguments.len()].copy_from_slice(arguments);
        let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
        let outcome = call(&mut self.core, number, registers, &mut budget);
        self.check();
        outcome
    }

    /// Makes a call until it ends, with a budget of `steps` for each run. Returns
    /// the result and how often it was [`Outcome::Again`]. Asks `take_flush`
    /// between two runs, as the kernel does.
    fn finish(&mut self, number: u64, arguments: &[u64], steps: u32) -> (Outcome, u32) {
        for again in 0..1000 {
            let outcome = self.call(number, arguments, steps);
            if outcome != Outcome::Again {
                return (outcome, again);
            }
            let _ = self.core.take_flush();
        }
        panic!("call {number} with {arguments:x?} never ends");
    }

    fn succeeds(&mut self, number: u64, arguments: &[u64]) {
        let (outcome, _) = self.finish(number, arguments, 100);
        assert_eq!(outcome, SUCCESS, "call {number} with {arguments:x?}");
    }

    /// Checks that a call fails with `error` and changes no slot.
    fn fails(&mut self, number: u64, arguments: &[u64], error: Outcome) {
        let before = self.picture();
        let outcome = self.call(number, arguments, 100);
        assert_eq!(outcome, error, "call {number} with {arguments:x?}");
        assert_eq!(self.picture(), before, "call {number} with {arguments:x?}");
    }

    /// Returns what the program's slot `index` holds.
    fn cap(&self, index: u64) -> Cap {
        self.core.cap(self.core.slot(self.table, index).unwrap())
    }

    /// Returns what all slots hold. Miri is too slow for this and only looks for
    /// undefined behaviour in the calls.
    fn picture(&self) -> Vec<Cap> {
        let last = if cfg!(miri) { 0 } else { LAST };
        (1..=last).map(|index| self.cap(index)).collect()
    }

    /// Checks the invariants, except under Miri, which is too slow for it.
    fn check(&self) {
        if !cfg!(miri) {
            assert_eq!(check_all(&self.core), Ok(()));
        }
    }
}

fn page(object: u64, rights: Rights) -> Cap {
    Cap::Page {
        object: PhysAddr::new(object),
        rights,
        device: false,
        mapped: None,
    }
}

fn endpoint(object: u64, rights: Rights, badge: u64) -> Cap {
    Cap::Endpoint {
        object: PhysAddr::new(object),
        rights,
        badge,
    }
}

// What each call does.

/// syscalls.md, "retype": the numbers of the types, and the order of the
/// arguments.
#[test]
fn retype_makes_each_type_of_object() {
    let object = PhysAddr::new(FREE);
    let bits = |bits| SizeBits::new(bits).unwrap();
    let types = [
        (
            (UNTYPED, 13),
            Cap::Untyped {
                start: object,
                size: bits(13),
                used: 0,
                device: false,
            },
        ),
        (
            (CAP_TABLE, 7),
            Cap::CapTable {
                object,
                size: bits(7),
            },
        ),
        ((THREAD, 0), Cap::Thread { object }),
        ((ENDPOINT, 0), endpoint(FREE, Rights::ALL, 0)),
        (
            (4, 0),
            Cap::Notification {
                object,
                rights: Rights::ALL,
                badge: 0,
            },
        ),
        ((5, 0), Cap::Reply { object }),
        (
            (PAGE_TABLE, 0),
            Cap::PageTable {
                object,
                mapped: None,
            },
        ),
        ((PAGE, 0), page(FREE, Rights::ALL)),
        ((ADDRESS_SPACE, 0), Cap::AddressSpace { object }),
    ];
    for ((kind, size), expected) in types {
        let mut os = Os::boot();
        os.succeeds(RETYPE, &[4, kind, size, 1, 10]);
        assert_eq!(os.cap(10), expected);
        assert_eq!(os.cap(11), Cap::Empty);
    }
}

#[test]
fn retype_puts_objects_into_neighbouring_slots() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, PAGE, 0, 3, 10]);
    for (index, object) in [(10, FREE), (11, FREE + 0x1000), (12, FREE + 0x2000)] {
        assert_eq!(os.cap(index), page(object, Rights::ALL));
    }
    assert_eq!(os.cap(13), Cap::Empty);
}

/// abi.md: "`rights` has bit 0 for Read, bit 1 for Write and bit 2 for Extra. The
/// kernel ignores the other bits".
#[test]
fn copy_reads_rights_from_three_bits() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    let ignored = !7;
    for bits in 0..8 {
        let rights = Rights {
            read: bits & 1 != 0,
            write: bits & 2 != 0,
            extra: bits & 4 != 0,
        };
        for bits in [bits, bits | ignored] {
            os.succeeds(COPY, &[10, 11, bits, 0]);
            assert_eq!(os.cap(11), endpoint(FREE, rights, 0));
            os.succeeds(DELETE, &[11]);
        }
    }
}

#[test]
fn copy_sets_a_badge_of_64_bits() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    os.succeeds(COPY, &[10, 11, 7, u64::MAX]);
    assert_eq!(os.cap(11), endpoint(FREE, Rights::ALL, u64::MAX));
    // A badge of 0 keeps the one of the source.
    os.succeeds(COPY, &[11, 12, 7, 0]);
    assert_eq!(os.cap(12), endpoint(FREE, Rights::ALL, u64::MAX));
}

#[test]
fn move_delete_and_revoke_do_what_they_say() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, PAGE, 0, 1, 10]);
    os.succeeds(MOVE, &[10, 11]);
    assert_eq!(os.cap(10), Cap::Empty);
    assert_eq!(os.cap(11), page(FREE, Rights::ALL));

    os.succeeds(COPY, &[11, 12, 1, 0]);
    os.succeeds(DELETE, &[11]);
    assert_eq!(os.cap(11), Cap::Empty);
    assert_ne!(os.cap(12), Cap::Empty);
    // "Deleting an empty slot succeeds."
    os.succeeds(DELETE, &[11]);

    os.succeeds(REVOKE, &[4]);
    assert_eq!(os.cap(12), Cap::Empty);
    assert_ne!(os.cap(4), Cap::Empty);
}

/// syscalls.md, "Naming a slot", in every argument that is a name.
#[test]
fn every_call_reaches_slots_of_other_tables() {
    let mut os = Os::boot();
    // Slot 8 names a table with 7 slots.
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 8]);
    os.succeeds(MOVE, &[4, inside(8, 1)]);
    assert_eq!(os.cap(4), Cap::Empty);
    os.succeeds(RETYPE, &[inside(8, 1), ENDPOINT, 0, 2, inside(8, 2)]);
    os.succeeds(COPY, &[inside(8, 3), inside(8, 7), 7, 0]);
    // Slot 1 of the program's table names that table.
    os.succeeds(MOVE, &[inside(8, 7), inside(1, 20)]);
    assert_eq!(os.cap(20), endpoint(FREE + 0x240, Rights::ALL, 0));
    os.succeeds(REVOKE, &[inside(8, 3)]);
    assert_eq!(os.cap(20), Cap::Empty);
    os.succeeds(MOVE, &[inside(8, 2), 21]);
    os.succeeds(DELETE, &[inside(1, 21)]);
    assert_eq!(os.cap(21), Cap::Empty);
}

// Errors.

#[test]
fn unknown_numbers_are_refused() {
    let mut os = Os::boot();
    // The two debug calls belong to another crate.
    let debug = [0xd000, 0xd001];
    let others = [0, 15, 1 << 32 | DELETE, u64::MAX];
    for number in debug.into_iter().chain(others) {
        os.fails(number, &[2, 3, 4, 5, 6], INVALID_CALL);
    }
}

/// Finding a slot fails in the same way in every call. "The kernel looks at
/// `table` first [...]. Only then does it look at `index`."
#[test]
fn a_name_fails_in_the_same_way_in_every_call() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 7, 1, 8]);
    let wrong = [
        (0, INVALID_SLOT),
        (LAST + 1, INVALID_SLOT),
        (u64::from(u32::MAX), INVALID_SLOT),
        (inside(LAST + 1, 1), INVALID_SLOT),
        (inside(u64::from(u32::MAX), 0), INVALID_SLOT),
        (inside(8, 0), INVALID_SLOT),
        (inside(8, 2), INVALID_SLOT),
        (inside(9, 0), EMPTY_SLOT),
        (inside(9, 1), EMPTY_SLOT),
        (inside(2, 1), WRONG_KIND),
        (inside(10, 0), WRONG_KIND),
    ];
    for (name, error) in wrong {
        os.fails(RETYPE, &[name, PAGE, 0, 1, 20], error);
        os.fails(RETYPE, &[4, PAGE, 0, 1, name], error);
        os.fails(COPY, &[name, 20, 7, 0], error);
        os.fails(COPY, &[10, name, 7, 0], error);
        os.fails(MOVE, &[name, 20], error);
        os.fails(MOVE, &[10, name], error);
        os.fails(DELETE, &[name], error);
        os.fails(REVOKE, &[name], error);
    }
}

/// Starts with everything wrong and repairs one thing after another.
#[test]
fn retype_reports_errors_in_order() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    let past = LAST + 1;
    let through_empty = inside(20, 1);
    let through_thread = inside(2, 1);

    // The numbers.
    os.fails(RETYPE, &[past, 9, 3, 0, past], INVALID_TYPE);
    os.fails(RETYPE, &[past, u64::MAX, 3, 0, past], INVALID_TYPE);
    os.fails(RETYPE, &[past, PAGE, 3, 0, past], INVALID_SIZE);
    os.fails(RETYPE, &[past, UNTYPED, 5, 0, past], INVALID_SIZE);
    os.fails(RETYPE, &[past, UNTYPED, 48, 0, past], INVALID_SIZE);
    os.fails(RETYPE, &[past, CAP_TABLE, 6, 0, past], INVALID_SIZE);
    os.fails(RETYPE, &[past, CAP_TABLE, 256 + 7, 0, past], INVALID_SIZE);
    os.fails(RETYPE, &[past, PAGE, 0, 0, past], INVALID_COUNT);
    os.fails(RETYPE, &[past, PAGE, 0, 257, past], INVALID_COUNT);
    // Finding `source`, while `target` cannot be found for another reason.
    os.fails(RETYPE, &[past, PAGE, 0, 2, through_empty], INVALID_SLOT);
    os.fails(RETYPE, &[through_empty, PAGE, 0, 2, past], EMPTY_SLOT);
    os.fails(RETYPE, &[through_thread, PAGE, 0, 2, past], WRONG_KIND);
    // Finding `target`, while `source` holds the wrong thing.
    os.fails(RETYPE, &[20, PAGE, 0, 2, past], INVALID_SLOT);
    os.fails(RETYPE, &[20, PAGE, 0, 2, through_thread], WRONG_KIND);
    os.fails(RETYPE, &[2, PAGE, 0, 2, through_empty], EMPTY_SLOT);
    // The second of the two slots does not exist.
    os.fails(RETYPE, &[20, PAGE, 0, 2, LAST], INVALID_SLOT);
    // The slots exist, and `target` is in use.
    os.fails(RETYPE, &[20, ENDPOINT, 0, 2, 9], EMPTY_SLOT);
    os.fails(RETYPE, &[2, ENDPOINT, 0, 2, 9], WRONG_KIND);
    os.fails(RETYPE, &[5, ENDPOINT, 0, 2, 9], DEVICE_MEMORY);
    os.fails(RETYPE, &[5, PAGE, 0, 2, 9], SLOT_IN_USE);
    os.fails(RETYPE, &[4, PAGE, 0, 5, 6], SLOT_IN_USE);
    // Four Pages fit into the Untyped, but not five, and one part is in use.
    os.fails(RETYPE, &[4, PAGE, 0, 5, 11], NOT_ENOUGH_RAM);
    os.fails(RETYPE, &[4, PAGE, 0, 4, 11], NOT_ENOUGH_RAM);
    os.succeeds(RETYPE, &[4, PAGE, 0, 3, 11]);
}

#[test]
fn copy_reports_errors_in_order() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    os.succeeds(COPY, &[10, 11, 7, 5]);
    let past = LAST + 1;
    // Finding the slots.
    os.fails(COPY, &[past, inside(20, 1), 7, 9], INVALID_SLOT);
    os.fails(COPY, &[inside(20, 1), past, 7, 9], EMPTY_SLOT);
    os.fails(COPY, &[20, past, 7, 9], INVALID_SLOT);
    os.fails(COPY, &[20, inside(2, 1), 7, 9], WRONG_KIND);
    // `target` is in use from here on.
    os.fails(COPY, &[20, 1, 7, 9], EMPTY_SLOT);
    os.fails(COPY, &[4, 1, 7, 9], CANNOT_COPY);
    os.fails(COPY, &[5, 1, 7, 0], CANNOT_COPY);
    os.fails(COPY, &[2, 1, 7, 9], INVALID_BADGE);
    os.fails(COPY, &[11, 1, 7, 9], INVALID_BADGE);
    os.fails(COPY, &[11, 1, 7, 0], SLOT_IN_USE);
    os.fails(COPY, &[10, 10, 7, 9], SLOT_IN_USE);
    os.succeeds(COPY, &[10, 12, 7, 9]);
}

#[test]
fn move_reports_errors_in_order() {
    let mut os = Os::boot();
    let past = LAST + 1;
    os.fails(MOVE, &[past, inside(20, 1)], INVALID_SLOT);
    os.fails(MOVE, &[inside(20, 1), past], EMPTY_SLOT);
    os.fails(MOVE, &[20, past], INVALID_SLOT);
    os.fails(MOVE, &[20, inside(2, 1)], WRONG_KIND);
    os.fails(MOVE, &[20, 1], EMPTY_SLOT);
    os.fails(MOVE, &[20, 20], EMPTY_SLOT);
    os.fails(MOVE, &[4, 1], SLOT_IN_USE);
    // "Moving a capability to its own slot fails with `SlotInUse`."
    os.fails(MOVE, &[4, 4], SLOT_IN_USE);
    os.succeeds(MOVE, &[4, 20]);
}

#[test]
fn revoke_needs_a_capability() {
    let mut os = Os::boot();
    os.fails(REVOKE, &[20], EMPTY_SLOT);
}

/// syscalls.md: `EmptySlot` if "`table` is 0 and the caller has no CapTable".
/// Numbers are still checked first.
#[test]
fn a_caller_without_a_table_can_name_nothing() {
    let mut os = Os::boot();
    // The Thread's own capability for the table is a copy of the one in slot 1.
    os.succeeds(REVOKE, &[1]);
    for name in [1, 0, inside(1, 1), LAST + 1] {
        os.fails(DELETE, &[name], EMPTY_SLOT);
        os.fails(REVOKE, &[name], EMPTY_SLOT);
        os.fails(MOVE, &[name, name], EMPTY_SLOT);
        os.fails(COPY, &[name, name, 7, 0], EMPTY_SLOT);
        os.fails(RETYPE, &[name, PAGE, 0, 1, name], EMPTY_SLOT);
    }
    os.fails(RETYPE, &[4, 9, 0, 1, 10], INVALID_TYPE);
    os.fails(15, &[4], INVALID_CALL);
}

// Calls that end their caller.

/// Makes a CapTable with 7 slots in slot 8 and moves the only capability for the
/// current Thread into its slot 1.
fn hide_thread(os: &mut Os) {
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 8]);
    os.succeeds(MOVE, &[2, inside(8, 1)]);
}

#[test]
fn a_program_can_delete_its_own_thread() {
    let mut os = Os::boot();
    os.succeeds(COPY, &[2, 10, 7, 0]);
    // The other capability keeps the Thread alive.
    os.succeeds(DELETE, &[2]);
    assert_eq!(os.call(DELETE, &[10], 1), Outcome::NotCurrent);
    assert_eq!(os.core.current(), None);
}

#[test]
fn a_program_can_revoke_its_own_thread() {
    for steps in [1, 2, 100] {
        let mut os = Os::boot();
        os.succeeds(RETYPE, &[4, THREAD, 0, 1, 10]);
        let thread = os.core.slot(os.table, 10).unwrap();
        os.succeeds(ATTACH, &[10, 1, 1]);
        os.succeeds(ATTACH, &[10, 2, 3]);
        os.core.stop_current();
        os.core.boot_start(thread, Priority::HIGHEST).unwrap();
        assert_eq!(os.core.schedule(), Some(PhysAddr::new(FREE)));
        // The first step ends the Thread. With 1 step the call is not finished,
        // but it must not run again.
        assert_eq!(os.call(REVOKE, &[4], steps), Outcome::NotCurrent);
        assert_eq!(os.core.current(), None);
    }
}

/// The first run deletes the table and the second one empties its slot 1.
#[test]
fn revoke_can_run_again_before_the_caller_dies() {
    let mut os = Os::boot();
    hide_thread(&mut os);
    assert_eq!(os.finish(REVOKE, &[4], 1), (Outcome::NotCurrent, 1));
}

/// The caller's death counts more than the error of the same run.
#[test]
fn a_revoke_that_fails_can_still_end_its_caller() {
    let mut os = Os::boot();
    hide_thread(&mut os);
    // The Untyped goes into the next slot of the table that is made from it.
    os.succeeds(MOVE, &[4, inside(8, 2)]);
    let name = inside(8, 2);
    let slot = os.core.slot(os.core.slot(os.table, 8).unwrap(), 2).unwrap();
    assert_eq!(os.call(REVOKE, &[name], 100), Outcome::NotCurrent);
    // The table is not finished, so its slot can still be read. That it is empty
    // shows that the run ended with `EmptySlot`.
    assert_eq!(os.core.cap(slot), Cap::Empty);
    assert!(os.core.oldest_dying().is_some());
}

/// syscalls.md, "retype": "One of those dying children can hold the last
/// capability for the calling Thread."
#[test]
fn a_retype_can_end_its_caller() {
    for steps in [1, 100] {
        let mut os = Os::boot();
        hide_thread(&mut os);
        // The table is dying, but its slots still count.
        os.succeeds(DELETE, &[8]);
        assert!(os.core.current().is_some());
        // One Page fits in the free part, so nothing has to be emptied.
        os.succeeds(RETYPE, &[4, PAGE, 0, 1, 10]);
        os.succeeds(DELETE, &[10]);
        assert!(os.core.current().is_some());
        let outcome = os.call(RETYPE, &[4, PAGE, 0, 4, 10], steps);
        assert_eq!(outcome, Outcome::NotCurrent);
        assert_eq!(os.cap(10), Cap::Empty);
    }
}

/// The kernel asks `current` after `sweep`, which is no call.
#[test]
fn a_thread_can_die_between_two_calls() {
    let mut os = Os::boot();
    hide_thread(&mut os);
    os.succeeds(DELETE, &[8]);
    let mut budget = Budget::new(NonZeroU32::new(100).unwrap());
    assert_eq!(os.core.sweep(&mut budget), Progress::Done);
    assert_eq!(os.core.current(), None);
    // There is nobody to return anything to, whatever the call is.
    assert_eq!(os.call(DELETE, &[4], 1), Outcome::NotCurrent);
    assert_eq!(os.call(99, &[4], 1), Outcome::NotCurrent);
    assert_ne!(os.cap(4), Cap::Empty);
}

// Long calls.

/// A step clears at most 4,096 bytes, so 16 KiB need at least 4 runs of 1 step.
#[test]
fn retype_runs_again_until_the_ram_is_clear() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, PAGE, 0, 4, 10]);
    os.succeeds(REVOKE, &[4]);
    let (outcome, again) = os.finish(RETYPE, &[4, PAGE, 0, 4, 10], 1);
    assert_eq!(outcome, SUCCESS);
    assert!(again >= 4, "cleared 16 KiB in {again} steps");
    assert_eq!(os.cap(13), page(FREE + 0x3000, Rights::ALL));
}

/// Two copies, two dying tables with 7 slots each: 18 steps.
#[test]
fn revoke_runs_again_until_nothing_is_left() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 2, 10]);
    os.succeeds(COPY, &[10, 12, 7, 0]);
    os.succeeds(COPY, &[3, inside(11, 7), 7, 0]);
    let (outcome, again) = os.finish(REVOKE, &[4], 1);
    assert_eq!(outcome, SUCCESS);
    assert!(again > 1, "one step cannot do all of this");
    for index in 10..=12 {
        assert_eq!(os.cap(index), Cap::Empty);
    }
    assert_eq!(os.core.oldest_dying(), None);
    // Nothing is left, so one run is enough.
    assert_eq!(os.finish(REVOKE, &[4], 1), (SUCCESS, 0));
}

/// syscalls.md, "Long calls": "If one of them deletes the capability being
/// revoked, the next run fails with `EmptySlot`, and the remaining descendants
/// stay."
#[test]
fn each_run_finds_its_slots_again() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    for target in 11..=13 {
        os.succeeds(COPY, &[10, target, 7, 0]);
    }
    assert_eq!(os.call(REVOKE, &[10], 1), Outcome::Again);
    os.succeeds(DELETE, &[10]);
    assert_eq!(os.call(REVOKE, &[10], 1), EMPTY_SLOT);
    let left = (11..=13).filter(|index| os.cap(*index) != Cap::Empty);
    assert_eq!(left.count(), 2);
}

// The calls of M3.

/// Makes three PageTables in the slots 11 to 13 and a Page in slot 14.
fn make_map(os: &mut Os) {
    os.succeeds(RETYPE, &[6, PAGE_TABLE, 0, 3, 11]);
    os.succeeds(RETYPE, &[6, PAGE, 0, 1, 14]);
}

/// 1 TiB, where the example in address-spaces.md maps a Page.
const FAR: u64 = 0x100_0000_0000;

/// The example in address-spaces.md with the numbers a program uses, and the
/// entries that an x86-64 processor then finds.
#[test]
fn a_program_maps_a_page() {
    let mut os = Os::boot_on(X86);
    make_map(&mut os);
    os.fails(MAP_PAGE, &[14, 3, FAR, 3], NO_PAGE_TABLE);
    for table in 11..=13 {
        os.succeeds(MAP_TABLE, &[table, 3, FAR]);
    }
    os.succeeds(MAP_PAGE, &[14, 3, FAR, 3]);
    os.fails(MAP_PAGE, &[14, 3, FAR + 0x1000, 1], ALREADY_MAPPED);
    os.fails(MAP_TABLE, &[11, 3, FAR], ALREADY_MAPPED);

    // Bits 39 to 46 of 1 TiB are 2, and all others are 0. A table is present,
    // writable and for programs. The Page is too, and cannot be executed.
    let top = SPACE.tables[0] + 2 * 8;
    let tables = [ROOMY, ROOMY + 0x2000, ROOMY + 0x4000].map(|table| table + 7);
    let entries = [top, ROOMY, ROOMY + 0x2000, ROOMY + 0x4000];
    let values = [
        tables[0],
        tables[1],
        tables[2],
        (ROOMY + 0x6000) | 1 << 63 | 7,
    ];
    for (entry, value) in entries.into_iter().zip(values) {
        assert_eq!(os.ram.read(entry), value, "the entry at {entry:#x}");
    }
    let mapped = |os: &Os, slot| match os.cap(slot) {
        Cap::Page { mapped, .. } | Cap::PageTable { mapped, .. } => mapped.map(PhysAddr::raw),
        other => panic!("{other:?} cannot be mapped"),
    };
    for (slot, entry) in (11..).zip(entries) {
        assert_eq!(mapped(&os, slot), Some(entry));
    }

    os.succeeds(DELETE, &[12]);
    assert_eq!(os.ram.read(entries[1]) & ADDRESS, 0);
    os.fails(MAP_TABLE, &[13, 3, FAR], TABLE_NOT_EMPTY);
    os.succeeds(UNMAP, &[13]);
    assert_eq!(mapped(&os, 14), None);
    os.succeeds(MAP_TABLE, &[13, 3, FAR]);
}

/// abi.md: "`access` has the same three bits. Here an unknown bit is an error".
/// Each value gives the entry its own bits.
#[test]
fn access_has_three_bits() {
    let mut os = Os::boot();
    make_map(&mut os);
    for table in 11..=13 {
        os.succeeds(MAP_TABLE, &[table, 3, FAR]);
    }
    for access in [0, 2, 4, 6, 8, 9, 15, 1 << 32 | 1, 1 << 63 | 1, u64::MAX] {
        os.fails(MAP_PAGE, &[14, 3, FAR, access], INVALID_ACCESS);
    }
    let page = ROOMY + 0x6000;
    for (access, bits) in [1, 3, 5, 7].into_iter().zip(ODD.tables.pages) {
        os.succeeds(MAP_PAGE, &[14, 3, FAR, access]);
        assert_eq!(os.ram.read(ROOMY + 0x4000), page | bits);
        os.succeeds(UNMAP, &[14]);
        let _ = os.core.take_flush();
    }
}

/// "Finding a slot can fail, in every call", also in those of M3.
#[test]
fn a_name_fails_in_the_same_way_in_the_new_calls() {
    let mut os = Os::boot();
    make_map(&mut os);
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 7, 1, 8]);
    let wrong = [
        (0, INVALID_SLOT),
        (LAST + 1, INVALID_SLOT),
        (inside(LAST + 1, 1), INVALID_SLOT),
        (inside(8, 2), INVALID_SLOT),
        (inside(9, 0), EMPTY_SLOT),
        (inside(10, 0), WRONG_KIND),
        // "No call can name a slot of a Thread this way."
        (inside(2, 1), WRONG_KIND),
    ];
    for (name, error) in wrong {
        os.fails(MAP_PAGE, &[name, 3, FAR, 1], error);
        os.fails(MAP_PAGE, &[14, name, FAR, 1], error);
        os.fails(MAP_TABLE, &[name, 3, FAR], error);
        os.fails(MAP_TABLE, &[11, name, FAR], error);
        os.fails(UNMAP, &[name], error);
        os.fails(ATTACH, &[name, 1, 1], error);
        os.fails(ATTACH, &[2, 1, name], error);
        os.fails(SET_REGISTERS, &[name, 0, 0, 0], error);
        os.fails(SET_PRIORITY, &[name, 0], error);
        os.fails(START, &[name], error);
        os.fails(STOP, &[name], error);
    }
}

/// "errors in the numbers it was given, errors of finding its slots in the order
/// they are listed, then the other checks". Each call starts with everything
/// wrong.
#[test]
fn the_new_calls_report_errors_in_order() {
    let mut os = Os::boot();
    make_map(&mut os);
    let past = LAST + 1;
    let through_empty = inside(20, 1);
    let end = 0x7fff_ffff_f000;

    // The address comes before the access.
    os.fails(MAP_PAGE, &[past, through_empty, end, 0], INVALID_ADDRESS);
    os.fails(
        MAP_PAGE,
        &[past, through_empty, FAR + 1, 8],
        INVALID_ADDRESS,
    );
    os.fails(MAP_PAGE, &[past, through_empty, FAR, 8], INVALID_ACCESS);
    os.fails(MAP_PAGE, &[past, through_empty, FAR, 1], INVALID_SLOT);
    os.fails(MAP_PAGE, &[through_empty, past, FAR, 1], EMPTY_SLOT);
    // `space` is not found, and `page` is of the wrong kind.
    os.fails(MAP_PAGE, &[1, past, FAR, 1], INVALID_SLOT);
    os.fails(MAP_PAGE, &[1, 20, FAR, 1], WRONG_KIND);
    os.fails(MAP_PAGE, &[14, 20, FAR, 1], EMPTY_SLOT);

    os.fails(MAP_TABLE, &[past, through_empty, end], INVALID_ADDRESS);
    os.fails(MAP_TABLE, &[past, through_empty, FAR + 1], INVALID_SLOT);
    os.fails(MAP_TABLE, &[through_empty, past, FAR], EMPTY_SLOT);
    os.fails(MAP_TABLE, &[1, past, FAR], INVALID_SLOT);
    os.fails(MAP_TABLE, &[1, 20, FAR], WRONG_KIND);

    os.fails(ATTACH, &[through_empty, 0, through_empty], INVALID_SLOT);
    os.fails(ATTACH, &[through_empty, 3, through_empty], INVALID_SLOT);
    os.fails(ATTACH, &[through_empty, 1, past], EMPTY_SLOT);
    os.fails(ATTACH, &[1, 1, past], INVALID_SLOT);
    os.fails(ATTACH, &[1, 1, 20], WRONG_KIND);
    os.fails(ATTACH, &[2, 2, 20], EMPTY_SLOT);

    os.fails(SET_REGISTERS, &[past, end, 0, 0], INVALID_ADDRESS);
    os.fails(SET_REGISTERS, &[past, 0, 0, 0], INVALID_SLOT);
    os.fails(SET_REGISTERS, &[1, 0, 0, 0], WRONG_KIND);
    // The caller itself is Running.
    os.fails(SET_REGISTERS, &[2, 0, 0, 0], NOT_STOPPED);

    os.fails(SET_PRIORITY, &[past, 64], INVALID_PRIORITY);
    os.fails(SET_PRIORITY, &[past, 63], INVALID_SLOT);
    os.fails(SET_PRIORITY, &[1, 63], WRONG_KIND);

    os.succeeds(RETYPE, &[4, THREAD, 0, 1, 15]);
    os.fails(START, &[15], NOT_CONFIGURED);
    for table in 11..=13 {
        os.succeeds(MAP_TABLE, &[table, 3, FAR]);
    }
    os.succeeds(MAP_PAGE, &[14, 3, FAR, 1]);
    os.succeeds(RETYPE, &[4, PAGE, 0, 1, 16]);
    os.fails(MAP_PAGE, &[16, 3, FAR, 1], ADDRESS_IN_USE);
}

/// A caller without a CapTable can still make calls that name no slot, and wrong
/// numbers still come first.
#[test]
fn the_new_calls_without_a_table() {
    let mut os = Os::boot();
    os.succeeds(REVOKE, &[1]);
    os.fails(MAP_PAGE, &[1, 3, 1, 1], INVALID_ADDRESS);
    os.fails(MAP_PAGE, &[1, 3, 0, 1], EMPTY_SLOT);
    os.fails(ATTACH, &[2, 3, 3], INVALID_SLOT);
    os.fails(ATTACH, &[2, 2, 3], EMPTY_SLOT);
    os.fails(SET_PRIORITY, &[2, 64], INVALID_PRIORITY);
    os.fails(STOP, &[2], EMPTY_SLOT);
    assert_eq!(os.call(YIELD, &[], 1), Outcome::NotCurrent);
    assert_eq!(os.core.schedule(), Some(PhysAddr::new(FIRST)));
}

// Threads, and what `handle` does with the caller's registers.

/// Returns register `index` of the Thread at `thread`, which need not be current.
fn register(os: &Os, thread: u64, index: usize) -> u64 {
    os.ram
        .read(thread + 288 + 8 * u64::try_from(index).unwrap())
}

/// Fills the registers of the current Thread as if it had made a call. The
/// saved instruction address is behind the instruction that made it.
fn prepare(os: &mut Os, number: u64, arguments: &[u64]) -> [u64; REGISTERS] {
    let format = os.machine.registers;
    let mut registers = [0; REGISTERS];
    for (value, index) in registers.iter_mut().zip(1..) {
        *value = 0x1111_1111 * index;
    }
    for (place, value) in format.arguments.iter().zip(arguments) {
        registers[*place] = *value;
    }
    registers[format.number] = number;
    registers[format.instruction] = 0x5000;
    os.core.save_registers(&registers);
    registers
}

fn handle_with(os: &mut Os, steps: u32) {
    handle(
        &mut os.core,
        &mut Budget::new(NonZeroU32::new(steps).unwrap()),
    );
    os.check();
}

/// Makes a call as the current Thread, in one entry into the kernel, which takes
/// no time.
fn enter(os: &mut Os, number: u64, arguments: &[u64]) -> Option<u64> {
    prepare(os, number, arguments);
    handle_with(os, 100);
    leave(os, 0)
}

/// The rest of an entry into the kernel. Returns who runs then.
fn leave(os: &mut Os, used: u64) -> Option<u64> {
    os.core.charge(used);
    let next = os.core.schedule().map(PhysAddr::raw);
    let _ = os.core.take_flush();
    os.check();
    next
}

/// Makes a Thread in slot `slot` that can be started. Returns its address.
fn new_thread(os: &mut Os, slot: u64, priority: u64) -> u64 {
    os.succeeds(RETYPE, &[4, THREAD, 0, 1, slot]);
    os.succeeds(ATTACH, &[slot, 1, 1]);
    os.succeeds(ATTACH, &[slot, 2, 3]);
    os.succeeds(SET_PRIORITY, &[slot, priority]);
    match os.cap(slot) {
        Cap::Thread { object } => object.raw(),
        other => panic!("{other:?} is no Thread"),
    }
}

/// abi.md: the result goes where the number was. All other registers stay.
#[test]
fn a_call_changes_only_the_register_for_its_result() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
        for (number, arguments, result) in [
            (COPY, [10, 11, 7, 5, 0], 0),
            (COPY, [10, 11, 7, 5, 0], 4),
            (DELETE, [11, 0, 0, 0, 0], 0),
            (START, [2, 0, 0, 0, 0], 0),
            (99, [0; 5], 1),
        ] {
            let mut expected = prepare(&mut os, number, &arguments);
            handle_with(&mut os, 100);
            expected[machine.registers.number] = result;
            assert_eq!(os.core.registers(), Some(expected), "call {number}");
        }
    }
}

/// "the kernel returns to the program at the `syscall` instruction itself […] and
/// the program makes the same call again, with the same arguments." With a budget
/// of 1, so that every step is a run of its own.
#[test]
fn an_unfinished_call_is_made_again() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        os.succeeds(RETYPE, &[4, PAGE, 0, 4, 10]);
        os.succeeds(REVOKE, &[4]);
        let _ = os.core.take_flush();
        let format = machine.registers;
        let before = prepare(&mut os, RETYPE, &[4, PAGE, 0, 4, 10]);
        let mut runs = 0;
        loop {
            handle_with(&mut os, 1);
            runs += 1;
            assert!(runs < 100, "the call never ends");
            let mut after = os.core.registers().unwrap();
            if after[format.number] == 0 {
                assert_eq!(after[format.instruction], 0x5000);
                break;
            }
            // Only the instruction address differs, by the length of the
            // instruction, and running that adds it again.
            assert_eq!(after[format.instruction], 0x5000 - format.call_length);
            after[format.instruction] = 0x5000;
            assert_eq!(after, before);
            assert_eq!(leave(&mut os, 1), Some(FIRST));
            os.core.save_registers(&after);
        }
        assert!(runs > 4, "cleared 16 KiB in {runs} steps");
        assert_eq!(os.cap(13), page(FREE + 0x3000, Rights::ALL));
    }
}

/// syscalls.md, "Long calls": "Other threads can run in between." The time of each
/// run is charged, so a long call cannot outlast the turn.
#[test]
fn a_long_call_does_not_outlast_the_turn() {
    for deletes in [false, true] {
        let mut os = Os::boot();
        os.succeeds(RETYPE, &[6, ENDPOINT, 0, 1, 10]);
        for target in 11..=16 {
            os.succeeds(COPY, &[10, target, 7, 0]);
        }
        let other = new_thread(&mut os, 20, 63);
        os.succeeds(START, &[20]);
        let format = ODD.registers;
        let mut next = Some(FIRST);
        let mut before = prepare(&mut os, REVOKE, &[10]);
        let mut runs = 0;
        while next == Some(FIRST) {
            handle_with(&mut os, 1);
            runs += 1;
            next = leave(&mut os, ODD.turn / 3 + 1);
            before[format.instruction] = 0x5000;
            if next == Some(FIRST) {
                os.core.save_registers(&before);
            }
        }
        assert_eq!((runs, next), (3, Some(other)));
        // The call is ready to be made again.
        let first = |os: &Os, index| register(os, FIRST, index);
        assert_eq!(first(&os, format.number), REVOKE);
        assert_eq!(first(&os, format.instruction), 0x5000 - format.call_length);
        assert_eq!(first(&os, format.arguments[0]), 10);
        if deletes {
            assert_eq!(enter(&mut os, DELETE, &[10]), Some(other));
        }
        assert_eq!(enter(&mut os, YIELD, &[]), Some(FIRST));
        os.core.save_registers(&before);
        handle_with(&mut os, 100);
        let left = (11..=16).filter(|slot| os.cap(*slot) != Cap::Empty).count();
        let expected = if deletes { (3, 3) } else { (0, 0) };
        let result = os.core.registers().unwrap()[format.number];
        // "If one of them deletes the capability being revoked, the next run
        // fails with `EmptySlot`, and the remaining descendants stay."
        assert_eq!((result, left), expected);
    }
}

/// "If the caller stops itself, its call returns 0 after somebody starts it
/// again."
#[test]
fn a_thread_that_stops_itself_finds_0_later() {
    let mut os = Os::boot();
    let other = new_thread(&mut os, 20, 5);
    os.succeeds(START, &[20]);
    let mut expected = prepare(&mut os, STOP, &[2]);
    handle_with(&mut os, 1);
    assert_eq!(os.core.current(), None);
    assert_eq!(leave(&mut os, 3), Some(other));
    // The other one has a lower priority and can start it all the same.
    assert_eq!(enter(&mut os, START, &[2]), Some(FIRST));
    expected[ODD.registers.number] = 0;
    assert_eq!(os.core.registers(), Some(expected));
    // `start` succeeded, although the other one was displaced at once.
    assert_eq!(register(&os, other, ODD.registers.number), 0);
}

/// "`yield()` lets the next Thread of the same priority run. It always succeeds."
#[test]
fn a_thread_that_yields_finds_0_later() {
    let mut os = Os::boot();
    let other = new_thread(&mut os, 20, 63);
    os.succeeds(START, &[20]);
    assert_eq!(enter(&mut os, YIELD, &[]), Some(other));
    assert_eq!(register(&os, FIRST, ODD.registers.number), 0);
    assert_eq!(enter(&mut os, YIELD, &[]), Some(FIRST));
    assert_eq!(register(&os, other, ODD.registers.number), 0);
    os.succeeds(STOP, &[20]);
    // Alone, it continues with a new turn.
    os.core.charge(40);
    assert_eq!(enter(&mut os, YIELD, &[]), Some(FIRST));
    assert_eq!(os.core.time_left(), Some(ODD.turn));
}

/// "`delete`" of the last capability for the caller: there is nobody to return to,
/// and the next Thread runs.
#[test]
fn a_thread_that_kills_itself_never_returns() {
    let mut os = Os::boot();
    let other = new_thread(&mut os, 20, 5);
    os.succeeds(START, &[20]);
    assert_eq!(enter(&mut os, DELETE, &[2]), Some(other));
    assert_eq!(os.core.oldest_dying().unwrap().address().raw(), FIRST);
    // The last one stops itself, and nobody is left.
    assert_eq!(enter(&mut os, STOP, &[20]), None);
}

/// A `revoke` with a budget of 1 that ends its caller must not write a number or
/// an instruction address into the dead Thread's place, nor run again.
#[test]
fn a_revoke_that_kills_its_caller_is_not_repeated() {
    let mut os = Os::boot();
    let runs = new_thread(&mut os, 20, 63);
    os.succeeds(START, &[20]);
    assert_eq!(enter(&mut os, YIELD, &[]), Some(runs));
    prepare(&mut os, REVOKE, &[4]);
    handle_with(&mut os, 1);
    assert_eq!(os.core.current(), None);
    assert_eq!(leave(&mut os, 1), Some(FIRST));
}

/// "a Thread cannot give any Thread a higher priority than its own", not even
/// itself. Its own is allowed. Whether the Thread had a higher one before does not
/// matter.
#[test]
fn a_priority_is_at_most_that_of_the_caller() {
    let mut os = Os::boot();
    let low = new_thread(&mut os, 20, 5);
    let high = new_thread(&mut os, 21, 40);
    os.succeeds(START, &[20]);
    // The first program lowers itself below the other: "A Thread that lowers its
    // own priority cannot raise it again by itself."
    assert_eq!(enter(&mut os, SET_PRIORITY, &[2, 3]), Some(low));
    assert_eq!(register(&os, FIRST, ODD.registers.number), 0);
    for slot in [2, 20, 21] {
        for priority in [6, 40, 63, 64, u64::MAX] {
            os.fails(SET_PRIORITY, &[slot, priority], INVALID_PRIORITY);
        }
    }
    // This check is one of the numbers, so it comes before finding the slot.
    os.fails(SET_PRIORITY, &[0, 6], INVALID_PRIORITY);
    os.fails(SET_PRIORITY, &[0, 5], INVALID_SLOT);
    os.succeeds(SET_PRIORITY, &[20, 5]);
    // "its holder can start, stop and redirect it, whatever its priority."
    os.succeeds(SET_REGISTERS, &[21, 0x7000, 0, 0]);
    os.succeeds(ATTACH, &[21, 2, 3]);
    assert_eq!(enter(&mut os, START, &[21]), Some(high));
    assert_eq!(enter(&mut os, STOP, &[21]), Some(low));
    // Lowering the higher one is allowed too.
    os.succeeds(SET_PRIORITY, &[21, 5]);
    os.succeeds(START, &[21]);
    assert_eq!(leave(&mut os, 0), Some(low));
}

/// The attack on the turns with `yield` as a call: the time in the kernel counts
/// for the caller, and the next Thread gets a whole turn.
#[test]
fn a_call_takes_time_from_the_turn_of_its_caller() {
    let mut os = Os::boot();
    let other = new_thread(&mut os, 20, 63);
    os.succeeds(START, &[20]);
    for used in [1, 50] {
        prepare(&mut os, DELETE, &[30]);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os, used), Some(FIRST));
    }
    assert_eq!(os.core.time_left(), Some(ODD.turn - 51));
    // This call uses up the rest. Its result is there when the turn comes again.
    prepare(&mut os, 99, &[]);
    handle_with(&mut os, 1);
    assert_eq!(leave(&mut os, ODD.turn - 51), Some(other));
    assert_eq!(os.core.time_left(), Some(ODD.turn));
    assert_eq!(register(&os, FIRST, ODD.registers.number), 1);
}

/// "If it is the caller, the change applies when the call returns."
#[test]
fn a_thread_can_attach_to_itself() {
    let mut os = Os::boot();
    os.succeeds(RETYPE, &[6, ADDRESS_SPACE, 0, 1, 11]);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 12]);
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, inside(12, 4)]);
    assert_eq!(enter(&mut os, ATTACH, &[2, 2, 11]), Some(FIRST));
    assert_eq!(os.core.top_table(), Some(PhysAddr::new(ROOMY)));
    assert_eq!(enter(&mut os, ATTACH, &[2, 1, 12]), Some(FIRST));
    // The names now go through the new table, with 7 slots.
    let mut result = |arguments: &[u64]| {
        enter(&mut os, COPY, arguments);
        register(&os, FIRST, ODD.registers.number)
    };
    assert_eq!(result(&[4, 5, 7, 0]), 0);
    assert_eq!(result(&[4, 8, 7, 0]), 2);
    assert_eq!(result(&[1, 6, 7, 0]), 3);
}

/// "The capabilities in slots 1 and 2 of its Thread are copies, so revoking their
/// originals leaves it without a CapTable or address space." The call itself still
/// returns.
#[test]
fn a_thread_can_take_away_its_own_address_space() {
    let mut os = Os::boot();
    assert_eq!(enter(&mut os, REVOKE, &[3]), Some(FIRST));
    assert_eq!(os.core.top_table(), None);
    assert_eq!(register(&os, FIRST, ODD.registers.number), 0);
    assert_eq!(enter(&mut os, ATTACH, &[2, 2, 3]), Some(FIRST));
    assert_eq!(os.core.top_table(), Some(PhysAddr::new(SPACE.tables[0])));
}

/// "`argument` in `rdi`" and "`stack` in `rsp`": the first argument of a call and
/// the argument of `set_registers` share a register.
#[test]
fn set_registers_takes_its_arguments_in_order() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        let object = new_thread(&mut os, 20, 63);
        assert_eq!(
            enter(&mut os, SET_REGISTERS, &[20, 0x7000, 0x8000, 9]),
            Some(FIRST)
        );
        os.succeeds(START, &[20]);
        assert_eq!(enter(&mut os, YIELD, &[]), Some(object));
        let mut expected = machine.registers.initial;
        expected[machine.registers.instruction] = 0x7000;
        expected[machine.registers.stack] = 0x8000;
        expected[machine.registers.arguments[0]] = 9;
        assert_eq!(os.core.registers(), Some(expected));
    }
}

// Any numbers at all.

/// Slot names that often lead somewhere, and sometimes nowhere.
fn any_name() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 0..=LAST + 1,
        4 => (0..12_u64, 0..10_u64).prop_map(|(table, index)| inside(table, index)),
        1 => any::<u64>(),
    ]
}

/// Addresses that programs can use, more often than not.
fn any_address() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => (0..4_u64, 0..3_u64).prop_map(|(far, near)| far << 38 | near << 12),
        1 => Just(0x7fff_ffff_f000),
        1 => any::<u64>(),
    ]
}

/// A call with a number and arguments that fit it more often than not.
fn any_call() -> impl Strategy<Value = (u64, [u64; 5])> {
    let size = prop_oneof![4 => Just(0), 4 => 5..15_u64, 1 => any::<u64>()];
    let retype = (any_name(), 0..10_u64, size, 0..5_u64, any_name());
    let map = (
        MAP_PAGE..=UNMAP,
        any_name(),
        any_name(),
        any_address(),
        0..9_u64,
    );
    let threads = (SET_REGISTERS..=YIELD, any_name(), 0..65_u64);
    prop_oneof![
        5 => retype.prop_map(|(source, kind, size, count, target)| {
            (RETYPE, [source, kind, size, count, target])
        }),
        6 => (COPY..=REVOKE, any_name(), any_name(), any::<u64>(), 0..2_u64).prop_map(
            |(number, first, second, rights, badge)| (number, [first, second, rights, badge, 0])
        ),
        5 => map.prop_map(|(number, slot, space, address, access)| {
            (number, [slot, space, address, access, 0])
        }),
        2 => (any_name(), 0..4_u64, any_name()).prop_map(|(thread, index, source)| {
            (ATTACH, [thread, index, source, 0, 0])
        }),
        3 => threads.prop_map(|(number, thread, value)| (number, [thread, value, 0, 0, 0])),
        1 => (any::<u64>(), any::<[u64; 5]>()),
    ]
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 1 } else { 400 },
        failure_persistence: None,
        ..Config::default()
    })]

    /// No numbers stop the kernel or break an invariant. The calls come from
    /// whichever Thread the kernel chooses, until none is left.
    #[test]
    fn a_program_cannot_stop_the_kernel(
        calls in prop::collection::vec((any_call(), 1..20_u32), if cfg!(miri) { 10 } else { 60 })
    ) {
        let mut os = Os::boot();
        for ((number, arguments), steps) in calls {
            let outcome = os.call(number, &arguments, steps);
            let gone = os.core.current().is_none();
            prop_assert_eq!(outcome == Outcome::NotCurrent, gone);
            if let Outcome::Return(result) = outcome {
                prop_assert!(result <= 21);
            }
            if os.core.schedule().is_none() {
                break;
            }
            let _ = os.core.take_flush();
        }
    }
}
