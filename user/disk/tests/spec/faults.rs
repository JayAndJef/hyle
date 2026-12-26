//! What goes wrong with a request, and what happens at the next one.

use super::computer::{Event, MS};
use super::device::{Fault, Kind, NEVER};
use super::*;

/// Everything that can go wrong with one request.
const FAULTS: [Fault; 26] = [
    Fault::Takes(NEVER),
    Fault::Takes(5_500 * MS),
    Fault::Status(1),
    Fault::Status(2),
    Fault::Status(3),
    Fault::Status(255),
    Fault::Twice,
    Fault::Again(MS),
    Fault::Again(SECOND),
    Fault::Number(1),
    Fault::Number(0xffff),
    Fault::Number(1 << 16),
    Fault::Number(u32::MAX),
    Fault::Length(1),
    Fault::Length(-1),
    Fault::Length(1 << 31),
    Fault::Length(-(1 << 31)),
    Fault::Half,
    Fault::Jump(1),
    Fault::Jump(255),
    Fault::Jump(0xfffe),
    Fault::Jump(0xffff),
    Fault::Quiet,
    Fault::Breaks,
    Fault::Forgets,
    Fault::Vanishes,
];

/// Faults after which the request has not worked, whatever the disk claims.
fn must_fail(fault: Fault, kind: Kind) -> bool {
    match fault {
        Fault::Takes(_)
        | Fault::Status(_)
        | Fault::Number(_)
        | Fault::Breaks
        | Fault::Forgets
        | Fault::Vanishes => true,
        // The rest of the buffer has other bytes.
        Fault::Half => kind == Kind::Read,
        // More than the disk was allowed to write.
        Fault::Length(more) => more > 0,
        // The count is lower than before, or as before.
        Fault::Jump(count) => count >= 0xfffe,
        _ => false,
    }
}

#[test]
fn a_read_that_goes_wrong() {
    for fault in FAULTS {
        let mut world = World::new(Device::new(20));
        assert_eq!(world.read(0, 1), success([]));
        world.state().device.faults.push_back(fault);
        world.fill(&[0x55; BUFFER_SIZE]);
        let answer = world.read(2, 5);
        assert!(world.took <= 11 * SECOND, "{fault:?}: {}", world.took);
        if answer == success([]) {
            assert!(!must_fail(fault, Kind::Read), "{fault:?}");
            assert_eq!(world.bytes(5 * BLOCK), world.contents(2, 5), "{fault:?}");
        } else {
            assert_eq!(answer, failure(DISK_FAILED), "{fault:?}");
        }
        check_next(&mut world, fault);
    }
}

#[test]
fn a_write_that_goes_wrong() {
    for fault in FAULTS {
        let mut world = World::new(Device::new(20));
        let old = world.contents(0, 20);
        let new = pattern(5, 9);
        world.state().device.faults.push_back(fault);
        let answer = world.write(2, &new);
        assert!(world.took <= 11 * SECOND, "{fault:?}: {}", world.took);
        if answer == success([]) {
            assert!(!must_fail(fault, Kind::Write), "{fault:?}");
            assert_eq!(world.contents(2, 5), new, "{fault:?}");
        } else {
            assert_eq!(answer, failure(DISK_FAILED), "{fault:?}");
        }
        // Whatever has happened, no other block has changed.
        let all = world.contents(0, 20);
        assert_eq!(all[..2 * BLOCK], old[..2 * BLOCK]);
        assert_eq!(all[7 * BLOCK..], old[7 * BLOCK..]);
        if answer != success([]) {
            // The next `flush` tells of it once more.
            assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
        }
        check_next(&mut world, fault);
    }
}

#[test]
fn a_flush_that_goes_wrong() {
    for fault in FAULTS {
        let mut world = World::new(Device::new(20));
        let new = pattern(1, 9);
        assert_eq!(world.write(2, &new), success([]));
        world.state().device.faults.push_back(fault);
        let answer = world.ask(FILES, FLUSH, []);
        assert!(world.took <= 11 * SECOND, "{fault:?}: {}", world.took);
        if answer == success([]) {
            assert!(!must_fail(fault, Kind::Flush), "{fault:?}");
            let stored = world.state().device.stored.clone();
            assert_eq!(stored[2 * BLOCK..3 * BLOCK], new, "{fault:?}");
        } else {
            assert_eq!(answer, failure(DISK_FAILED), "{fault:?}");
        }
        check_next(&mut world, fault);
    }
}

