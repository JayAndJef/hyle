//! Resetting an Untyped. See `docs/spec/objects.md`, "Untyped", and
//! `docs/design/capabilities.md`, "Stopping halfway".

use abi::Error;
use kcore::ops::Progress;

use super::{object, small_table};
use crate::common::model::{Kind, PAGE};
use crate::common::{
    DEVICE, LARGE, LARGE_START, PLENTY, SMALL, SMALL_START, at, check, inside, own, retype, some,
};

/// "A reset clears the RAM up to `used`, in steps of at most 4,096 bytes,
/// starting from the end. After each step it lowers `used`."
#[test]
fn a_reset_lowers_used_by_at_most_one_page_per_step() {
    check(|os| {
        let call = retype(own(LARGE), Kind::Page, 0, 1, own(10));
        let mut used = 32768;
        let mut runs = 0;
        while os.run(&call, 1) == Ok(Progress::Unfinished) {
            let now = os.cap(at(LARGE)).used;
            assert!(now < used && used - now <= PAGE);
            used = now;
            runs += 1;
        }
        assert!(used == 0 && runs >= 8);
        assert_eq!(os.cap(at(10)).address, LARGE_START);
    });
}

/// The design: "If it had to empty a container or clear RAM, it returns
/// `Unfinished`, even if budget is left."
#[test]
fn a_run_that_clears_ram_makes_no_objects() {
    check(|os| {
        let call = retype(own(SMALL), Kind::Page, 0, 1, own(10));
        assert_eq!(os.run(&call, PLENTY), Ok(Progress::Unfinished));
        assert_eq!(os.cap(at(SMALL)).used, 0);
        assert!(os.is_empty(10));
        assert_eq!(os.run(&call, 1), Ok(Progress::Done));
    });
}

/// "it can stop halfway and continue later": whatever the number of steps before
/// each interrupt, the end is the same.
#[test]
fn an_interrupted_reset_ends_in_the_same_state() {
    check(|os| {
        let call = retype(own(LARGE), Kind::Page, 0, 8, own(10));
        assert_eq!(os.finish(&call, PLENTY), Ok(()));
        let expected = os.picture();
        // The eight Pages take 8 steps to clear, or a few more.
        for steps in some(1..=10) {
            for then in some([1, PLENTY]) {
                for page in some(10..18) {
                    assert_eq!(os.write_page(own(page), 0, &[7; 4096]), Ok(()));
                }
                assert_eq!(os.revoke(own(LARGE)), Ok(()));
                assert!(os.run(&call, steps).is_ok());
                if os.is_empty(10) {
                    assert_eq!(os.finish(&call, then), Ok(()));
                }
                assert_eq!(os.picture(), expected, "stopped after {steps}");
                os.compare_pages();
            }
        }
    });
}

/// "A reset that was started is always completed before new objects are placed."
/// The second call would fit in the part that is already clear.
#[test]
fn a_started_reset_is_completed_first() {
    check(|os| {
        let large = retype(own(LARGE), Kind::Page, 0, 8, own(10));
        assert_eq!(os.run(&large, 2), Ok(Progress::Unfinished));
        assert!(os.cap(at(LARGE)).used > 0);
        let small = retype(own(LARGE), Kind::Endpoint, 0, 1, own(20));
        assert_eq!(os.run(&small, 1), Ok(Progress::Unfinished));
        assert!(os.is_empty(20));
        assert_eq!(os.finish(&small, 1), Ok(()));
        assert_eq!(os.cap(at(20)).address, LARGE_START);
        // The first call now finds a child in its way.
        assert_eq!(os.finish(&large, 1), Err(Error::NotEnoughRam));
    });
}

/// Rule 2 and objects.md: "`used` goes back to 0 only by a reset. This happens
/// during a retype." Neither a revoke nor a sweep lowers it.
#[test]
fn only_a_retype_resets() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 2, own(10)), Ok(()));
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.delete(own(11)), Ok(()));
        assert_eq!(os.cap(at(SMALL)).used, 8192);
        assert_eq!(os.revoke(own(SMALL)), Ok(()));
        assert_eq!(os.sweep(PLENTY), Progress::Done);
        assert_eq!(os.cap(at(SMALL)).used, 8192);
    });
}

