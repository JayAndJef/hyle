//! `attach`, and Threads that lose what they were given. See `docs/spec/syscalls.md`,
//! "attach", and `docs/spec/threads.md`, "Losing its CapTable or address space".

use abi::Error;
use kcore::cap::Rights;

use super::{ADDRESS, READ, make, map_three_tables, object_in, thread};
use crate::common::model::{Held, Kind, SLOT, State};
use crate::common::{
    Deed, LARGE, Os, PLENTY, SMALL, SPACE, THREAD, at, check_spaces, inside, of_thread, own,
    revoke, some,
};

/// Makes a CapTable with 15 slots from the large Untyped.
fn small_cap_table(os: &mut Os, slot: u64) {
    let made = os.retype(own(LARGE), Kind::CapTable, 10, 1, own(slot));
    assert_eq!(made, Ok(()));
}

/// "It puts a copy of `source` into slot `index` of the Thread. […] The copy is a
/// child of `source`".
#[test]
fn attach_puts_a_copy_into_the_thread() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        let object = object_in(os, 10);
        for (index, source) in [(1, 1), (2, SPACE)] {
            assert_eq!(os.attach(10, index, source), Ok(()));
            let slot = object + index * SLOT;
            let (copy, original) = (os.cap(slot), os.cap(at(source)));
            assert_eq!((copy.kind, copy.address), (original.kind, original.address));
            assert_eq!(os.children(at(source)), [slot]);
        }
        assert_eq!(os.held(object + 3 * SLOT), Held::Empty);
    });
}

/// "If that slot held something, it is deleted first."
#[test]
fn attach_replaces_what_was_there() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        make(os, Kind::AddressSpace, 2, 11);
        let slot = object_in(os, 10) + 2 * SLOT;
        for source in [11, 12, 12, 11] {
            assert_eq!(os.attach(10, 2, source), Ok(()));
            assert_eq!(os.cap(slot).address, object_in(os, source));
            let other = 23 - source;
            assert_eq!(os.children(at(source)), [slot]);
            assert_eq!(os.children(at(other)), []);
        }
        // The Thread holds the last capability for the space, with a map in it.
        make(os, Kind::PageTable, 3, 13);
        map_three_tables(os, 13, 11, ADDRESS);
        assert_eq!(os.delete(own(11)), Ok(()));
        assert!(os.cap(at(13)).mapped.is_some());
        assert_eq!(os.attach(10, 2, 12), Ok(()));
        assert_eq!(os.cap(at(13)).mapped, None);
        assert!(os.take_flush());
    });
}

/// `source` can lie in the table whose last capability `attach` replaces. That
/// table then dies, but its slots still count until it is emptied, and the copy
/// is the child of a capability in it.
#[test]
fn attach_can_replace_the_last_capability_for_the_table_of_its_source() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        small_cap_table(os, 11);
        small_cap_table(os, 12);
        let (old, new) = (object_in(os, 11), object_in(os, 12));
        assert_eq!(os.move_cap(own(12), inside(11, 5)), Ok(()));
        assert_eq!(os.attach(10, 1, 11), Ok(()));
        assert_eq!(os.delete(own(11)), Ok(()));
        let slot = object_in(os, 10) + SLOT;
        assert_eq!(os.cap(slot).address, old);

        // Only the Thread names the old table now, so go through it.
        let via = slot;
        let source = crate::common::model::Place::Table { via, index: 5 };
        let attached = os.act(&Deed::Attach {
            thread: own(10),
            index: 1,
            source,
        });
        assert_eq!(attached, Ok(()));
        assert_eq!(os.cap(slot).address, new);
        assert_eq!(os.dying(), [old]);
        assert_eq!(os.children(old + 5 * SLOT), [slot]);
        // When the old table is emptied, the copy lives on.
        let _ = os.sweep(PLENTY);
        assert_eq!(os.dying(), []);
        assert_eq!(os.cap(slot).address, new);
        assert_eq!(os.children(at(LARGE)), [slot]);
    });
}

/// "so revoking `source` takes it away again." And threads.md: "Without an
/// AddressSpace, its next instruction is a fault". The Thread keeps running until
/// then.
#[test]
fn a_running_thread_can_lose_what_it_has() {
    check_spaces(|os| {
        let runs = thread(os, 10, 1);
        assert_eq!(os.start(10), Ok(()));
        assert_eq!(os.schedule(), Some(runs));
        let top = object_in(os, SPACE);
        assert_eq!(os.top_table(), Some(top));
        for (index, source) in [(1, 1), (2, SPACE)] {
            assert_eq!(os.finish(&revoke(own(source)), PLENTY), Ok(()));
            assert_eq!(os.held(runs + index * SLOT), Held::Empty);
        }
        assert_eq!(os.top_table(), None);
        assert_eq!(os.schedule(), Some(runs));
        os.fault_untold();
        assert_eq!(os.schedule(), None);
        // It is not configured any more.
        assert_eq!(os.start(10), Err(Error::NotConfigured));
    });
}

/// "This works in every state of the Thread. If it is the caller, the change
/// applies when the call returns."
#[test]
fn attach_works_in_every_state() {
    check_spaces(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        let other = object_in(os, 9);
        let (runs, waits) = (thread(os, 10, 2), thread(os, 11, 1));
        thread(os, 12, 1);
        for slot in [10, 11] {
            assert_eq!(os.start(slot), Ok(()));
        }
        assert_eq!(os.schedule(), Some(runs));
        for slot in 10..=12 {
            let before = {
                let object = object_in(os, slot);
                os.thread(object)
            };
            assert_eq!(os.attach(slot, 2, 9), Ok(()));
            let object = object_in(os, slot);
            assert_eq!(os.thread(object), before);
        }
        assert_eq!(os.top_table(), Some(other));
        assert_eq!(os.current(), Some(runs));
        assert_eq!(os.queue(1), [waits]);
    });
}

