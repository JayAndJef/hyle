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

#[path = "common/device.rs"]
mod device;
#[path = "common/machine.rs"]
mod machine;
#[path = "common/mem.rs"]
mod mem;
#[path = "common/wires.rs"]
mod wires;

use std::num::NonZeroU32;

use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::{Outcome, call, handle};
use kcore::cap::{Cap, Rights, ThreadSize};
use kcore::device::{DeviceWork, PortSize};
use kcore::invariants::check_all;
use kcore::machine::{Machine, REGISTERS, RegisterFormat};
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;
use proptest::prelude::*;
use proptest::test_runner::Config;

use device::{PORTS, Work};
use machine::{ADDRESS, BootSpace, Charge, ODD, X86, fill_boot_tables};
use mem::Ram;
use wires::{INTERRUPTS, Wire, interrupt, sources, wire};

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
const SEND: u64 = 15;
const CALL: u64 = 16;
const RECV: u64 = 17;
const REPLY: u64 = 18;
const REPLY_RECV: u64 = 19;
const SIGNAL: u64 = 20;
const WAIT: u64 = 21;
const NARROW: u64 = 22;
const BIND: u64 = 23;
const ACKNOWLEDGE: u64 = 24;
const MESSAGE_OF: u64 = 25;
const CONNECT_DEVICE: u64 = 32;
const PORT_IN: u64 = 26;
const PORT_OUT: u64 = 27;
const SET_TIMER: u64 = 28;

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
const MISSING_RIGHT: Outcome = Outcome::Return(22);
const REPLY_IN_USE: Outcome = Outcome::Return(23);
const NO_CALLER: Outcome = Outcome::Return(24);
const NO_REPLY: Outcome = Outcome::Return(26);

