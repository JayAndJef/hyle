//! The states of a Thread, its registers and its end. See `docs/spec/threads.md`,
//! "States" and "Faults", and `set_registers`, `start` and `stop` in
//! `docs/spec/syscalls.md`.

use abi::Error;
use kcore::cap::Rights;
use kcore::machine::REGISTERS;

use super::{make, object_in, thread};
use crate::common::kernel::offset;
use crate::common::machine::ODD;
use crate::common::model::{Kind, State};
use crate::common::{
    LARGE, Os, PLENTY, ROOMY, SMALL, SMALL_START, SPACE, THREAD, THREAD_START, at, check_spaces,
    inside, own, revoke, some,
};

/// Values that a program could have in its registers.
fn some_registers(seed: u64) -> [u64; REGISTERS] {
    let mut registers = [0; REGISTERS];
    for (value, index) in registers.iter_mut().zip(1..) {
        *value = seed.wrapping_mul(index) ^ (index << 56);
    }
    registers
}

/// "Every new Thread starts here", which is Stopped. "A new Thread has 0." The
/// design: "`retype` and `boot_object` write the initial ones" of the registers.
#[test]
fn a_new_thread_is_stopped_with_initial_registers() {
    check_spaces(|os| {
        make(os, Kind::Thread, 5, 10);
        let mut objects: Vec<u64> = (10..15).map(|slot| object_in(os, slot)).collect();
        objects.push(THREAD_START);
        for object in objects {
            let thread = os.thread(object);
            assert_eq!(thread.state, State::Stopped);
            assert_eq!(thread.priority, 0);
            assert_eq!(thread.registers, ODD.registers.initial);
        }
        assert_eq!(os.current(), None);
        assert_eq!(os.schedule(), None);
    });
}

/// The same holds for a Thread in RAM that another Thread has used.
#[test]
fn a_new_thread_remembers_nothing_of_an_old_one() {
    check_spaces(|os| {
        let old = thread(os, 10, 7);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(old));
        os.save_registers(some_registers(99));
        os.charge(5);
        assert_eq!(os.revoke(own(ROOMY)), Ok(()));
        assert_eq!(os.current(), None);
        make(os, Kind::Thread, 1, 10);
        assert_eq!(object_in(os, 10), old);
        let new = os.thread(old);
        assert_eq!((new.state, new.priority), (State::Stopped, 0));
        assert_eq!(new.registers, ODD.registers.initial);
        let Some(ram) = os.ram() else { return };
        for byte in (offset::STATE..offset::REGISTERS).chain(offset::TURN..offset::END) {
            if byte % 8 == 0 {
                assert_eq!(ram.read(old + byte), 0, "byte {byte}");
            }
        }
    });
}

/// "prepares a Stopped Thread to run from the address `entry`, with `stack` in
/// `rsp` and `argument` in `rdi`. All other registers and flags become as at the
/// start of the first program". `RegisterFormat` says where they are.
#[test]
fn set_registers_replaces_all_registers() {
    check_spaces(|os| {
        let object = thread(os, 10, 1);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(object));
        os.save_registers(some_registers(3));
        assert_eq!(os.thread(object).registers, some_registers(3));
        assert_eq!(os.stop(10), Ok(()));
        // "Its registers stay as they are."
        assert_eq!(os.thread(object).registers, some_registers(3));

        // No register but the entry is checked.
        let set = os.set_registers(10, 0x1234, u64::MAX, 1 << 63);
        assert_eq!(set, Ok(()));
        let mut expected = ODD.registers.initial;
        expected[23] = 0x1234;
        expected[0] = u64::MAX;
        expected[3] = 1 << 63;
        assert_eq!(os.thread(object).registers, expected);
        assert_eq!(os.thread(object).state, State::Stopped);
    });
}

/// "`entry` is below `0x7fff_ffff_f000` (`InvalidAddress`), `thread` holds a
/// Thread (`EmptySlot`, `WrongKind`), it is Stopped (`NotStopped`)."
#[test]
fn set_registers_checks_in_order() {
    check_spaces(|os| {
        let runs = thread(os, 10, 2);
        thread(os, 11, 1);
        for slot in [10, 11] {
            assert_eq!(os.start(slot), Ok(()));
        }
        assert_eq!(os.schedule(), Some(runs));
        let mut fails = |thread, entry| os.set_registers(thread, entry, 0, 0).unwrap_err();
        for entry in [0x7fff_ffff_f000, 1 << 47, u64::MAX] {
            for slot in [128, 9, 1, 10] {
                assert_eq!(fails(slot, entry), Error::InvalidAddress);
            }
        }
        assert_eq!(fails(9, 0), Error::EmptySlot);
        assert_eq!(fails(SPACE, 0), Error::WrongKind);
        // Running, then Ready.
        assert_eq!(fails(10, 0), Error::NotStopped);
        assert_eq!(fails(11, 0), Error::NotStopped);
        // The highest entry that is allowed.
        let last = os.set_registers(THREAD, 0x7fff_ffff_efff, 0, 0);
        assert_eq!(last, Ok(()));
    });
}

