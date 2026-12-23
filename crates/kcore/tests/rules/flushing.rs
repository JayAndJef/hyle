//! When old translations must go, and what waits for that. See "Old translations"
//! in `docs/design/threads.md`, and rule 22 in `docs/spec/invariants.md`.
//!
//! The harness compares `take_flush` with the model whenever a test calls it, and
//! marks all entries as used that the processor may still remember.

use kcore::cap::Rights;
use kcore::ops::Progress;

use super::{ADDRESS, READ, make, map_three_tables};
use crate::common::model::Kind;
use crate::common::{
    LARGE, Os, PLENTY, ROOMY, SMALL, SPACE, THREAD, at, check_spaces, own, retype, revoke, some,
};

/// Makes and maps three tables in the slots 10 to 12 and a Page from the small
/// Untyped in slot 13.
fn mapped_page(os: &mut Os) {
    make(os, Kind::PageTable, 3, 10);
    map_three_tables(os, 10, SPACE, ADDRESS);
    let made = os.retype(own(SMALL), Kind::Page, 0, 1, own(13));
    assert_eq!(made, Ok(()));
    assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
}

/// "Filling an empty entry needs nothing, because the processor does not remember
/// that an entry was empty."
#[test]
fn mapping_needs_no_flush() {
    check_spaces(|os| {
        mapped_page(os);
        assert!(!os.take_flush());
        assert_eq!(os.copy(own(13), own(14), Rights::ALL, 0), Ok(()));
        assert_eq!(os.move_cap(own(13), own(15)), Ok(()));
        assert_eq!(os.move_cap(own(11), own(16)), Ok(()));
        // The copy was never mapped, and slot 17 holds nothing.
        assert_eq!(os.unmap(14), Ok(()));
        assert_eq!(os.delete(own(14)), Ok(()));
        assert_eq!(os.delete(own(17)), Ok(()));
        assert!(!os.take_flush());
    });
}

/// "`kcore` sets a flag whenever it clears an entry, or finishes an AddressSpace",
/// and `take_flush` "forgets it".
#[test]
fn whatever_clears_an_entry_needs_a_flush() {
    check_spaces(|os| {
        let ends: [&dyn Fn(&mut Os); 8] = [
            &|os| assert_eq!(os.unmap(13), Ok(())),
            &|os| assert_eq!(os.delete(own(13)), Ok(())),
            &|os| assert_eq!(os.unmap(12), Ok(())),
            &|os| assert_eq!(os.delete(own(10)), Ok(())),
            &|os| assert_eq!(os.run(&revoke(own(SMALL)), PLENTY), Ok(Progress::Done)),
            &|os| {
                let _ = os.run(&revoke(own(ROOMY)), PLENTY);
            },
            // An empty space, which a Thread may have used.
            &|os| {
                make(os, Kind::AddressSpace, 1, 20);
                assert!(!os.take_flush());
                assert_eq!(os.delete(own(20)), Ok(()));
            },
            &|os| assert_eq!(os.delete(own(SPACE)), Ok(())),
        ];
        for end in ends {
            mapped_page(os);
            assert!(!os.take_flush());
            end(os);
            assert!(os.take_flush());
            assert!(!os.take_flush());
            for untyped in [SMALL, ROOMY] {
                assert_eq!(os.revoke(own(untyped)), Ok(()));
            }
        }
    });
}

/// A flag stays set until the kernel asks, whatever else happens.
#[test]
fn the_flag_stays_until_it_is_taken() {
    check_spaces(|os| {
        mapped_page(os);
        assert_eq!(os.unmap(13), Ok(()));
        assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
        os.yield_now();
        assert_eq!(os.schedule(), None);
        make(os, Kind::Endpoint, 1, 20);
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert!(os.take_flush());
    });
}

/// "So a run of `retype` does not clear RAM while the flag is set. It ends with
/// `Unfinished`". However many steps it has, and however often it runs.
#[test]
fn a_retype_does_not_clear_ram_before_the_flush() {
    check_spaces(|os| {
        mapped_page(os);
        let wrote = os.write_page(own(13), 0, &[0xaa; 4096]);
        assert_eq!(wrote, Ok(()));
        assert_eq!(os.delete(own(13)), Ok(()));
        let again = retype(own(SMALL), Kind::Page, 0, 2, own(20));
        for steps in some([1, PLENTY, 1]) {
            assert_eq!(os.run(&again, steps), Ok(Progress::Unfinished));
            assert!(os.is_empty(20));
            // The core marks the first 64 bytes of a dead object, and under Miri all
            // of them, so that nobody may read them.
            if let Some(ram) = os.ram()
                && !cfg!(miri)
            {
                let words = (64..4096).step_by(8);
                let start = crate::common::SMALL_START;
                assert!({ words }.all(|byte| ram.read(start + byte) == 0xaaaa_aaaa_aaaa_aaaa));
            }
        }
        assert!(os.take_flush());
        assert_eq!(os.finish(&again, 1), Ok(()));
        for slot in [20, 21] {
            let mut bytes = [1; 4096];
            assert_eq!(os.read_page(own(slot), 0, &mut bytes), Ok(()));
            assert_eq!(bytes, [0; 4096]);
        }
    });
}