// The types of objects.
const UNTYPED: u64 = 0;
const CAP_TABLE: u64 = 1;
const THREAD: u64 = 2;
const ENDPOINT: u64 = 3;
const NOTIFICATION: u64 = 4;
const REPLY_OBJECT: u64 = 5;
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
/// Where `boot_with_devices` puts all interrupts, all ports and all places, and the kernel's table
/// for connections.
const ALL_INTERRUPTS: u64 = 28;
const ALL_PORTS: u64 = 29;
const ALL_DEVICES: u64 = 27;
const CONNECTIONS: u64 = RAM + 0x2_0000;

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
        let (ram, window) = Ram::new(36, RAM);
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

    /// As [`Os::boot_on`], with interrupts and ports too.
    fn boot_with_devices(machine: Machine) -> Self {
        let mut os = Self::boot_on(machine);
        os.core
            .boot_interrupts(PhysAddr::new(CONNECTIONS), sources());
        let [interrupts, ports, devices] = [ALL_INTERRUPTS, ALL_PORTS, ALL_DEVICES]
            .map(|index| os.core.slot(os.table, index).unwrap());
        os.core.boot_ranges(interrupts, ports, devices);
        os.check();
        os
    }

    /// Makes a call once, with a budget of `steps`. Registers that `arguments`
    /// does not mention hold rubbish.
    fn call(&mut self, number: u64, arguments: &[u64], steps: u32) -> Outcome {
        prepare(self, number, arguments);
        self.call_as_prepared(steps)
    }

    /// Makes the call that the registers of the current Thread ask for.
    fn call_as_prepared(&mut self, steps: u32) -> Outcome {
        let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
        let outcome = call(&mut self.core, &mut budget);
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

fn thread(object: u64, size: ThreadSize) -> Cap {
    Cap::Thread {
        object: PhysAddr::new(object),
        size,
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
        ((THREAD, 0), thread(FREE, ThreadSize::Small)),
        ((THREAD, 11), thread(FREE, ThreadSize::Small)),
        ((THREAD, 12), thread(FREE, ThreadSize::Large)),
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

/// syscalls.md, "retype": "12 is allowed only if" the processor has AVX-512. Check 1
/// comes before all others, and in it the size before the count.
#[test]
fn a_large_thread_needs_a_processor_with_avx_512() {
    let mut machine = X86;
    machine.vectors.large = 0;
    let mut os = Os::boot_on(machine);
    for arguments in [
        [4, THREAD, 12, 1, 10],
        // Every other argument is wrong too.
        [0, THREAD, 12, 0, 0],
    ] {
        assert_eq!(os.call(RETYPE, &arguments, 1), INVALID_SIZE);
    }
    os.succeeds(RETYPE, &[4, THREAD, 11, 1, 10]);
    let mut os = Os::boot_on(X86);
    assert_eq!(os.call(RETYPE, &[0, THREAD, 12, 0, 0], 1), INVALID_COUNT);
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
    // The three debug calls belong to another crate.
    let debug = [0xd000, 0xd001, 0xd002];
    let others = [0, 34, 1 << 32 | DELETE, u64::MAX];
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
    os.fails(RETYPE, &[past, 10, 3, 0, past], INVALID_TYPE);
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
    os.fails(RETYPE, &[4, 10, 0, 1, 10], INVALID_TYPE);
    os.fails(34, &[4], INVALID_CALL);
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
        // Nobody is told about its faults, so it stops.
        assert!(!os.core.fault([14, 0, 0, 0]));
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
        Cap::Page { mapped, .. } | Cap::PageTable { mapped, .. } => {
            mapped.map(|mapping| mapping.entry.raw())
        }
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

/// abi.md: "`access` has the same three bits, and bit 3 for Combine. Here an unknown bit
/// is an error". Each value gives the entry its own bits. This Page is RAM, so bit 3 is
/// an error too.
#[test]
fn access_has_four_bits() {
    let mut os = Os::boot();
    make_map(&mut os);
    for table in 11..=13 {
        os.succeeds(MAP_TABLE, &[table, 3, FAR]);
    }
    for access in [
        0,
        2,
        4,
        6,
        8,
        9,
        15,
        16,
        17,
        1 << 32 | 1,
        1 << 63 | 1,
        u64::MAX,
    ] {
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
    os.fails(MAP_PAGE, &[past, through_empty, FAR, 17], INVALID_ACCESS);
    os.fails(MAP_PAGE, &[past, through_empty, FAR, 1], INVALID_SLOT);
    os.fails(MAP_PAGE, &[past, through_empty, FAR, 9], INVALID_SLOT);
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
    os.fails(ATTACH, &[through_empty, 4, through_empty], INVALID_SLOT);
    os.fails(ATTACH, &[through_empty, 3, past], EMPTY_SLOT);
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
    os.fails(ATTACH, &[2, 4, 3], INVALID_SLOT);
    os.fails(ATTACH, &[2, 3, 3], EMPTY_SLOT);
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

/// Makes a call as the current Thread, in one entry into the kernel, for which it
/// is not charged.
fn enter(os: &mut Os, number: u64, arguments: &[u64]) -> Option<u64> {
    prepare(os, number, arguments);
    handle_with(os, 100);
    leave(os)
}

/// The rest of an entry into the kernel. Returns who runs then.
fn leave(os: &mut Os) -> Option<u64> {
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
        Cap::Thread { object, .. } => object.raw(),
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
            os.core.charge(1);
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
            assert_eq!(leave(&mut os), Some(FIRST));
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
            os.core.charge(ODD.turn / 3 + 1);
            handle_with(&mut os, 1);
            runs += 1;
            assert!(runs < 10, "the turn never ends");
            next = leave(&mut os);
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
    assert_eq!(leave(&mut os), Some(other));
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
    assert_eq!(leave(&mut os), Some(FIRST));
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
    assert_eq!(leave(&mut os), Some(low));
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
        os.core.charge(used);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os), Some(FIRST));
    }
    assert_eq!(os.core.time_left(), Some(ODD.turn - 51));
    // This call uses up the rest. Its result is there when the turn comes again.
    prepare(&mut os, 99, &[]);
    os.core.charge(ODD.turn - 51);
    handle_with(&mut os, 1);
    // It still runs, until the kernel chooses again.
    assert_eq!(os.core.current(), Some(PhysAddr::new(FIRST)));
    assert_eq!(leave(&mut os), Some(other));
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

// Messages and signals.

/// The parts of a message call besides its first argument, as a program names them.
#[derive(Clone, Copy, Debug, Default)]
struct Parts {
    label: u64,
    words: [u64; 4],
    /// The slot of a capability to send, or 0.
    capability: u64,
    /// The slot for one that arrives, or 0.
    target: u64,
    /// The slot of the Reply for `recv` and `reply_recv`, or 0.
    reply: u64,
    /// The slot of a Notification for `recv` and `reply_recv`, or 0. The other calls
    /// find rubbish in its register.
    notification: u64,
}

/// Fills the registers of the current Thread for a message call, and returns them.
fn prepare_message(os: &mut Os, number: u64, first: u64, parts: Parts) -> [u64; REGISTERS] {
    let mut registers = prepare(os, number, &[]);
    let format = os.machine.registers;
    for (place, word) in format.words.into_iter().zip(parts.words) {
        registers[place] = word;
    }
    registers[format.label] = parts.label;
    registers[format.capability] = parts.capability;
    registers[format.target] = parts.target;
    registers[format.reply] = parts.reply;
    if matches!(number, RECV | REPLY_RECV) {
        registers[format.arrived] = parts.notification;
    }
    registers[format.arguments[0]] = first;
    os.core.save_registers(&registers);
    registers
}

/// Makes a message call as the current Thread, in one entry into the kernel.
/// Returns who runs then.
fn enter_message(os: &mut Os, number: u64, first: u64, parts: Parts) -> Option<u64> {
    prepare_message(os, number, first, parts);
    handle_with(os, 1);
    leave(os)
}

/// Returns all registers of the Thread at `thread`.
fn registers_of(os: &Os, thread: u64) -> [u64; REGISTERS] {
    let mut registers = [0; REGISTERS];
    for (index, value) in registers.iter_mut().enumerate() {
        *value = register(os, thread, index);
    }
    registers
}

/// Checks the registers of a Thread, and names those that differ.
#[track_caller]
fn has_registers(os: &Os, thread: u64, expected: [u64; REGISTERS]) {
    for (index, value) in expected.into_iter().enumerate() {
        let actual = register(os, thread, index);
        assert_eq!(actual, value, "register {index}: {actual:#x}, {value:#x}");
    }
}

/// A client with priority 63 in slot 20, an Endpoint in slot 10, a Reply in slot
/// 11, a copy of the Endpoint with badge 42 in slot 12, and a Notification in slot
/// 13. Returns the address of the client, which is Ready.
fn make_client(os: &mut Os) -> u64 {
    let client = new_thread(os, 20, 63);
    os.succeeds(RETYPE, &[4, ENDPOINT, 0, 1, 10]);
    os.succeeds(RETYPE, &[4, REPLY_OBJECT, 0, 1, 11]);
    os.succeeds(COPY, &[10, 12, 7, 42]);
    os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 13]);
    os.succeeds(START, &[20]);
    client
}

/// The table in abi.md, "Messages", for `recv`, `call` and `reply_recv`: which
/// register holds what, and that all others stay.
#[test]
fn a_message_goes_through_the_registers_of_the_table() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        let format = machine.registers;
        let client = make_client(&mut os);
        let receives = Parts {
            // `recv` ignores a label, words and a capability to send.
            label: 99,
            words: [98, 97, 96, 95],
            capability: 1000,
            target: 25,
            reply: 11,
            notification: 13,
        };
        let mut server = prepare_message(&mut os, RECV, 10, receives);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os), Some(client));

        let sends = Parts {
            label: 7,
            words: [1 << 63, 2, 3, u64::MAX],
            capability: 13,
            target: 26,
            // `call` ignores these.
            reply: 1000,
            notification: 1000,
        };
        let mut caller = prepare_message(&mut os, CALL, 12, sends);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os), Some(FIRST));
        server[format.number] = 0;
        server[format.badge] = 42;
        server[format.label] = 7;
        for (place, word) in format.words.into_iter().zip(sends.words) {
            server[place] = word;
        }
        server[format.capability] = 0;
        server[format.arrived] = 1;
        has_registers(&os, FIRST, server);
        assert!(matches!(os.cap(25), Cap::Notification { .. }));

        // The answer. The next message comes without a capability.
        let answers = Parts {
            label: 0,
            words: [5, 0, 0, 6],
            capability: 25,
            target: 27,
            reply: 11,
            notification: 13,
        };
        let mut server = prepare_message(&mut os, REPLY_RECV, 10, answers);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os), Some(client));
        caller[format.number] = 0;
        caller[format.badge] = 0;
        caller[format.label] = 0;
        for (place, word) in format.words.into_iter().zip(answers.words) {
            caller[place] = word;
        }
        caller[format.capability] = 0;
        caller[format.arrived] = 1;
        has_registers(&os, client, caller);
        assert!(matches!(os.cap(26), Cap::Notification { .. }));

        // "After `send` and `reply`, too", only the result changes.
        let mut sender = prepare_message(&mut os, SEND, 10, Parts::default());
        handle_with(&mut os, 1);
        sender[format.number] = 0;
        has_registers(&os, client, sender);
        assert_eq!(leave(&mut os), Some(client));
        server[format.number] = 0;
        for place in format.words.into_iter().chain([
            format.badge,
            format.label,
            format.capability,
            format.arrived,
        ]) {
            server[place] = 0;
        }
        has_registers(&os, FIRST, server);
    }
}

/// abi.md: "If `recv` or `reply_recv` returns a signal, `r15` is 2, `rdi` holds the
/// bits, and `rsi`, `rdx`, `r10`, `r8`, `r9` and `r12` are 0. `r13` and `r14` are
/// unchanged." Whether the signal comes before the call or while it waits.
#[test]
fn a_signal_goes_through_the_registers_of_the_table() {
    for (machine, number) in [
        (X86, RECV),
        (X86, REPLY_RECV),
        (ODD, RECV),
        (ODD, REPLY_RECV),
    ] {
        for signal_first in [false, true] {
            let mut os = Os::boot_on(machine);
            let format = machine.registers;
            let client = make_client(&mut os);
            os.succeeds(COPY, &[13, 14, 2, 1 << 63 | 5]);
            if signal_first {
                os.succeeds(SIGNAL, &[14]);
            }
            let parts = Parts {
                label: 99,
                words: [98, 97, 96, 95],
                capability: 13,
                target: 25,
                reply: 11,
                notification: 13,
            };
            let mut expected = prepare_message(&mut os, number, 10, parts);
            handle_with(&mut os, 1);
            if !signal_first {
                assert_eq!(leave(&mut os), Some(client));
                os.succeeds(SIGNAL, &[14]);
            }
            for place in
                format
                    .words
                    .into_iter()
                    .chain([format.number, format.label, format.capability])
            {
                expected[place] = 0;
            }
            expected[format.badge] = 1 << 63 | 5;
            expected[format.arrived] = abi::arrived::SIGNAL;
            has_registers(&os, FIRST, expected);
            os.check();
        }
    }
}