/// threads.md, "Faults": "A stopped Thread can be given new registers and started
/// again."
#[test]
fn a_thread_can_continue_after_a_fault() {
    check_spaces(|os| {
        let object = thread(os, 10, 1);
        for entry in [0x1000, 0x5000] {
            assert_eq!(os.set_registers(10, entry, 0, 0), Ok(()));
            assert_eq!(os.start(10), Ok(()));
            assert_eq!(os.schedule(), Some(object));
            assert_eq!(os.thread(object).registers[23], entry);
            os.stop_current();
            assert_eq!(os.thread(object).state, State::Stopped);
            assert_eq!(os.current(), None);
            assert_eq!(os.schedule(), None);
        }
    });
}

/// "`start(thread)` makes a Stopped Thread Ready […]. For a Ready or Running
/// Thread, the call does nothing."
#[test]
fn start_changes_only_a_stopped_thread() {
    check_spaces(|os| {
        let (a, b) = (thread(os, 10, 5), thread(os, 11, 5));
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.start(11), Ok(()));
        assert_eq!(os.queue(5), [a, b]);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.queue(5), [a, b]);
        assert_eq!(os.schedule(), Some(a));
        os.charge(10);
        let left = os.thread(a).left;
        assert_eq!(left, Some(ODD.turn - 10));
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.current(), Some(a));
        assert_eq!(os.thread(a).left, left);
        assert_eq!(os.queue(5), [b]);
    });
}

/// "For `start` of a Stopped Thread also: its slot 1 holds a CapTable and its
/// slot 2 an AddressSpace (`NotConfigured`)." For others that is not checked, as
/// they are not started.
#[test]
fn start_checks_in_order() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        assert_eq!(os.start(9), Err(Error::EmptySlot));
        assert_eq!(os.start(1), Err(Error::WrongKind));
        assert_eq!(os.start(10), Err(Error::NotConfigured));
        assert_eq!(os.attach(10, 1, 1), Ok(()));
        assert_eq!(os.start(10), Err(Error::NotConfigured));
        assert_eq!(os.attach(10, 2, SPACE), Ok(()));
        assert_eq!(os.start(10), Ok(()));
        // Without a CapTable, a Ready Thread can still be "started".
        assert_eq!(os.finish(&revoke(own(1)), PLENTY), Ok(()));
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.stop(10), Ok(()));
        assert_eq!(os.start(10), Err(Error::NotConfigured));
    });
}

/// "`stop(thread)` makes a Thread Stopped." In every state.
#[test]
fn stop_works_in_every_state() {
    check_spaces(|os| {
        let objects = [thread(os, 10, 5), thread(os, 11, 5), thread(os, 12, 5)];
        for slot in 10..=12 {
            assert_eq!(os.start(slot), Ok(()));
        }
        assert_eq!(os.schedule(), Some(objects[0]));
        for _ in 0..2 {
            // Ready, then Stopped.
            assert_eq!(os.stop(11), Ok(()));
            assert_eq!(os.queue(5), [objects[2]]);
            assert_eq!(os.current(), Some(objects[0]));
        }
        // The current one. Nobody runs until the kernel chooses again.
        assert_eq!(os.stop(10), Ok(()));
        assert_eq!(os.current(), None);
        assert_eq!(os.schedule(), Some(objects[2]));
        assert_eq!(os.stop(9), Err(Error::EmptySlot));
        assert_eq!(os.stop(SMALL), Err(Error::WrongKind));
    });
}

/// The first, the middle and the last Thread of a queue, stopped and killed. "A
/// Thread in no queue has no links."
#[test]
fn a_thread_can_leave_its_queue_from_anywhere() {
    check_spaces(|os| {
        for kill in [false, true] {
            for leaves in some(0..3) {
                let objects = [thread(os, 10, 9), thread(os, 11, 9), thread(os, 12, 9)];
                for slot in 10..=12 {
                    assert_eq!(os.start(slot), Ok(()));
                }
                let slot = 10 + leaves;
                if kill {
                    assert_eq!(os.delete(own(slot)), Ok(()));
                } else {
                    assert_eq!(os.stop(slot), Ok(()));
                }
                let stay = objects.iter().zip(10..).filter(|(_, other)| *other != slot);
                let expected: Vec<u64> = stay.map(|(object, _)| *object).collect();
                assert_eq!(os.queue(9), expected);
                assert_eq!(os.check_all(), Ok(()));
                for object in expected {
                    assert_eq!(os.schedule(), Some(object));
                    os.stop_current();
                }
                assert_eq!(os.revoke(own(ROOMY)), Ok(()));
            }
        }
    });
}

/// objects.md: a Thread dies with its last capability, not before.
#[test]
fn a_thread_runs_until_its_last_capability_is_gone() {
    check_spaces(|os| {
        let object = thread(os, 10, 1);
        assert_eq!(os.copy(own(10), own(11), Rights::NONE, 0), Ok(()));
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(object));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.schedule(), Some(object));
        assert_eq!(os.delete(own(11)), Ok(()));
        // The design: it leaves "in the same step in which it leaves the
        // derivation tree".
        assert_eq!(os.current(), None);
        assert_eq!(os.dying(), [object]);
        assert_eq!(os.schedule(), None);
        os.charge(5);
        os.yield_now();
        os.stop_current();
        os.save_registers(some_registers(1));
        let _ = os.sweep(PLENTY);
        assert_eq!(os.dying(), []);
    });
}