/// The checks in their order.
#[test]
fn attach_checks_in_order() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        let mut fails = |thread, index, source| os.attach(thread, index, source).unwrap_err();
        // 1, before slots that are not found (128 does not exist).
        for index in [0, 4, u64::MAX] {
            assert_eq!(fails(128, index, 128), Error::InvalidSlot);
            assert_eq!(fails(9, index, 9), Error::InvalidSlot);
            assert_eq!(fails(10, index, 1), Error::InvalidSlot);
        }
        // 2 before 3.
        assert_eq!(fails(9, 1, SMALL), Error::EmptySlot);
        assert_eq!(fails(1, 1, 9), Error::WrongKind);
        assert_eq!(fails(SPACE, 2, 9), Error::WrongKind);
        // 3. Each index wants its own kind.
        for index in [1, 2, 3] {
            assert_eq!(fails(10, index, 9), Error::EmptySlot);
            assert_eq!(fails(10, index, THREAD), Error::WrongKind);
        }
        assert_eq!(fails(10, 1, SPACE), Error::WrongKind);
        assert_eq!(fails(10, 2, 1), Error::WrongKind);
        assert_eq!(fails(10, 3, 1), Error::WrongKind);
    });
}

/// A failed `attach` deletes nothing.
#[test]
fn a_failed_attach_keeps_the_old_capability() {
    check_spaces(|os| {
        let object = thread(os, 10, 0);
        assert_eq!(os.attach(10, 1, SPACE), Err(Error::WrongKind));
        assert_eq!(os.attach(10, 2, 9), Err(Error::EmptySlot));
        assert_eq!(os.cap(object + SLOT).kind, Kind::CapTable);
        assert_eq!(os.cap(object + 2 * SLOT).kind, Kind::AddressSpace);
    });
}

/// A Thread can hold the last capability for itself: its CapTable names it. Then
/// the table keeps the Thread alive and the Thread keeps the table alive, until
/// something else is attached.
#[test]
fn a_thread_can_replace_the_table_that_keeps_it_alive() {
    check_spaces(|os| {
        for steps in some([1, 2, PLENTY]) {
            let object = thread(os, 10, 0);
            small_cap_table(os, 11);
            assert_eq!(os.attach(10, 1, 11), Ok(()));
            assert_eq!(os.start(10), Ok(()));
            assert_eq!(os.schedule(), Some(object));
            assert_eq!(os.delete(own(11)), Ok(()));
            let via = os.find(of_thread(10, 1)).unwrap();
            let inner = crate::common::model::Place::Table { via, index: 3 };
            assert_eq!(os.move_cap(own(10), inner), Ok(()));
            assert_eq!(os.dying(), []);

            // It is found through its own slot 1.
            let attached = os.act(&Deed::Attach {
                thread: inner,
                index: 1,
                source: own(1),
            });
            assert_eq!(attached, Ok(()));
            assert_eq!(os.current(), Some(object));
            // Emptying the old table then ends the Thread.
            while os.oldest_dying().is_some() {
                let _ = os.sweep(steps);
                os.take_flush();
            }
            assert_eq!(os.current(), None);
            assert_eq!(os.schedule(), None);
            for untyped in [LARGE, crate::common::ROOMY] {
                assert_eq!(os.revoke(own(untyped)), Ok(()));
            }
        }
    });
}

/// Slots 1 and 2 of a dying Thread are emptied like others, and the last
/// capability for an AddressSpace there ends it.
#[test]
fn a_dying_thread_lets_go_of_its_address_space() {
    check_spaces(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        make(os, Kind::PageTable, 3, 11);
        map_three_tables(os, 11, 9, ADDRESS);
        make(os, Kind::Thread, 1, 10);
        assert_eq!(os.attach(10, 2, 9), Ok(()));
        assert_eq!(os.delete(own(9)), Ok(()));
        assert!(os.cap(at(11)).mapped.is_some());
        assert_eq!(os.delete(own(10)), Ok(()));
        assert!(os.cap(at(11)).mapped.is_some());
        let _ = os.sweep(PLENTY);
        assert_eq!(os.cap(at(11)).mapped, None);
        assert!(os.take_flush());
        assert_eq!(os.map_table(11, SPACE, ADDRESS), Err(Error::TableNotEmpty));
    });
}

/// objects.md: copying a capability for a Thread gives another program power over
/// it. Both name the same Thread.
#[test]
fn a_copy_of_a_thread_capability_controls_the_same_thread() {
    check_spaces(|os| {
        make(os, Kind::Thread, 1, 10);
        assert_eq!(os.copy(own(10), own(11), Rights::NONE, 0), Ok(()));
        assert_eq!(os.attach(11, 1, 1), Ok(()));
        assert_eq!(os.attach(10, 2, SPACE), Ok(()));
        assert_eq!(os.start(11), Ok(()));
        let object = object_in(os, 10);
        assert_eq!(os.thread(object).state, State::Ready);
        // Its slots can be read by the tests through either.
        for via in [10, 11] {
            let copied = os.copy(of_thread(via, 2), own(20), READ, 0);
            assert_eq!(copied, Ok(()));
            assert_eq!(os.delete(own(20)), Ok(()));
        }
    });
}