/// Checks that the disk works at the next request, unless it is not there any more.
#[track_caller]
fn check_next(world: &mut World, fault: Fault) {
    if fault == Fault::Vanishes {
        for _ in 0..3 {
            assert_eq!(world.read(0, 1), failure(DISK_FAILED));
            assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
            assert!(world.took <= 11 * SECOND);
        }
        return;
    }
    let answer = world.read(1, 3);
    // Only a second message about the request before can still confuse the server.
    if matches!(fault, Fault::Again(_)) && answer != success([]) {
        assert_eq!(answer, failure(DISK_FAILED));
        world.check_works();
        return;
    }
    assert_eq!(answer, success([]), "after {fault:?}");
    assert_eq!(world.bytes(3 * BLOCK), world.contents(1, 3));
    world.check_works();
}

/// The disk says again that the first request is finished, while it works on the second one. The
/// server must not take this for the answer to the second one.
#[test]
fn an_old_answer_to_a_new_request() {
    for later in [MS, 500 * MS, 1_500 * MS] {
        let mut world = World::new(Device::new(20));
        let faults = [Fault::Again(later), Fault::Takes(SECOND)];
        world.state().device.faults.extend(faults);
        assert_eq!(world.read(0, 1), success([]));
        world.pass(later / 2);
        let answer = world.read(5, 1);
        if answer == success([]) {
            assert_eq!(world.bytes(BLOCK), world.contents(5, 1));
        } else {
            assert_eq!(answer, failure(DISK_FAILED));
        }
        world.pass(2 * SECOND);
        let _ = world.read(6, 1);
        world.check_works();
    }
}

/// The disk is still at work when the time is over. It can write to the old memory until its
/// reset is finished, and the disk on paper does that.
#[test]
fn a_late_answer_during_the_reset() {
    for kind in [READ, WRITE] {
        // It arrives before the reset has ended, or would arrive later.
        for time in [5_020 * MS, 5_500 * MS, 6_900 * MS, 7_500 * MS] {
            let mut world = World::new(Device::new(20));
            assert_eq!(world.ask(FILES, SIZE, []), success([20, 1]));
            world.state().device.reset_time = 2 * SECOND;
            world.state().device.faults.push_back(Fault::Takes(time));
            world.fill(&pattern(16, 1));
            assert_eq!(world.run(FILES, kind, [2, 16]), failure(DISK_FAILED));
            assert!(world.took >= 5 * SECOND);
            // The next request uses other blocks, so that any old byte shows.
            world.fill(&[0; BUFFER_SIZE]);
            assert_eq!(world.read(0, 2), success([]), "{time}");
            assert_eq!(world.bytes(2 * BLOCK), world.contents(0, 2));
            let new = pattern(16, 2);
            assert_eq!(world.write(3, &new), success([]));
            world.pass(10 * SECOND);
            assert_eq!(world.contents(3, 16), new);
        }
    }
}