/// abi.md: "`wait` returns the bits in `rdi`", and nothing else changes, whether it
/// has to wait or not. `signal` changes only the result.
#[test]
fn signals_go_through_one_register() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        let format = machine.registers;
        let client = make_client(&mut os);
        os.succeeds(COPY, &[13, 14, 7, 0b1010]);
        let mut waits = prepare(&mut os, WAIT, &[13]);
        handle_with(&mut os, 1);
        assert_eq!(leave(&mut os), Some(client));
        for _ in 0..2 {
            let mut signals = prepare(&mut os, SIGNAL, &[14]);
            handle_with(&mut os, 1);
            signals[format.number] = 0;
            has_registers(&os, client, signals);
        }
        waits[format.number] = 0;
        waits[format.badge] = 0b1010;
        has_registers(&os, FIRST, waits);
        let mut finds = prepare(&mut os, WAIT, &[13]);
        handle_with(&mut os, 1);
        finds[format.number] = 0;
        finds[format.badge] = 0b1010;
        has_registers(&os, client, finds);
    }
}

/// abi.md: "If the call fails, only `rax` changes."
#[test]
fn a_message_call_that_fails_changes_only_its_result() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        make_client(&mut os);
        let parts = Parts {
            label: 1,
            words: [2, 3, 4, 5],
            capability: 13,
            target: 25,
            reply: 11,
            notification: 13,
        };
        for number in SEND..=WAIT {
            // Slot 1 holds a CapTable.
            let mut expected = prepare_message(&mut os, number, 1, parts);
            handle_with(&mut os, 1);
            expected[machine.registers.number] = 5;
            has_registers(&os, FIRST, expected);
            assert_eq!(os.cap(25), Cap::Empty);
        }
    }
}

/// `NoReply` at once: the design says that "the caller is still current, and
/// `handle` stores the error".
#[test]
fn a_call_without_a_reply_returns_at_once() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_on(machine);
        let client = make_client(&mut os);
        assert_eq!(
            enter_message(&mut os, RECV, 10, Parts::default()),
            Some(client)
        );
        prepare_message(&mut os, CALL, 12, Parts::default());
        assert_eq!(os.call_as_prepared(1), NO_REPLY);
        assert_eq!(os.core.current(), Some(PhysAddr::new(client)));
        // The same through `handle`.
        assert_eq!(leave(&mut os), Some(client));
        assert_eq!(enter(&mut os, YIELD, &[]), Some(FIRST));
        assert_eq!(
            enter_message(&mut os, RECV, 10, Parts::default()),
            Some(client)
        );
        let mut expected = prepare_message(&mut os, CALL, 12, Parts::default());
        handle_with(&mut os, 1);
        expected[machine.registers.number] = 26;
        has_registers(&os, client, expected);
    }
}

/// A Thread that waits is not current any more, so there is nobody to return to.
#[test]
fn a_call_that_waits_leaves_no_caller() {
    for (number, first) in [(SEND, 10), (CALL, 10), (RECV, 10), (WAIT, 13)] {
        let mut os = Os::boot();
        make_client(&mut os);
        prepare_message(&mut os, number, first, Parts::default());
        assert_eq!(os.call_as_prepared(1), Outcome::NotCurrent);
        assert_eq!(os.core.current(), None);
    }
}

/// "all slots are looked up first, `endpoint` before `capability` and `reply`.
/// Only then come the checks of what they hold." Each line repairs one thing.
#[test]
fn the_message_calls_report_errors_in_order() {
    let mut os = Os::boot();
    make_client(&mut os);
    let past = LAST + 1;
    let empty = inside(30, 1);
    let kind = inside(2, 1);
    os.succeeds(COPY, &[10, 14, 1, 0]);
    os.succeeds(COPY, &[10, 15, 2, 0]);
    os.succeeds(COPY, &[10, 16, 5, 0]);
    os.succeeds(COPY, &[13, 17, 1, 0]);
    os.succeeds(COPY, &[13, 18, 6, 0]);
    let mut fails = |number, first, capability, reply, error| {
        let before = os.picture();
        let parts = Parts {
            capability,
            reply,
            // A wrong one is no error.
            target: past,
            ..Parts::default()
        };
        prepare_message(&mut os, number, first, parts);
        let asked = (number, first, capability, reply);
        assert_eq!(os.call_as_prepared(1), error, "{asked:x?}");
        assert_eq!(os.picture(), before, "{asked:x?}");
    };
    // 14 may only receive, 15 only send, and 16 lacks Write.
    for number in [SEND, CALL] {
        fails(number, past, empty, past, INVALID_SLOT);
        fails(number, empty, past, past, EMPTY_SLOT);
        fails(number, kind, past, past, WRONG_KIND);
        fails(number, 0, past, past, INVALID_SLOT);
        // The capability is found before slot 30 turns out to be empty.
        fails(number, 30, past, past, INVALID_SLOT);
        fails(number, 30, empty, past, EMPTY_SLOT);
        fails(number, 30, kind, past, WRONG_KIND);
        fails(number, 1, 30, past, WRONG_KIND);
        fails(number, 30, 4, past, EMPTY_SLOT);
        fails(number, 14, 30, past, MISSING_RIGHT);
        fails(number, 16, 13, past, MISSING_RIGHT);
        fails(number, 15, 30, past, EMPTY_SLOT);
        fails(number, 15, 4, past, CANNOT_COPY);
        fails(number, 15, 13, past, MISSING_RIGHT);
    }
    fails(RECV, past, past, empty, INVALID_SLOT);
    fails(RECV, empty, past, past, EMPTY_SLOT);
    fails(RECV, 30, past, past, INVALID_SLOT);
    fails(RECV, 30, past, kind, WRONG_KIND);
    fails(RECV, 30, past, 1, EMPTY_SLOT);
    fails(RECV, 13, past, 30, WRONG_KIND);
    fails(RECV, 15, past, 30, MISSING_RIGHT);
    fails(RECV, 10, past, 30, EMPTY_SLOT);
    fails(RECV, 10, past, 10, WRONG_KIND);

    fails(REPLY, past, empty, past, INVALID_SLOT);
    fails(REPLY, empty, past, past, EMPTY_SLOT);
    fails(REPLY, 30, past, past, INVALID_SLOT);
    fails(REPLY, 30, 4, past, EMPTY_SLOT);
    fails(REPLY, 10, 30, past, WRONG_KIND);
    fails(REPLY, 11, 30, past, EMPTY_SLOT);
    fails(REPLY, 11, 4, past, CANNOT_COPY);
    fails(REPLY, 11, 13, past, NO_CALLER);
    fails(REPLY, 11, 0, past, NO_CALLER);

    fails(REPLY_RECV, past, empty, empty, INVALID_SLOT);
    fails(REPLY_RECV, empty, past, past, EMPTY_SLOT);
    fails(REPLY_RECV, 30, 13, past, INVALID_SLOT);
    fails(REPLY_RECV, 30, past, 11, INVALID_SLOT);
    // "`reply_recv` needs one", so 0 is no slot.
    fails(REPLY_RECV, 30, 0, 0, INVALID_SLOT);
    fails(REPLY_RECV, 30, 30, 30, EMPTY_SLOT);
    fails(REPLY_RECV, 13, 30, 30, WRONG_KIND);
    fails(REPLY_RECV, 15, 30, 30, MISSING_RIGHT);
    fails(REPLY_RECV, 10, 4, 30, EMPTY_SLOT);
    fails(REPLY_RECV, 10, 30, 10, WRONG_KIND);
    fails(REPLY_RECV, 10, 30, 11, EMPTY_SLOT);
    fails(REPLY_RECV, 10, 4, 11, CANNOT_COPY);

    // 17 may only wait, and 18 only signal.
    for (number, weak) in [(SIGNAL, 17), (WAIT, 18)] {
        fails(number, past, past, past, INVALID_SLOT);
        fails(number, empty, past, past, EMPTY_SLOT);
        fails(number, 30, past, past, EMPTY_SLOT);
        fails(number, 10, past, past, WRONG_KIND);
        fails(number, weak, past, past, MISSING_RIGHT);
    }
}

