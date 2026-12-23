//! Tests of `kcore::calls` against `docs/spec/syscalls.md` and `docs/spec/abi.md`:
//! the numbers go in as a program puts them into registers, and the results are
//! stated by hand.
//!
//! What the operations do in detail is tested in `spec.rs`. Here it is about
//! numbers, names, the order of errors, and calls that end their own caller.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

#[path = "common/mem.rs"]
mod mem;

use std::num::NonZeroU32;

use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::{Outcome, call};
use kcore::cap::{Cap, Rights};
use kcore::invariants::check_all;
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use proptest::prelude::*;
use proptest::test_runner::Config;

use mem::Ram;

const RETYPE: u64 = 1;
const COPY: u64 = 2;
const MOVE: u64 = 3;
const DELETE: u64 = 4;
const REVOKE: u64 = 5;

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

// The types of objects.
const UNTYPED: u64 = 0;
const CAP_TABLE: u64 = 1;
const THREAD: u64 = 2;
const ENDPOINT: u64 = 3;
const PAGE: u64 = 7;

const RAM: u64 = 0x4a_0000;
/// The 16 KiB that the Untyped in slot 4 covers.
const FREE: u64 = RAM + 0x4000;
/// The last slot of the program's CapTable.
const LAST: u64 = 31;

/// Slot `index` of the table that the caller's slot `table` names.
const fn inside(table: u64, index: u64) -> u64 {
    table << 32 | index
}

/// A kernel whose current Thread is the first program:
///
/// | Slot | Holds |
/// |---|---|
/// | 1 | Its CapTable, with 31 slots |
/// | 2 | Its Thread |
/// | 3 | Its PageTable |
/// | 4 | An Untyped of 16 KiB |
/// | 5 | An Untyped of 8 KiB of device memory |
struct Os {
    core: Core,
    /// Slot 1 of the program's CapTable.
    table: SlotAddr,
    /// Declared after `core`, and so dropped after it.
    _ram: Ram,
}

impl Os {
    fn boot() -> Self {
        let (ram, window) = Ram::new(8, RAM);
        let mut core = Core::new(window, PhysAddr::new(RAM));
        let bits = |bits| SizeBits::new(bits).unwrap();
        let table = core.boot_table(PhysAddr::new(RAM + 0x2000), bits(11));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let thread = slot(&core, 2);
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(RAM + 0x800));
        let page_table = slot(&core, 3);
        core.boot_object(
            page_table,
            BootObject::PageTable,
            PhysAddr::new(RAM + 0x1000),
        );
        let untyped = slot(&core, 4);
        core.boot_untyped(untyped, PhysAddr::new(FREE), bits(14), false);
        let device = slot(&core, 5);
        core.boot_untyped(device, PhysAddr::new(0xfee0_0000), bits(13), true);
        let own = core.thread_slot(thread, 1).unwrap();
        core.copy(table, own, Rights::ALL, 0).unwrap();
        core.set_current(thread).unwrap();
        let mut os = Self {
            core,
            table,
            _ram: ram,
        };
        os.check();
        // The first retype has to clear the RAM. Do that now, so that most calls
        // finish in one run.
        os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
        os.succeeds(DELETE, &[10]);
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
    /// the result and how often it was [`Outcome::Again`].
    fn finish(&mut self, number: u64, arguments: &[u64], steps: u32) -> (Outcome, u32) {
        for again in 0..1000 {
            let outcome = self.call(number, arguments, steps);
            if outcome != Outcome::Again {
                return (outcome, again);
            }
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
        ((6, 0), Cap::PageTable { object }),
        ((PAGE, 0), page(FREE, Rights::ALL)),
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
    let others = [0, 6, 1 << 32 | DELETE, u64::MAX];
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
    os.fails(RETYPE, &[past, 8, 3, 0, past], INVALID_TYPE);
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
    os.fails(RETYPE, &[4, 8, 0, 1, 10], INVALID_TYPE);
    os.fails(6, &[4], INVALID_CALL);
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
    assert_eq!(os.call(DELETE, &[10], 1), Outcome::CallerDied);
    assert_eq!(os.core.current(), None);
}

#[test]
fn a_program_can_revoke_its_own_thread() {
    for steps in [1, 2, 100] {
        let mut os = Os::boot();
        os.succeeds(RETYPE, &[4, THREAD, 0, 1, 10]);
        let thread = os.core.slot(os.table, 10).unwrap();
        let own = os.core.thread_slot(thread, 1).unwrap();
        os.core.copy(os.table, own, Rights::ALL, 0).unwrap();
        os.core.set_current(thread).unwrap();
        // The first step ends the Thread. With 1 step the call is not finished,
        // but it must not run again.
        assert_eq!(os.call(REVOKE, &[4], steps), Outcome::CallerDied);
        assert_eq!(os.core.current(), None);
    }
}

/// The first run deletes the table and the second one empties its slot 1.
#[test]
fn revoke_can_run_again_before_the_caller_dies() {
    let mut os = Os::boot();
    hide_thread(&mut os);
    assert_eq!(os.finish(REVOKE, &[4], 1), (Outcome::CallerDied, 1));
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
    assert_eq!(os.call(REVOKE, &[name], 100), Outcome::CallerDied);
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
        assert_eq!(outcome, Outcome::CallerDied);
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
    assert_eq!(os.call(DELETE, &[4], 1), Outcome::CallerDied);
    assert_eq!(os.call(99, &[4], 1), Outcome::CallerDied);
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

// Any numbers at all.

/// Slot names that often lead somewhere, and sometimes nowhere.
fn any_name() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 0..=LAST + 1,
        4 => (0..12_u64, 0..10_u64).prop_map(|(table, index)| inside(table, index)),
        1 => any::<u64>(),
    ]
}

/// A call with a number and arguments that fit it more often than not.
fn any_call() -> impl Strategy<Value = (u64, [u64; 5])> {
    let size = prop_oneof![4 => Just(0), 4 => 5..15_u64, 1 => any::<u64>()];
    let retype = (any_name(), 0..9_u64, size, 0..5_u64, any_name());
    prop_oneof![
        4 => retype.prop_map(|(source, kind, size, count, target)| {
            (RETYPE, [source, kind, size, count, target])
        }),
        6 => (COPY..=REVOKE, any_name(), any_name(), any::<u64>(), 0..2_u64).prop_map(
            |(number, first, second, rights, badge)| (number, [first, second, rights, badge, 0])
        ),
        1 => (any::<u64>(), any::<[u64; 5]>()),
    ]
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 1 } else { 400 },
        failure_persistence: None,
        ..Config::default()
    })]

    /// No numbers stop the kernel or break an invariant.
    #[test]
    fn a_program_cannot_stop_the_kernel(
        calls in prop::collection::vec((any_call(), 1..20_u32), if cfg!(miri) { 10 } else { 60 })
    ) {
        let mut os = Os::boot();
        for ((number, arguments), steps) in calls {
            let outcome = os.call(number, &arguments, steps);
            let died = os.core.current().is_none();
            prop_assert_eq!(outcome == Outcome::CallerDied, died);
            if died {
                break;
            }
            if let Outcome::Return(result) = outcome {
                prop_assert!(result <= 12);
            }
        }
    }
}