#[test]
fn a_reset_after_a_failure_that_does_not_end() {
    let mut world = World::new(Device::new(20));
    assert_eq!(world.ask(FILES, SIZE, []), success([20, 1]));
    world.state().device.reset_time = NEVER;
    world.state().device.faults.push_back(Fault::Takes(NEVER));
    let start = world.state().now;
    assert_eq!(world.read(0, 1), failure(DISK_FAILED));
    assert!((5 * SECOND..11 * SECOND).contains(&world.took));
    assert_eq!(world.read(0, 1), failure(DISK_FAILED));
    assert!(world.state().now - start < 16 * SECOND);
    // From now on, every request fails, also if the disk would work again.
    let mut state = world.state();
    state.device = Device::new(20);
    state.device.is_on = true;
    drop(state);
    for _ in 0..3 {
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
        assert_eq!(world.write(0, &pattern(1, 0)), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
        assert!(world.took <= 6 * SECOND);
        // The others work as before.
        assert_eq!(world.read(0, 0), wrong(2));
        assert_eq!(world.ask(FILES, DESCRIBE, []), success([13, 2]));
        assert_eq!(world.ask(FILES, BUFFER, []).0, 0);
    }
    assert_eq!(world.state().device.requests, []);
}

/// The root program gives a driver 64 ranges at most, and never takes one back. So the server
/// must use its memory again.
#[test]
fn many_failures_use_no_more_memory() {
    let mut world = World::new(Device::new(20));
    for number in 0..150 {
        let fault = match number % 3 {
            0 => Fault::Takes(NEVER),
            1 => Fault::Breaks,
            _ => Fault::Status(1),
        };
        world.state().device.faults.push_back(fault);
        assert_eq!(world.read(0, 16), failure(DISK_FAILED), "{number}");
        assert_eq!(world.read(1, 1), success([]), "{number}");
        assert_eq!(world.bytes(BLOCK), world.contents(1, 1));
    }
}

#[test]
fn several_failures_in_a_row() {
    let mut world = World::new(Device::new(20));
    let faults = [
        Fault::Status(1),
        Fault::Breaks,
        Fault::Takes(NEVER),
        Fault::Forgets,
        Fault::Number(7),
    ];
    world.state().device.faults.extend(faults);
    for fault in faults {
        assert_eq!(world.read(0, 4), failure(DISK_FAILED), "{fault:?}");
    }
    world.check_works();
}

/// "The same goes for a virtio disk that has another size after a reset."
#[test]
fn another_size_after_a_reset() {
    let mut world = World::new(Device::new(20));
    assert_eq!(world.read(19, 1), success([]));
    world.state().device.faults.push_back(Fault::Forgets);
    assert_eq!(world.read(19, 1), failure(DISK_FAILED));
    for capacity in [10 * 8, 20 * 8] {
        world.state().device.capacity = capacity;
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
        assert_eq!(world.write(0, &pattern(1, 0)), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, DESCRIBE, []), success([13, 2]));
        assert_eq!(world.ask(FILES, BUFFER, []).0, 0);
    }
}

#[test]
fn a_disk_that_breaks_between_two_requests() {
    for fault in [Fault::Forgets, Fault::Breaks, Fault::Vanishes] {
        let mut world = World::new(Device::new(20));
        // The fault comes from a request of which nobody knows. The server sees only its effect.
        assert_eq!(world.read(0, 1), success([]));
        world.state().device.go_wrong(fault);
        world.pass(SECOND);
        let answer = world.read(3, 2);
        if answer == success([]) {
            assert_eq!(world.bytes(2 * BLOCK), world.contents(3, 2));
        } else {
            assert_eq!(answer, failure(DISK_FAILED), "{fault:?}");
        }
        check_next(&mut world, fault);
    }
}

#[test]
fn the_client_ends_while_the_disk_does_not_answer() {
    let mut world = World::new(Device::new(20));
    world.state().device.faults.push_back(Fault::Takes(NEVER));
    world.fill(&pattern(16, 3));
    world.computer.plan(SECOND, Event::End(FILES));
    let _ = world.run(FILES, WRITE, [0, 16]);
    world.open_buffer(10);
    assert_eq!(world.run(10, READ, [0, 16]), success([]));
    assert_eq!(world.bytes(BUFFER_SIZE), world.contents(0, 16));
}

#[test]
fn a_reset_between_write_and_flush() {
    let mut world = World::new(Device::new(20));
    world.state().device.loses_cache = true;
    let new = pattern(1, 9);
    let lose = |world: &mut World| {
        world.state().device.faults.push_back(Fault::Takes(NEVER));
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
    };
    assert_eq!(world.write(5, &new), success([]));
    lose(&mut world);
    // The client must not believe that the block is stored.
    assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
    assert_ne!(world.contents(5, 1), new);
    // It hears that once.
    assert_eq!(world.write(5, &new), success([]));
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.stored[5 * BLOCK..][..BLOCK], new);
    // Nothing was written since then.
    lose(&mut world);
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.contents(5, 1), new);
}

#[test]
fn the_client_changes_the_buffer_during_nothing() {
    // The client can write to its buffer only between requests here. What counts is what is
    // there when the request begins.
    let mut world = World::new(Device::new(4));
    let (one, two) = (pattern(1, 1), pattern(1, 2));
    assert_eq!(world.write(0, &one), success([]));
    world.fill(&two);
    assert_eq!(world.contents(0, 1), one);
    assert_eq!(world.write(1, &two), success([]));
    assert_eq!(world.contents(0, 2), [one, two].concat());
}