/// AMBIGUOUS: `reply_recv(endpoint, reply, message, capability, target)` lists the
/// Reply before the capability, and syscalls.md says "errors of finding its slots
/// in the order they are listed". But the part about messages says only "`endpoint`
/// before `capability` and `reply`". This follows the first one.
#[test]
fn reply_recv_finds_the_reply_before_the_capability() {
    let mut os = Os::boot();
    make_client(&mut os);
    for (reply, capability, error) in [
        (LAST + 1, inside(30, 1), INVALID_SLOT),
        (inside(30, 1), LAST + 1, EMPTY_SLOT),
    ] {
        let parts = Parts {
            reply,
            capability,
            ..Parts::default()
        };
        prepare_message(&mut os, REPLY_RECV, 10, parts);
        assert_eq!(os.call_as_prepared(1), error);
    }
}

/// A Reply that is in use: "`recv` refuses one that is still connected to a
/// caller", or with which another Thread waits to receive.
#[test]
fn a_reply_in_use_is_refused() {
    let mut os = Os::boot();
    let client = make_client(&mut os);
    let with_reply = Parts {
        reply: 11,
        ..Parts::default()
    };
    // The first program waits to receive with the Reply.
    assert_eq!(enter_message(&mut os, RECV, 10, with_reply), Some(client));
    for (number, first, error) in [
        (RECV, 10, REPLY_IN_USE),
        (REPLY_RECV, 10, REPLY_IN_USE),
        (REPLY, 11, NO_CALLER),
    ] {
        prepare_message(&mut os, number, first, with_reply);
        assert_eq!(os.call_as_prepared(1), error, "call {number}");
    }
    // Now the client waits for its answer.
    assert_eq!(
        enter_message(&mut os, CALL, 10, Parts::default()),
        Some(FIRST)
    );
    prepare_message(&mut os, RECV, 10, with_reply);
    assert_eq!(os.call_as_prepared(1), REPLY_IN_USE);
    prepare_message(&mut os, REPLY, 11, Parts::default());
    assert_eq!(os.call_as_prepared(1), SUCCESS);
    prepare_message(&mut os, REPLY, 11, Parts::default());
    assert_eq!(os.call_as_prepared(1), NO_CALLER);
}

/// "Finding a slot can fail, in every call", for every argument that is a name.
#[test]
fn a_name_fails_in_the_same_way_in_the_message_calls() {
    let mut os = Os::boot();
    make_client(&mut os);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 7, 1, 8]);
    let wrong = [
        (LAST + 1, INVALID_SLOT),
        (inside(LAST + 1, 1), INVALID_SLOT),
        (inside(8, 2), INVALID_SLOT),
        (inside(8, 0), INVALID_SLOT),
        (inside(9, 0), EMPTY_SLOT),
        (inside(10, 0), WRONG_KIND),
        (inside(2, 3), WRONG_KIND),
        (u64::MAX, INVALID_SLOT),
    ];
    let mut fails = |number, first, capability, reply, error| {
        let parts = Parts {
            capability,
            reply,
            ..Parts::default()
        };
        prepare_message(&mut os, number, first, parts);
        assert_eq!(os.call_as_prepared(1), error, "call {number}");
    };
    for (name, error) in wrong {
        for number in SEND..=WAIT {
            fails(number, name, 0, 11, error);
        }
        for (number, first) in [(SEND, 10), (CALL, 10), (REPLY, 11), (REPLY_RECV, 10)] {
            fails(number, first, name, 11, error);
        }
        for number in [RECV, REPLY_RECV] {
            fails(number, 10, 0, name, error);
        }
    }
    for (name, error) in wrong {
        for number in [RECV, REPLY_RECV] {
            let parts = Parts {
                reply: 11,
                notification: name,
                ..Parts::default()
            };
            prepare_message(&mut os, number, 10, parts);
            assert_eq!(os.call_as_prepared(1), error, "call {number}");
        }
    }
}

/// syscalls.md: "all slots are looked up first, in the order `endpoint`, `reply`,
/// `capability`, `notification`. Only then come the checks of what they hold."
#[test]
fn the_slot_of_the_notification_is_found_last() {
    let mut os = Os::boot();
    make_client(&mut os);
    let (past, empty) = (LAST + 1, inside(30, 1));
    for (number, first, reply, capability, notification, error) in [
        (RECV, empty, 0, 0, past, EMPTY_SLOT),
        (RECV, 10, empty, 0, past, EMPTY_SLOT),
        (RECV, 30, 30, past, empty, EMPTY_SLOT),
        (RECV, 30, 30, past, past, INVALID_SLOT),
        (REPLY_RECV, 10, empty, past, past, EMPTY_SLOT),
        (REPLY_RECV, 10, 11, empty, past, EMPTY_SLOT),
        (REPLY_RECV, 10, 11, past, empty, INVALID_SLOT),
        // Slot 13 holds no Endpoint, and slot 30 nothing.
        (REPLY_RECV, 13, 30, 30, past, INVALID_SLOT),
    ] {
        let parts = Parts {
            capability,
            reply,
            notification,
            ..Parts::default()
        };
        prepare_message(&mut os, number, first, parts);
        assert_eq!(os.call_as_prepared(1), error, "call {number}: {parts:?}");
    }
}

/// A caller without a CapTable cannot name anything.
#[test]
fn the_message_calls_without_a_table() {
    let mut os = Os::boot();
    make_client(&mut os);
    os.succeeds(REVOKE, &[1]);
    for number in SEND..=WAIT {
        for first in [0, 10, LAST + 1] {
            prepare_message(&mut os, number, first, Parts::default());
            assert_eq!(os.call_as_prepared(1), EMPTY_SLOT, "call {number}");
        }
    }
}