/// A `retype` that has nothing to clear need not wait.
#[test]
fn a_retype_of_clear_ram_does_not_wait() {
    check_spaces(|os| {
        mapped_page(os);
        assert_eq!(os.unmap(13), Ok(()));
        let page = retype(own(SMALL), Kind::Page, 0, 1, own(20));
        assert_eq!(os.run(&page, PLENTY), Ok(Progress::Done));
        // The large Untyped has never been used, but boot left rubbish in it.
        let first = retype(own(LARGE), Kind::Page, 0, 1, own(21));
        assert_eq!(os.run(&first, PLENTY), Ok(Progress::Unfinished));
        assert!(os.take_flush());
        assert_eq!(os.finish(&first, PLENTY), Ok(()));
    });
}

/// `retype` can also set the flag itself, by emptying dying children. Then it
/// stops before it clears the RAM.
#[test]
fn a_retype_waits_for_what_it_unmapped_itself() {
    check_spaces(|os| {
        make(os, Kind::PageTable, 3, 10);
        map_three_tables(os, 10, SPACE, ADDRESS);
        let table = os.retype(own(SMALL), Kind::CapTable, 13, 1, own(14));
        assert_eq!(table, Ok(()));
        let page = os.retype(own(LARGE), Kind::Page, 0, 1, own(13));
        assert_eq!(page, Ok(()));
        assert_eq!(os.map_page(13, SPACE, ADDRESS, READ), Ok(()));
        let hidden = crate::common::inside(14, 100);
        assert_eq!(os.move_cap(own(13), hidden), Ok(()));
        assert_eq!(os.delete(own(14)), Ok(()));
        assert!(!os.take_flush());
        let again = retype(own(SMALL), Kind::Page, 0, 1, own(20));
        assert_eq!(os.run(&again, PLENTY), Ok(Progress::Unfinished));
        assert_eq!(os.dying(), []);
        assert!(os.take_flush());
        assert_eq!(os.finish(&again, PLENTY), Ok(()));
    });
}

/// "`revoke`, `retype` and `sweep` then use up 32 more steps of the `Budget`, or
/// what is left of it", so one run with 33 steps empties one full table at most,
/// and a run of one step still gets further.
///
/// AMBIGUOUS: whether a table without entries also costs 32 steps is not said.
/// These have one entry each.
#[test]
fn emptying_a_table_uses_up_steps() {
    check_spaces(|os| {
        for (steps, most) in some([(33, 1), (1, 1), (32, 1), (66, 2), (PLENTY, 8)]) {
            make(os, Kind::AddressSpace, 1, 9);
            make(os, Kind::PageTable, 6, 10);
            // Two tables of level 3, each with one of level 2, and those with one
            // of level 1.
            for address in [ADDRESS, ADDRESS << 1] {
                let first = if address == ADDRESS { 10 } else { 13 };
                map_three_tables(os, first, 9, address);
            }
            // The slots 12 and 15 are empty tables, so give them a Page each.
            make(os, Kind::Page, 2, 16);
            assert_eq!(os.map_page(16, 9, ADDRESS, READ), Ok(()));
            assert_eq!(os.map_page(17, 9, ADDRESS << 1, READ), Ok(()));

            let count = |os: &mut Os| (9..=15).filter(|slot| !os.is_empty(*slot)).count();
            let mut before = count(os);
            assert_eq!(before, 7);
            for _ in 0..1000 {
                let done = os.run(&revoke(own(ROOMY)), steps) == Ok(Progress::Done);
                let now = count(os);
                assert!(before - now <= most, "{steps} steps for {}", before - now);
                before = now;
                os.take_flush();
                if done {
                    break;
                }
            }
            assert_eq!(before, 0);
        }
    });
}

/// The top table of the current Thread can die, and its RAM is not used before
/// the kernel has left it.
#[test]
fn the_loaded_address_space_keeps_its_ram_until_the_flush() {
    check_spaces(|os| {
        make(os, Kind::AddressSpace, 1, 9);
        for (index, source) in [(1, 1), (2, 9)] {
            assert_eq!(os.attach(THREAD, index, source), Ok(()));
        }
        assert_eq!(os.boot_start(THREAD, 1), Ok(()));
        assert!(os.schedule().is_some());
        let top = os.cap(at(9)).address;
        assert_eq!(os.top_table(), Some(top));
        assert_eq!(os.run(&revoke(own(ROOMY)), PLENTY), Ok(Progress::Done));
        assert_eq!(os.top_table(), None);
        let again = retype(own(ROOMY), Kind::Page, 0, 1, own(20));
        assert_eq!(os.run(&again, PLENTY), Ok(Progress::Unfinished));
        // The kernel's half still works.
        if let Some(ram) = os.ram() {
            let bits = crate::common::machine::ODD.tables;
            for (index, value) in bits.kernel {
                if value != 0 {
                    let entry = top + 8 * u64::try_from(index).unwrap();
                    assert_eq!(ram.read(entry) & !bits.set_by_processor, value);
                }
            }
        }
        assert!(os.take_flush());
        assert_eq!(os.finish(&again, PLENTY), Ok(()));
    });
}