/// A Ready Thread whose capability is revoked together with its Untyped, for any
/// number of steps.
#[test]
fn a_ready_thread_can_be_revoked() {
    check_spaces(|os| {
        for steps in some([1, 2, 3, PLENTY]) {
            let (a, b) = (thread(os, 10, 3), thread(os, 11, 4));
            for slot in [10, 11] {
                assert_eq!(os.start(slot), Ok(()));
            }
            assert_eq!(os.schedule(), Some(b));
            assert_eq!(os.queue(3), [a]);
            assert_eq!(os.finish(&revoke(own(ROOMY)), steps), Ok(()));
            assert_eq!(os.queue(3), []);
            assert_eq!(os.current(), None);
            assert_eq!(os.schedule(), None);
        }
    });
}

/// `retype` may empty dying children first, and one of them can hold the last
/// capability for the current Thread.
#[test]
fn a_retype_can_kill_the_current_thread() {
    check_spaces(|os| {
        let object = thread(os, 10, 0);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(object));
        let made = os.retype(own(SMALL), Kind::CapTable, 13, 1, own(11));
        assert_eq!(made, Ok(()));
        assert_eq!(object_in(os, 11), SMALL_START);
        assert_eq!(os.move_cap(own(10), inside(11, 1)), Ok(()));
        assert_eq!(os.delete(own(11)), Ok(()));
        assert_eq!(os.current(), Some(object));
        let made = os.retype(own(SMALL), Kind::Page, 0, 1, own(12));
        assert_eq!(made, Ok(()));
        assert_eq!(os.current(), None);
        assert_eq!(os.schedule(), None);
    });
}

/// The attached map is what the next Thread runs in.
#[test]
fn each_thread_has_its_own_top_table() {
    check_spaces(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        let spaces = [object_in(os, SPACE), object_in(os, 9)];
        let (a, b) = (thread(os, 10, 1), thread(os, 11, 1));
        assert_eq!(os.attach(11, 2, 9), Ok(()));
        for slot in [10, 11] {
            assert_eq!(os.start(slot), Ok(()));
        }
        assert_eq!(os.top_table(), None);
        for (thread, space) in [(a, spaces[0]), (b, spaces[1]), (a, spaces[0])] {
            assert_eq!(os.schedule(), Some(thread));
            assert_eq!(os.top_table(), Some(space));
            os.yield_now();
        }
    });
}

/// `boot_start` "gives a Thread this priority and starts it".
#[test]
fn boot_starts_the_first_program() {
    check_spaces(|os| {
        // The spec does not list these errors. They follow from `start`.
        assert_eq!(os.boot_start(9, 1), Err(Error::EmptySlot));
        assert_eq!(os.boot_start(1, 1), Err(Error::WrongKind));
        assert_eq!(os.boot_start(THREAD, 63), Err(Error::NotConfigured));
        for (index, source) in [(1, 1), (2, SPACE)] {
            assert_eq!(os.attach(THREAD, index, source), Ok(()));
        }
        assert_eq!(os.set_registers(THREAD, 0x1000, 0x2ff8, 0x2000), Ok(()));
        assert_eq!(os.boot_start(THREAD, 63), Ok(()));
        let started = os.thread(THREAD_START);
        assert_eq!((started.state, started.priority), (State::Ready, 63));
        assert_eq!(started.left, Some(ODD.turn));
        assert_eq!(os.schedule(), Some(THREAD_START));
        assert_eq!(os.top_table(), Some(object_in(os, SPACE)));
        assert_eq!(os.thread(THREAD_START).registers[23], 0x1000);
    });
}

/// objects.md: the RAM of the boot Thread comes from no Untyped, so it is lost,
/// and nothing else is.
#[test]
fn the_boot_thread_can_die() {
    check_spaces(|os| {
        for (index, source) in [(1, 1), (2, SPACE)] {
            assert_eq!(os.attach(THREAD, index, source), Ok(()));
        }
        assert_eq!(os.boot_start(THREAD, 63), Ok(()));
        assert_eq!(os.schedule(), Some(THREAD_START));
        assert_eq!(os.delete(own(THREAD)), Ok(()));
        assert_eq!(os.schedule(), None);
        let _ = os.sweep(PLENTY);
        assert_eq!(os.dying(), []);
        for untyped in [SMALL, LARGE, ROOMY] {
            assert_eq!(os.retype(own(untyped), Kind::Page, 0, 2, own(20)), Ok(()));
            assert_eq!(os.revoke(own(untyped)), Ok(()));
        }
    });
}

/// Helps the tests of turns to name Threads.
pub(super) fn started(os: &mut Os, slot: u64, priority: u64) -> u64 {
    let object = thread(os, slot, priority);
    assert_eq!(os.start(slot), Ok(()));
    object
}