/// The message calls reach slots of other tables, in every argument.
#[test]
fn every_message_call_reaches_slots_of_other_tables() {
    let mut os = Os::boot();
    let client = make_client(&mut os);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 8]);
    for (from, to) in [(10, 1), (11, 2), (13, 3)] {
        os.succeeds(MOVE, &[from, inside(8, to)]);
    }
    let receives = Parts {
        target: inside(8, 6),
        reply: inside(8, 2),
        ..Parts::default()
    };
    let next = enter_message(&mut os, RECV, inside(8, 1), receives);
    assert_eq!(next, Some(client));
    let sends = Parts {
        capability: inside(8, 3),
        target: inside(8, 7),
        ..Parts::default()
    };
    let next = enter_message(&mut os, CALL, inside(8, 1), sends);
    assert_eq!(next, Some(FIRST));
    let answers = Parts {
        capability: inside(8, 6),
        ..Parts::default()
    };
    let next = enter_message(&mut os, REPLY, inside(8, 2), answers);
    assert_eq!(next, Some(FIRST));
    for index in [3, 6, 7] {
        os.succeeds(SIGNAL, &[inside(8, index)]);
    }
    let arrived = register(&os, client, os.machine.registers.arrived);
    assert_eq!(arrived, abi::arrived::CAPABILITY);
}

/// The design: `find_for` "finds a slot by a name that `thread` uses", and `find` is
/// this for the current Thread.
#[test]
fn each_thread_uses_its_own_names() {
    let mut os = Os::boot();
    let client = PhysAddr::new(make_client(&mut os));
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 8]);
    os.succeeds(COPY, &[13, inside(8, 5), 7, 0]);
    let name = abi::SlotName::from_raw;
    let shared = os.core.find_for(client, name(5));
    assert_eq!(shared, os.core.find(name(5)));
    os.succeeds(ATTACH, &[20, 1, 8]);
    assert_eq!(
        os.core.find_for(client, name(5)),
        os.core.find(name(inside(8, 5)))
    );
    for (raw, error) in [
        (8, abi::Error::InvalidSlot),
        (inside(1, 1), abi::Error::EmptySlot),
        (inside(5, 1), abi::Error::WrongKind),
    ] {
        assert_eq!(os.core.find_for(client, name(raw)), Err(error));
        assert!(os.core.find(name(5)).is_ok());
    }
}

/// The signatures in the design: the operations take slots that were looked up, and
/// read the rest from the registers of the current Thread.
#[test]
fn the_operations_read_the_message_from_the_registers() {
    let mut os = Os::boot();
    let client = make_client(&mut os);
    let slot = |os: &Os, index| os.core.slot(os.table, index).unwrap();
    let [endpoint, reply, badged, bell] = [10, 11, 12, 13].map(|index| slot(&os, index));
    let parts = Parts {
        label: 3,
        words: [4, 5, 6, 7],
        capability: 13,
        target: 25,
        reply: 11,
        notification: 0,
    };
    let format = os.machine.registers;
    let words = |os: &Os, thread| format.words.map(|place| register(os, thread, place));

    prepare_message(&mut os, RECV, 10, parts);
    assert_eq!(os.core.recv(endpoint, Some(reply), None), Ok(()));
    assert_eq!(os.core.current(), None);
    assert_eq!(leave(&mut os), Some(client));
    prepare_message(&mut os, CALL, 12, parts);
    assert_eq!(os.core.call(badged, Some(bell)), Ok(()));
    assert_eq!(os.core.current(), None);
    assert_eq!(register(&os, FIRST, format.badge), 42);
    assert_eq!(words(&os, FIRST), [4, 5, 6, 7]);
    assert!(matches!(os.cap(25), Cap::Notification { .. }));
    os.check();

    assert_eq!(leave(&mut os), Some(FIRST));
    let answers = Parts {
        capability: 0,
        words: [8, 9, 0, 0],
        ..parts
    };
    prepare_message(&mut os, REPLY, 11, answers);
    assert_eq!(os.core.reply(reply, None), Ok(()));
    assert_eq!(words(&os, client), [8, 9, 0, 0]);
    assert_eq!(os.core.reply(reply, None), Err(abi::Error::NoCaller));
    assert_eq!(os.core.reply_recv(endpoint, reply, None, None), Ok(()));
    assert_eq!(os.core.current(), None);
    os.check();

    assert_eq!(leave(&mut os), Some(client));
    prepare_message(&mut os, SEND, 10, answers);
    assert_eq!(os.core.send(endpoint, None), Ok(()));
    assert_eq!(os.core.current(), Some(PhysAddr::new(client)));
    assert_eq!(os.core.signal(bell), Ok(()));
    assert_eq!(os.core.wait(bell), Ok(()));
    assert_eq!(register(&os, client, format.badge), 1);
    assert_eq!(os.core.wait(bell), Ok(()));
    assert_eq!(os.core.current(), None);
    os.check();
}

// Calls about devices.

/// Makes a call through `handle`, and expects this result and this work. Everything else
/// in the registers of the caller stays as it was.
#[track_caller]
fn demand(os: &mut Os, number: u64, arguments: &[u64], result: u64, work: Option<Work>) {
    let mut registers = prepare(os, number, arguments);
    let mut budget = Budget::new(NonZeroU32::MIN);
    let left = handle(&mut os.core, &mut budget).map(Work::from);
    os.check();
    assert_eq!(left, work, "call {number} with {arguments:x?}");
    registers[os.machine.registers.number] = result;
    let caller = os.core.current().unwrap().raw();
    has_registers(os, caller, registers);
}

/// abi.md, "Calls": the numbers 22 to 28 and the order of their arguments. The work is
/// what `docs/design/devices.md` lists.
#[test]
fn the_calls_about_devices_leave_work_for_the_kernel() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_with_devices(machine);
        os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 10]);
        demand(&mut os, NARROW, &[ALL_PORTS, 11, 0x40, 4], 0, None);
        demand(&mut os, NARROW, &[ALL_INTERRUPTS, 12, 0, 21], 0, None);
        assert_eq!(
            os.cap(11),
            Cap::Ports {
                first: 0x40,
                count: 4
            }
        );
        assert_eq!(
            os.cap(12),
            Cap::Interrupts {
                first: 0,
                count: 21
            }
        );
        demand(&mut os, BIND, &[12, 20, 10], 0, Some(Work::Connect(20)));
        assert!(os.core.interrupt(interrupt(20)));
        demand(&mut os, ACKNOWLEDGE, &[12, 20], 0, Some(Work::Unmask(20)));
        demand(&mut os, BIND, &[12, 20, 0], 0, Some(Work::Mask(20)));
        let (port, size) = (0x42, 2);
        let work = Work::In { port, size };
        demand(&mut os, PORT_IN, &[11, port, size], 0, Some(work));
        let value = 0x1234;
        let work = Work::Out { port, size, value };
        demand(&mut os, PORT_OUT, &[11, port, size, value], 0, Some(work));
        // No other call leaves work.
        demand(&mut os, COPY, &[10, 13, 7, 0], 0, None);
        demand(&mut os, SIGNAL, &[13], 0, None);
        demand(&mut os, BIND, &[ALL_INTERRUPTS, 176, 10], 0, None);
        demand(&mut os, ACKNOWLEDGE, &[ALL_INTERRUPTS, 176], 0, None);
        assert_eq!(MESSAGE_OF, abi::number::MESSAGE_OF);
        assert_eq!(CONNECT_DEVICE, abi::number::CONNECT_DEVICE);
        assert_eq!(SET_TIMER, abi::number::SET_TIMER);
    }
}