/// "The kernel never reads, writes or clears device memory, so resetting it only
/// sets `used` to 0." The device memory here is 128 TiB outside of RAM, so the
/// core would stop at once if it touched it.
#[test]
fn device_memory_is_reset_without_clearing() {
    check(|os| {
        for _ in 0..2 {
            let made = os.retype(own(DEVICE), Kind::Page, 0, 4, own(10));
            assert_eq!(made, Ok(()));
            assert_eq!(os.cap(at(DEVICE)).used, 16384);
            assert_eq!(os.revoke(own(DEVICE)), Ok(()));
        }
        // One step for each 4 KiB would need more than 30 billion of them.
        let call = retype(own(crate::common::HUGE), Kind::Page, 0, 1, own(10));
        let first = os.run(&call, 1);
        if first == Ok(Progress::Unfinished) {
            assert_eq!(os.run(&call, 1), Ok(Progress::Done));
        }
        assert!(!os.is_empty(10));
    });
}

/// "Who empties a dying container": a dying table counts as a child, "and that
/// Untyped cannot be reset". An object that fits goes after it.
#[test]
fn an_untyped_with_a_dying_child_is_not_reset() {
    check(|os| {
        small_table(os, 10);
        assert_eq!(os.delete(own(10)), Ok(()));
        assert_eq!(os.dying(), [SMALL_START]);
        object(os, Kind::Endpoint, 11);
        assert_eq!(os.cap(at(11)).address, SMALL_START + 512);
        assert_eq!(os.children(at(SMALL)), [SMALL_START, at(11)]);
        assert_eq!(os.dying(), [SMALL_START]);
    });
}

/// The table in syscalls.md, last row: "The kernel empties dying children, from
/// the first child on … If none is left, it continues as in the first row."
#[test]
fn a_retype_that_needs_room_empties_dying_children() {
    check(|os| {
        for steps in some(1..=30) {
            small_table(os, 10);
            assert_eq!(os.retype(own(SMALL), Kind::Thread, 0, 1, own(11)), Ok(()));
            object(os, Kind::Endpoint, 12);
            // The table holds the last capability for the Endpoint.
            assert_eq!(os.move_cap(own(12), inside(10, 3)), Ok(()));
            assert_eq!(os.delete(own(11)), Ok(()));
            assert_eq!(os.delete(own(10)), Ok(()));
            // Emptying the table also takes the Endpoint out of the way.
            let call = retype(own(SMALL), Kind::Page, 0, 2, own(13));
            assert_eq!(os.finish(&call, steps), Ok(()));
            assert_eq!(os.dying(), []);
            assert_eq!(os.cap(at(13)).address, SMALL_START);
            assert_eq!(os.revoke(own(SMALL)), Ok(()));
        }
    });
}

/// The same row: "… until it meets a live one. … Otherwise check 5 fails." And:
/// "A call that fails later may have emptied some dying children."
#[test]
fn a_retype_stops_emptying_at_the_first_live_child() {
    check(|os| {
        assert_eq!(os.retype(own(SMALL), Kind::Thread, 0, 2, own(10)), Ok(()));
        object(os, Kind::Endpoint, 12);
        object(os, Kind::Thread, 13);
        for thread in [10, 11, 13] {
            assert_eq!(os.delete(own(thread)), Ok(()));
        }
        let made = os.retype(own(SMALL), Kind::Page, 0, 1, own(20));
        assert_eq!(made, Err(Error::NotEnoughRam));
        // The Threads before the Endpoint are gone, the one after it is not.
        let last = SMALL_START + 0x1800;
        assert_eq!(os.children(at(SMALL)), [at(12), last]);
        assert_eq!(os.dying(), [last]);
    });
}

/// "If the objects are too large for the whole Untyped, check 5 fails at once."
/// So the dying child is left alone.
#[test]
fn objects_that_can_never_fit_empty_nothing() {
    check(|os| {
        small_table(os, 10);
        assert_eq!(os.delete(own(10)), Ok(()));
        let call = retype(own(SMALL), Kind::Page, 0, 3, own(11));
        assert_eq!(os.run(&call, PLENTY), Err(Error::NotEnoughRam));
        assert_eq!(os.dying(), [SMALL_START]);
    });
}