/// `port_in` in two steps: the core says what to read, and then stores it "where `wait`
/// stores its bits". Without a current Thread, there is nobody to tell.
#[test]
fn the_value_of_a_port_goes_through_one_register() {
    for machine in [X86, ODD] {
        let mut os = Os::boot_with_devices(machine);
        let format = machine.registers;
        let mut registers = prepare(&mut os, PORT_IN, &[ALL_PORTS, 0x60, 4]);
        handle_with(&mut os, 1);
        os.core.set_port_value(u32::MAX);
        registers[format.number] = 0;
        registers[format.badge] = 0xffff_ffff;
        has_registers(&os, FIRST, registers);
        assert_eq!(os.call(STOP, &[2], 1), Outcome::NotCurrent);
        let stopped = registers_of(&os, FIRST);
        os.core.set_port_value(7);
        has_registers(&os, FIRST, stopped);
    }
}

/// abi.md: "`message_of` returns the address in `rdi` and the value in `rsi`."
#[test]
fn message_of_returns_two_numbers() {
    let mut os = Os::boot_with_devices(X86);
    let mut registers = prepare(&mut os, MESSAGE_OF, &[ALL_INTERRUPTS, 130, ALL_DEVICES, 24]);
    handle_with(&mut os, 1);
    // `rax`, `rdi` and `rsi`.
    (registers[0], registers[5], registers[4]) = (0, 0xfee0_3000, 194);
    has_registers(&os, FIRST, registers);
}

/// abi.md: "`set_timer` [returns] the time since boot in nanoseconds" in `rdi`, and nothing else
/// changes. No work is left for the kernel.
#[test]
fn set_timer_returns_the_time_in_one_register() {
    // 1,234 ticks after boot, rounded down.
    for (machine, time) in [(X86, 12_340_000), (ODD, 123_313_680)] {
        let mut os = Os::boot_with_devices(machine);
        let format = machine.registers;
        os.core.charge(1_234);
        os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 10]);
        demand(&mut os, BIND, &[ALL_INTERRUPTS, 176, 10], 0, None);
        for nanoseconds in [1, 0, u64::MAX] {
            let arguments = [ALL_INTERRUPTS, 176, nanoseconds];
            let mut registers = prepare(&mut os, SET_TIMER, &arguments);
            let mut budget = Budget::new(NonZeroU32::MIN);
            assert_eq!(handle(&mut os.core, &mut budget), None);
            os.check();
            (registers[format.number], registers[format.badge]) = (0, time);
            has_registers(&os, FIRST, registers);
        }
    }
}

/// Finding slots and errors, in the calls about devices. "errors in the numbers it was
/// given, errors of finding its slots in the order they are listed, then the other
/// checks". Nothing changes, and no work is left.
#[test]
fn the_calls_about_devices_report_errors_in_order() {
    let mut os = Os::boot_with_devices(ODD);
    os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 10]);
    os.succeeds(COPY, &[10, 11, 1, 0]);
    let past = LAST + 1;
    let through_empty = inside(20, 1);
    let [invalid_slot, empty_slot, wrong_kind] = [2, 3, 5];
    let (invalid_size, invalid_count) = (7, 8);
    let (slot_in_use, missing_right) = (4, 22);
    let (out_of_range, invalid_interrupt, no_iommu) = (27, 28, 31);
    let all = ALL_INTERRUPTS;
    for (number, arguments, error) in [
        (NARROW, [past, past, u64::MAX, 0], invalid_count),
        (NARROW, [past, through_empty, u64::MAX, 1], invalid_slot),
        (NARROW, [through_empty, past, u64::MAX, 1], empty_slot),
        (NARROW, [1, past, u64::MAX, 1], invalid_slot),
        (NARROW, [1, 1, u64::MAX, 1], wrong_kind),
        (NARROW, [all, 1, 177, 1], out_of_range),
        (NARROW, [all, 1, 176, 1], slot_in_use),
        (BIND, [past, 177, through_empty, 0], invalid_slot),
        (BIND, [through_empty, 177, past, 0], empty_slot),
        (BIND, [1, 177, past, 0], invalid_slot),
        (BIND, [1, 177, 20, 0], wrong_kind),
        (BIND, [all, 177, 20, 0], out_of_range),
        (BIND, [all, 2, 20, 0], invalid_interrupt),
        (BIND, [all, 1, 20, 0], empty_slot),
        (BIND, [all, 1, 1, 0], wrong_kind),
        (BIND, [all, 1, 11, 0], missing_right),
        (ACKNOWLEDGE, [past, 177, 0, 0], invalid_slot),
        (ACKNOWLEDGE, [20, 177, 0, 0], empty_slot),
        (ACKNOWLEDGE, [1, 177, 0, 0], wrong_kind),
        (ACKNOWLEDGE, [all, 177, 0, 0], out_of_range),
        (ACKNOWLEDGE, [all, 2, 0, 0], invalid_interrupt),
        (MESSAGE_OF, [past, 177, ALL_DEVICES, 24], invalid_slot),
        (MESSAGE_OF, [20, 177, ALL_DEVICES, 24], empty_slot),
        (MESSAGE_OF, [1, 177, ALL_DEVICES, 24], wrong_kind),
        (MESSAGE_OF, [all, 177, ALL_DEVICES, 24], out_of_range),
        (MESSAGE_OF, [all, 1, ALL_DEVICES, 24], invalid_interrupt),
        (MESSAGE_OF, [all, 176, 20, 24], invalid_interrupt),
        (MESSAGE_OF, [all, 177, past, 24], invalid_slot),
        (MESSAGE_OF, [all, 130, 20, 65_536], empty_slot),
        (MESSAGE_OF, [all, 130, all, 65_536], wrong_kind),
        (MESSAGE_OF, [all, 130, ALL_DEVICES, 65_536], out_of_range),
        (CONNECT_DEVICE, [past, 65_536, past, 0], invalid_slot),
        (CONNECT_DEVICE, [ALL_DEVICES, 65_536, past, 0], invalid_slot),
        (CONNECT_DEVICE, [20, 65_536, 20, 0], empty_slot),
        (CONNECT_DEVICE, [all, 65_536, 20, 0], wrong_kind),
        (CONNECT_DEVICE, [ALL_DEVICES, 65_536, 20, 0], out_of_range),
        (CONNECT_DEVICE, [ALL_DEVICES, 24, 20, 0], no_iommu),
        (CONNECT_DEVICE, [ALL_DEVICES, 24, 0, 0], no_iommu),
        (SET_TIMER, [past, 177, 0, 0], invalid_slot),
        (SET_TIMER, [20, 177, 0, 0], empty_slot),
        (SET_TIMER, [1, 177, 0, 0], wrong_kind),
        (SET_TIMER, [all, 177, 0, 0], out_of_range),
        (SET_TIMER, [all, 1, 1000, 0], invalid_interrupt),
        (SET_TIMER, [all, 175, 1000, 0], invalid_interrupt),
        (PORT_IN, [past, PORTS, 3, 0], invalid_size),
        (PORT_IN, [past, PORTS, 4, 0], invalid_slot),
        (PORT_IN, [all, PORTS, 4, 0], wrong_kind),
        (PORT_IN, [ALL_PORTS, PORTS - 3, 4, 0], out_of_range),
        (PORT_OUT, [past, PORTS, 0, 0], invalid_size),
        (PORT_OUT, [20, PORTS, 1, 0], empty_slot),
        (PORT_OUT, [all, PORTS, 1, 0], wrong_kind),
        (PORT_OUT, [ALL_PORTS, PORTS, 1, 0], out_of_range),
    ] {
        let before = os.picture();
        demand(&mut os, number, &arguments, error, None);
        assert_eq!(os.picture(), before);
    }
    // Without a table, nothing can be found, and wrong numbers still come first.
    os.succeeds(REVOKE, &[1]);
    for number in NARROW..=SET_TIMER {
        demand(&mut os, number, &[all, 1, 1, 1], empty_slot, None);
    }
    demand(&mut os, NARROW, &[all, 1, 1, 0], invalid_count, None);
    demand(&mut os, PORT_IN, &[all, 1, 0], invalid_size, None);
}

/// Every call about devices reaches slots of other tables, in every argument.
#[test]
fn the_calls_about_devices_reach_slots_of_other_tables() {
    let mut os = Os::boot_with_devices(ODD);
    os.succeeds(RETYPE, &[4, CAP_TABLE, 9, 1, 8]);
    os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, inside(8, 1)]);
    os.succeeds(MOVE, &[ALL_INTERRUPTS, inside(8, 2)]);
    let narrow = [inside(8, 2), inside(8, 3), 130, 1];
    demand(&mut os, NARROW, &narrow, 0, None);
    let bind = [inside(8, 3), 130, inside(8, 1)];
    demand(&mut os, BIND, &bind, 0, None);
    assert!(os.core.has_connection());
    assert!(!os.core.interrupt(interrupt(130)));
    demand(&mut os, ACKNOWLEDGE, &[inside(8, 3), 130], 0, None);
    os.succeeds(MOVE, &[ALL_PORTS, inside(8, 4)]);
    let work = Work::In { port: 0, size: 1 };
    demand(&mut os, PORT_IN, &[inside(8, 4), 0, 1], 0, Some(work));
}

/// The signatures of the design, called directly. The results are the same as through
/// `handle`.
#[test]
fn the_operations_on_devices_can_be_called_directly() {
    use abi::Error;
    let mut os = Os::boot_with_devices(ODD);
    os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 10]);
    let slot = |os: &Os, index| os.core.slot(os.table, index).unwrap();
    let [all, ports, devices, bell, part, empty] =
        [ALL_INTERRUPTS, ALL_PORTS, ALL_DEVICES, 10, 11, 12].map(|index| slot(&os, index));
    let core = &mut os.core;
    assert_eq!(core.narrow(all, part, 0, 0), Err(Error::InvalidCount));
    assert_eq!(core.narrow(all, part, 177, 1), Err(Error::OutOfRange));
    assert_eq!(core.narrow(all, part, 0, 21), Ok(()));
    let work = |done: Result<Option<DeviceWork>, Error>| done.map(|work| work.map(Work::from));
    let bound = core.bind(part, 1, Some(bell));
    assert_eq!(work(bound), Ok(Some(Work::Connect(1))));
    assert!(core.has_connection());
    assert!(!core.interrupt(interrupt(1)) && core.interrupt(interrupt(1)));
    let done = core.acknowledge(part, 1);
    assert_eq!(work(done), Ok(Some(Work::Unmask(1))));
    assert_eq!(work(core.acknowledge(part, 1)), Ok(None));
    let ended = core.bind(part, 1, None);
    assert_eq!(work(ended), Ok(Some(Work::Mask(1))));
    assert!(!core.has_connection());
    assert_eq!(work(core.bind(part, 2, None)), Err(Error::InvalidInterrupt));
    let bound = core.bind(part, 1, Some(empty));
    assert_eq!(work(bound), Err(Error::EmptySlot));
    // "`0xfee0_0000` plus that number shifted by 12 bits, and the vector": `Machine`
    // gives both.
    let message = (ODD.message_address, ODD.first_vector + 175);
    assert_eq!(core.message_of(all, 175, devices, 24), Ok(message));
    assert_eq!(
        core.message_of(part, 175, devices, 24),
        Err(Error::OutOfRange)
    );
    assert_eq!(
        core.message_of(part, 5, devices, 24),
        Err(Error::InvalidInterrupt)
    );

    let read = core.port_in(ports, 0xfffc, PortSize::Four);
    let (port, size) = (0xfffc, 4);
    assert_eq!(read.map(Work::from), Ok(Work::In { port, size }));
    let written = core.port_out(ports, 0xffff, PortSize::One, 0x1ff);
    let expected = Work::Out {
        port: 0xffff,
        size: 1,
        value: 0xff,
    };
    assert_eq!(written.map(Work::from), Ok(expected));
    let refused = core.port_in(ports, 0xffff, PortSize::Two);
    assert_eq!(refused.map(Work::from), Err(Error::OutOfRange));
    let refused = core.port_out(ports, 0xfffd, PortSize::Four, 0);
    assert_eq!(refused.map(Work::from), Err(Error::OutOfRange));
    let refused = core.port_in(all, 0, PortSize::One);
    assert_eq!(refused.map(Work::from), Err(Error::WrongKind));
    os.check();
}

/// `interrupt` needs no current Thread, and never makes one current.
#[test]
fn an_interrupt_comes_when_nobody_runs() {
    let mut os = Os::boot_with_devices(ODD);
    os.succeeds(RETYPE, &[4, NOTIFICATION, 0, 1, 10]);
    let work = Some(Work::Connect(1));
    demand(&mut os, BIND, &[ALL_INTERRUPTS, 1, 10], 0, work);
    let mut waits = prepare(&mut os, WAIT, &[10]);
    handle_with(&mut os, 1);
    assert_eq!(os.core.schedule(), None);
    assert!(os.core.has_connection());
    assert!(!os.core.interrupt(interrupt(1)));
    os.check();
    assert_eq!(os.core.current(), None);
    assert_eq!(os.core.schedule(), Some(PhysAddr::new(FIRST)));
    waits[os.machine.registers.number] = 0;
    waits[os.machine.registers.badge] = 1;
    has_registers(&os, FIRST, waits);
}

/// A core whose kernel has made no table for interrupts has none, and nothing that asks
/// about them stops it.
#[test]
fn a_kernel_without_interrupts_has_no_connection() {
    let os = Os::boot();
    assert!(!os.core.has_connection());
}

/// The design: "`assert_valid` checks them too", which means the positions of the parts
/// of a message.
#[test]
fn a_position_past_the_registers_stops_the_kernel_at_boot() {
    let changes: [fn(&mut RegisterFormat); 10] = [
        |format| format.badge = REGISTERS,
        |format| format.label = REGISTERS,
        |format| format.words[0] = REGISTERS,
        |format| format.words[1] = REGISTERS,
        |format| format.words[2] = usize::MAX,
        |format| format.words[3] = REGISTERS,
        |format| format.capability = REGISTERS,
        |format| format.target = REGISTERS,
        |format| format.reply = REGISTERS,
        |format| format.arrived = REGISTERS,
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let mut machine = ODD;
        change(&mut machine.registers);
        let result = std::panic::catch_unwind(|| {
            let (_ram, window) = Ram::new(1, RAM);
            let _core = Core::new(window, PhysAddr::new(RAM), machine);
        });
        assert!(result.is_err(), "position {number} is not checked");
    }
}

/// The label that `abi` names, and the words that the kernel gives.
#[test]
fn the_kernel_reports_a_fault_with_the_label_of_the_abi() {
    assert_eq!(abi::FAULT, 0xfa17);
    let mut os = Os::boot();
    let client = make_client(&mut os);
    os.succeeds(ATTACH, &[20, 3, 12]);
    let next = enter_message(&mut os, RECV, 10, Parts::default());
    assert_eq!(next, Some(client));
    let end = 0x7fff_ffff_f000;
    assert!(os.core.fault([14, end, 0x14, end]));
    os.check();
    assert_eq!(leave(&mut os), Some(FIRST));
    let format = os.machine.registers;
    let registers = registers_of(&os, FIRST);
    assert_eq!(registers[format.label], abi::FAULT);
    assert_eq!(registers[format.badge], 42);
    assert_eq!(
        format.words.map(|place| registers[place]),
        [14, end, 0x14, end]
    );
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

/// Something that a program does.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// A call with its arguments in registers.
    Call(u64, [u64; 5]),
    /// A call about a message or a signal.
    Message(u64, u64, Parts),
    Fault([u64; 4]),
    Interrupt(u64),
}

/// A call about a message or a signal, whose names often lead somewhere.
fn any_message() -> impl Strategy<Value = Event> {
    let optional = || prop_oneof![2 => Just(0), 3 => any_name()];
    let first = prop_oneof![5 => 10..=14_u64, 1 => any_name()];
    let parts = (0..2_u64, any::<[u64; 4]>(), optional(), optional());
    let reply = prop_oneof![1 => Just(0), 4 => Just(11), 1 => any_name()];
    let notification = prop_oneof![3 => Just(0), 3 => Just(13), 1 => any_name()];
    (SEND..=WAIT, first, parts, reply, notification).prop_map(
        |(number, first, (label, words, capability, target), reply, notification)| {
            // Slot 11 holds a Reply and slot 13 a Notification.
            let first = match number {
                REPLY if first <= 14 => 11,
                SIGNAL | WAIT if first <= 14 => 13,
                _ => first,
            };
            let parts = Parts {
                label,
                words,
                capability,
                target,
                reply,
                notification,
            };
            Event::Message(number, first, parts)
        },
    )
}

/// A call about devices. Slot 27 holds all places, slot 28 all interrupts, slot 29 all
/// ports, and slot 13 a Notification.
fn any_device_call() -> impl Strategy<Value = Event> {
    let range = prop_oneof![
        5 => ALL_DEVICES..=ALL_PORTS,
        2 => any_name(),
    ];
    let number = || {
        prop_oneof![
            6 => 0..25_u64,
            2 => 126..INTERRUPTS + 1,
            1 => PORTS - 4..=PORTS,
            1 => any::<u64>(),
        ]
    };
    let last = prop_oneof![4 => 0..5_u64, 2 => Just(13), 1 => any::<u64>()];
    (
        prop_oneof![9 => NARROW..=SET_TIMER, 1 => Just(CONNECT_DEVICE)],
        range,
        number(),
        number(),
        last,
        any_name(),
    )
        .prop_map(|(number, slot, first, second, last, target)| {
            let arguments = match number {
                NARROW => [slot, target, first, second, 0],
                MESSAGE_OF => [slot, first, ALL_DEVICES, second, 0],
                _ => [slot, first, last, second, 0],
            };
            Event::Call(number, arguments)
        })
}

/// Anything, but mostly something that fits.
fn any_event() -> impl Strategy<Value = Event> {
    prop_oneof![
        5 => any_call().prop_map(|(number, arguments)| Event::Call(number, arguments)),
        5 => any_message(),
        1 => any::<[u64; 4]>().prop_map(Event::Fault),
        4 => any_device_call(),
        2 => (0..INTERRUPTS)
            .prop_filter("no line has this number", |n| wire(*n) != Wire::Missing)
            .prop_map(Event::Interrupt),
    ]
}

/// Lets somebody run again after all Threads have stopped or wait. Returns whether
/// that worked.
fn restart(os: &mut Os) -> bool {
    // The table made at boot has a capability directly below the root, as long as it
    // lives.
    let object = PhysAddr::new(RAM + 0x1000);
    let mut child = os.core.first_child(os.core.root());
    while let Some(slot) = child {
        if matches!(os.core.cap(slot), Cap::CapTable { object: table, .. } if table == object) {
            break;
        }
        child = os.core.next_sibling(slot);
    }
    if child.is_none() {
        return false;
    }
    for slot in [2, 20, 21] {
        let Ok(slot) = os.core.slot(os.table, slot) else {
            return false;
        };
        // A slot may hold anything by now.
        let _ = os.core.stop(slot);
        let _ = os.core.start(slot);
    }
    os.core.schedule().is_some()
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
    /// whichever Thread the kernel chooses.
    #[test]
    fn a_program_cannot_stop_the_kernel(
        events in prop::collection::vec(
            (any_event(), 1..20_u32),
            if cfg!(miri) { 10 } else { 80 },
        ),
        is_odd in any::<bool>(),
    ) {
        let mut os = Os::boot_with_devices(if is_odd { ODD } else { X86 });
        make_client(&mut os);
        new_thread(&mut os, 21, 63);
        os.succeeds(START, &[21]);
        os.succeeds(ATTACH, &[21, 3, 12]);
        for (event, steps) in events {
            match event {
                Event::Call(number, arguments) => {
                    prepare(&mut os, number, &arguments);
                }
                Event::Message(number, first, parts) => {
                    prepare_message(&mut os, number, first, parts);
                }
                Event::Fault(words) => {
                    os.core.fault(words);
                    os.check();
                }
                Event::Interrupt(number) => {
                    let is_masked = os.core.interrupt(interrupt(number));
                    prop_assert!(!is_masked || wire(number).is_line());
                    os.check();
                }
            }
            if !matches!(event, Event::Fault(_) | Event::Interrupt(_)) {
                let outcome = os.call_as_prepared(steps);
                let gone = os.core.current().is_none();
                prop_assert_eq!(outcome == Outcome::NotCurrent, gone);
                if let Outcome::Return(result) = outcome {
                    // None of the errors about shares, and only `NoIommu` of those about IOMMUs,
                    // because this computer has none.
                    prop_assert!(result <= 29 || result == 31);
                }
            }
            os.core.charge(u64::from(steps));
            if os.core.schedule().is_none() && !restart(&mut os) {
                break;
            }
            let _ = os.core.take_flush();
        }
    }
}
