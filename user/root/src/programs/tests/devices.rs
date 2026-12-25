//! `screen`, `give_memory` and `clock_rate`, and device memory in programs that end.
//!
//! What `map_device` answers has tests of its own at the memory server. Here, the permission
//! comes from the process server.

use std::boxed::Box;

use protocol::Argument;
use protocol::memory::{Access, DeviceAccess::Combine, DeviceAccess::Registers};

use super::*;

const SCREEN_AT: u64 = 0x8000_0000;

const PIECE: u64 = PIECE_PAGES * PAGE_SIZE;

/// The most Pages that one step can take back.
const STEP_PAGES: u64 = 256;

/// Sends `give_memory`. If it fails, nothing may change.
fn error_of(world: &mut World, program: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, 0x2_0023, words);
    let error = Error::decode(&answer);
    if error.is_some() {
        let after = (world.subject.notes(), world.seen());
        assert!(before == after, "it changes something");
    } else {
        assert_eq!(answer, Message::success([0; 4]));
    }
    error
}

/// Makes a program that may use these ranges, and starts it.
fn driver(world: &mut World, limit: u64, ranges: &[(u64, u64)]) -> u64 {
    let driver = world.child_with(1, limit);
    for (address, pages) in ranges {
        world.ok(1, give_memory(driver, *address, *pages));
    }
    world.ok(1, begin(driver));
    driver
}

/// Asks for these Pages at any address, and returns it.
fn map(world: &mut World, program: u64, physical: u64, pages: u64) -> Result<u64, Error> {
    let answer = world.memory(program, map_device(physical, pages, Registers, 0));
    answer.map(|[address, ..]| address)
}

/// How many Pages of devices a program can use.
fn mapped(world: &World, program: u64) -> u64 {
    let pages = world.seen().devices.get(&program).map_or(0, Vec::len);
    u64::try_from(pages).unwrap()
}

#[test]
fn the_example_of_screen() {
    let mut world = World::new();
    let expected = [
        0x8000_0000,
        0x0000_0320_0000_0500,
        0x0000_0020_0000_1400,
        0x0000_0800_0808_0810,
    ];
    let answer = world.send(1, 0x2_0022, [0; 4]);
    assert_eq!(answer, Message::success(expected));
    let screen = Some(SCREEN);
    assert_eq!(world.ok(1, Request::Screen), Answer::Screen { screen });
}

#[test]
fn without_a_screen_all_words_are_0() {
    let mut world = World::on(Computer {
        screen: None,
        ..COMPUTER
    });
    let answer = world.send(1, 0x2_0022, [0; 4]);
    assert_eq!(answer, Message::success([0; 4]));
}

#[test]
fn only_init_can_ask_for_the_screen() {
    let mut world = World::new();
    let child = world.child(1);
    // Neither the memory of the screen nor the permission to look helps.
    world.ok(1, give_memory(child, SCREEN_AT, 1000));
    world.ok(1, allow_inspect(child));
    world.ok(1, begin(child));
    assert_eq!(world.refused(child, Request::Screen), Error::NotAllowed);
}

#[test]
fn everybody_can_ask_for_the_speed_of_the_clock() {
    let rates = [(1, false), (3_000_000_000, true), (u64::MAX, false)];
    for (per_second, is_steady) in rates {
        let mut world = World::on(Computer {
            clock: ClockRate {
                per_second,
                is_steady,
            },
            ..COMPUTER
        });
        let child = world.spawn(1, &[]);
        for program in [1, child] {
            let answer = world.send(program, 0x2_0029, [0; 4]);
            let expected = [per_second, u64::from(is_steady), 0, 0];
            assert_eq!(answer, Message::success(expected));
        }
    }
}

#[test]
fn a_permission_costs_nothing_and_maps_nothing() {
    let mut world = World::new();
    let child = world.child(1);
    let before = (world.seen(), world.usage(1));
    // 1 GiB, for a program that may have 100 Pages.
    let end = 1 << 47;
    let words = [child, end - (1 << 30), 1 << 18, 0];
    assert_eq!(error_of(&mut world, 1, words), None);
    assert_eq!((world.seen(), world.usage(1)), before);
    world.ok(1, begin(child));
    assert_eq!(world.usage(child), (80, 0));
    assert!(world.seen().devices.is_empty());

    // Then the program maps some of it. Only the three PageTables count.
    let address = map(&mut world, child, end - PIECE, 256).unwrap();
    assert_eq!(world.usage(child), (86, 0));
    assert_eq!(mapped(&world, child), 256);
    let first = world.seen().devices[&child][0];
    assert_eq!(first, (address, end - PIECE, Registers));
}

#[test]
fn a_program_can_use_exactly_what_it_has_got() {
    let mut world = World::new();
    let ranges = [(0xa_0000, 8), (SCREEN_AT + PIECE, 1000)];
    let driver = driver(&mut world, 300, &ranges);
    let other = world.spawn(1, &[]);
    for (start, pages) in ranges {
        let end = start + pages * PAGE_SIZE;
        for at in [start, start + PAGE_SIZE, end - PAGE_SIZE] {
            let answer = map(&mut world, driver, at, 1);
            assert!(answer.is_ok(), "{at:#x}: {answer:?}");
        }
        let wrong = [(start - PAGE_SIZE, 1), (end, 1), (start - PAGE_SIZE, 2)];
        for (at, pages) in wrong.into_iter().chain([(end - PAGE_SIZE, 2)]) {
            let answer = map(&mut world, driver, at, pages);
            assert_eq!(answer, Err(Error::NotAllowed), "{at:#x}");
        }
        // Not even `init` may use it, and nobody else.
        for program in [1, other] {
            let answer = map(&mut world, program, start, 1);
            assert_eq!(answer, Err(Error::NotAllowed));
        }
    }
}

#[test]
fn two_ranges_that_touch_are_still_two() {
    let mut world = World::new();
    let ranges = [(SCREEN_AT, 2), (SCREEN_AT + 2 * PAGE_SIZE, 2)];
    let driver = driver(&mut world, 100, &ranges);
    let middle = SCREEN_AT + PAGE_SIZE;
    let answer = map(&mut world, driver, middle, 2);
    assert_eq!(answer, Err(Error::NotAllowed));
    for (at, pages) in ranges {
        map(&mut world, driver, at, pages).unwrap();
    }
}

#[test]
fn give_memory_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let own = world.child(1);
    let full = world.child(1);
    world.ok(1, give_memory(own, SCREEN_AT, 4));
    for index in 0..8 {
        world.ok(1, give_memory(full, SCREEN_AT + PIECE * (index + 1), 1));
    }
    let end = 1 << 47;
    let word = Error::InvalidArgument;
    let cases = [
        // The words count first, also for somebody other than `init`.
        (creator, [99, 1, 0, 0], word(Argument::Word2)),
        (creator, [99, 0xfff, 0, 0], word(Argument::Word2)),
        (creator, [99, end, 0, 0], word(Argument::Word2)),
        (creator, [99, u64::MAX, 1, 0], word(Argument::Word2)),
        (creator, [99, !0xfff, 1, 0], word(Argument::Word2)),
        (creator, [99, 0, 0, 0], word(Argument::Word3)),
        (creator, [99, end - PAGE_SIZE, 2, 0], word(Argument::Word3)),
        (creator, [99, 0, (1 << 35) + 1, 0], word(Argument::Word3)),
        // These would be fine with fewer bits.
        (creator, [99, PAGE_SIZE, 1 << 52, 0], word(Argument::Word3)),
        (creator, [99, 0, u64::MAX, 0], word(Argument::Word3)),
        // Then whose program it is, and whether it is new.
        (creator, [99, 0, 1, 0], Error::NotFound),
        (creator, [own, 0, 1, 0], Error::NotFound),
        (1, [new, SCREEN_AT, 1, 0], Error::NotFound),
        (1, [1, SCREEN_AT, 1, 0], Error::NotFound),
        (creator, [running, 0, 1, 0], Error::NotAllowed),
        (1, [own_running, 0, 1, 0], Error::NotAllowed),
        // Only `init` can do it, also for memory that is none of a device.
        (creator, [new, 0, 1, 0], Error::NotAllowed),
        (creator, [new, SCREEN_AT + 0x4000, 1, 0], Error::NotAllowed),
        // Then the memory itself. The second one has a part that somebody has.
        (1, [own, 0, 1 << 35, 0], Error::NotFound),
        (1, [own, SCREEN_AT - PAGE_SIZE, 2, 0], Error::NotFound),
        (1, [full, 0, 1, 0], Error::NotFound),
        // It counts before the number of ranges who has it.
        (1, [full, SCREEN_AT + 0x3000, 2, 0], Error::AlreadyExists),
        (1, [full, SCREEN_AT + PIECE, 1, 0], Error::AlreadyExists),
        (1, [own, SCREEN_AT, 4, 0], Error::AlreadyExists),
        (1, [full, SCREEN_AT + 0x4000, 1, 0], Error::LimitReached),
    ];
    for (program, words, expected) in cases {
        let error = error_of(&mut world, program, words);
        assert_eq!(error, Some(expected), "{program} {words:x?}");
    }
    // It is not new any more.
    world.ok(1, begin(own));
    let error = error_of(&mut world, 1, [own, SCREEN_AT + 0x4000, 1, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}

#[test]
fn only_device_memory_that_the_kernel_has_given_can_be_given() {
    let mut world = World::new();
    let end = 1 << 47;
    let cases = [
        // One Untyped, and parts of it.
        (0xa_0000, 32, true),
        (0xa_0000, 1, true),
        (0xb_f000, 1, true),
        (0x9_f000, 1, false),
        (0x9_f000, 2, false),
        // Two that touch, although their sizes differ.
        (0xa_0000, 33, true),
        (0xb_f000, 2, true),
        // The hole behind them.
        (0xc_0000, 1, true),
        (0xc_1000, 1, false),
        (0xc_0000, 2, false),
        (0xc_1000, 2, false),
        (0xc_0000, 4, false),
        (0xc_2000, 2, true),
        (0xc_2000, 3, false),
        (0xc_4000, 1, false),
        // The first MiB with holes, and across its end without one.
        (0xa_0000, 96, false),
        (0xe_0000, 288, true),
        (0xe_0000, 289, false),
        (0x1f_f000, 1, true),
        // Large ones, and the last Page of all.
        (SCREEN_AT, 1 << 16, true),
        (SCREEN_AT, (1 << 16) + 1, false),
        (end - (1 << 30), 1 << 18, true),
        (end - (1 << 30) - PAGE_SIZE, 1, false),
        (end - PAGE_SIZE, 1, true),
        // Between the two, and all there is.
        (0x9000_0000, 1, false),
        (0, 1 << 35, false),
    ];
    for (address, pages, is_there) in cases {
        let child = world.child(1);
        let error = error_of(&mut world, 1, [child, address, pages, 0]);
        let expected = (!is_there).then_some(Error::NotFound);
        assert_eq!(error, expected, "{address:#x}, {pages} Pages");
        world.ok(1, stop(child));
        world.ok(1, wait(child));
    }
}

#[test]
fn no_memory_can_be_given_without_devices() {
    let mut world = World::on(Computer {
        devices: &[],
        ..COMPUTER
    });
    let child = world.child(1);
    for address in [0, 0xa_0000, SCREEN_AT, (1 << 47) - PAGE_SIZE] {
        let error = error_of(&mut world, 1, [child, address, 1, 0]);
        assert_eq!(error, Some(Error::NotFound));
    }
}

#[test]
fn untypeds_can_have_all_sizes() {
    // From 4 KiB to 1 TiB, each one behind the one before.
    let devices: Vec<(u64, u64)> = (12..=40).map(|size| (1 << size, size)).collect();
    let computer = Computer {
        devices: Box::leak(devices.into_boxed_slice()),
        ..COMPUTER
    };
    let mut world = World::on(computer);
    let end = 2 << 40;
    let all = end / PAGE_SIZE - 1;
    // One range can reach over all of them.
    let first = driver(&mut world, 100, &[(PAGE_SIZE, all)]);
    for size in 12..=40 {
        for at in [1 << size, (2 << size) - PAGE_SIZE] {
            let address = map(&mut world, first, at, 1).unwrap();
            assert_eq!(world.seen().devices[&first], [(address, at, Registers)]);
            world.memory(first, unmap(address, 1)).unwrap();
        }
    }
    world.ok(1, stop(first));
    let child = world.child(1);
    for (address, pages) in [(0, 1), (0, 2), (end, 1), (PAGE_SIZE, all + 1)] {
        let error = error_of(&mut world, 1, [child, address, pages, 0]);
        assert_eq!(error, Some(Error::NotFound));
    }
}

#[test]
fn a_program_can_have_8_ranges() {
    let mut world = World::new();
    let children = [world.child(1), world.child(1)];
    // Each program has its own 8.
    for (child, start) in children.into_iter().zip([SCREEN_AT, SCREEN_AT + PIECE]) {
        for index in 0..9 {
            // The ranges touch, and are still not joined.
            let at = start + index * PAGE_SIZE;
            let error = error_of(&mut world, 1, [child, at, 1, 0]);
            let expected = (index == 8).then_some(Error::LimitReached);
            assert_eq!(error, expected, "{index}");
        }
        world.ok(1, begin(child));
        for index in 0..9 {
            let answer = map(&mut world, child, start + index * PAGE_SIZE, 1);
            let expected = (index == 8).then_some(Error::NotAllowed);
            assert_eq!(answer.err(), expected, "{index}");
        }
    }
}

#[test]
fn no_memory_belongs_to_two_programs() {
    let mut world = World::new();
    let children = [world.child(1), world.child(1)];
    world.ok(1, give_memory(children[0], SCREEN_AT + 0x4000, 4));
    let overlaps = [(4, 4), (4, 1), (7, 1), (5, 2), (3, 2), (7, 2), (0, 100)];
    for child in children {
        for (page, pages) in overlaps {
            let words = [child, SCREEN_AT + page * PAGE_SIZE, pages, 0];
            let error = error_of(&mut world, 1, words);
            assert_eq!(error, Some(Error::AlreadyExists), "{page} {pages}");
        }
    }
    // The Pages next to it are free.
    world.ok(1, give_memory(children[1], SCREEN_AT, 4));
    world.ok(1, give_memory(children[1], SCREEN_AT + 0x8000, 4));
}

#[test]
fn a_program_cannot_pass_device_memory_on() {
    let mut world = World::new();
    let driver = driver(&mut world, 300, &[(SCREEN_AT, 4)]);
    let child = world.child(driver);
    for address in [SCREEN_AT, SCREEN_AT + 0x4000] {
        let error = error_of(&mut world, driver, [child, address, 1, 0]);
        assert_eq!(error, Some(Error::NotAllowed));
    }
    world.ok(driver, begin(child));
    // Its program does not get it by itself either.
    let answer = map(&mut world, child, SCREEN_AT, 1);
    assert_eq!(answer, Err(Error::NotAllowed));
    // Mapped Pages cannot be shared with it, or copied into a new one.
    let address = map(&mut world, driver, SCREEN_AT, 1).unwrap();
    let share = world.send(driver, 0x1_0012, [address, 1 << 32 | 1, child, 0]);
    assert_eq!(share, Error::NotFound.encode());
    let new = world.child(driver);
    let words = [new, 0x40_0000, address, 1 << 32 | 1];
    assert_eq!(
        world.send(driver, 0x2_0011, words),
        Error::NotFound.encode()
    );
}

#[test]
fn a_program_can_read_and_write_there_but_execute_nothing() {
    for kind in [Registers, Combine] {
        let mut world = World::new();
        let driver = driver(&mut world, 100, &[(SCREEN_AT, 4)]);
        let request = map_device(SCREEN_AT, 2, kind, 0x20_0000);
        assert_eq!(world.memory(driver, request), Ok([0x20_0000, 0, 0, 0]));
        let expected = [
            (0x20_0000, SCREEN_AT, kind),
            (0x20_1000, SCREEN_AT + 0x1000, kind),
        ];
        assert_eq!(world.seen().devices[&driver], expected);
        for access in [Access::Read, Access::ReadWrite] {
            assert!(world.subject.can_reach(driver, 0x20_1fff, access));
        }
        let execute = Access::ReadExecute;
        assert!(!world.subject.can_reach(driver, 0x20_0000, execute));
        // The kernel reports that the Page is there, and does not allow this.
        world.fault(driver, [14, 0x20_0008, 0b1_0101, 0x20_0008]);
        assert!(world.resumed().is_empty());
        let (ended, ending) = {
            world.ok(1, wait(driver));
            world.result(1, &wait(driver))
        };
        assert_eq!(ended, driver);
        assert!(matches!(ending, Ending::Crashed(_)));
        assert!(world.seen().devices.is_empty());
    }
}

#[test]
fn the_permission_ends_after_the_pages_have_been_taken_back() {
    let mut world = World::in_steps();
    let driver = driver(&mut world, 200, &[(SCREEN_AT, 2000), (0xa_0000, 32)]);
    for index in 0..7 {
        map(&mut world, driver, SCREEN_AT + PIECE * index, 256).unwrap();
    }
    let next = world.child(1);
    world.ok(1, stop(driver));
    let mut steps = 0;
    let mut before = 7 * 256;
    assert_eq!(mapped(&world, driver), before);
    while before > 0 {
        // Also for a part that has never been mapped.
        for address in [SCREEN_AT + 1999 * PAGE_SIZE, 0xa_0000] {
            let error = error_of(&mut world, 1, [next, address, 1, 0]);
            assert_eq!(error, Some(Error::AlreadyExists), "{before} are left");
        }
        assert!(world.step());
        let now = mapped(&world, driver);
        assert!(before - now <= STEP_PAGES, "one step takes too many");
        before = now;
        steps += 1;
    }
    assert!(steps >= 7);
    world.settle();
    assert_eq!(world.seen().device_pieces, 0);
    // The result of the old program is still there, but its memory is free.
    world.ok(1, give_memory(next, SCREEN_AT, 2000));
    world.ok(1, give_memory(next, 0xa_0000, 32));
    world.ok(1, begin(next));
    map(&mut world, next, SCREEN_AT, 256).unwrap();
    world.ok(1, wait(driver));
}

#[test]
fn a_program_that_never_ran_loses_its_permission_too() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_memory(child, SCREEN_AT, 1));
    world.ok(1, stop(child));
    let next = world.child(1);
    world.ok(1, give_memory(next, SCREEN_AT, 1));
}

#[test]
fn the_next_program_at_this_place_has_no_device_memory() {
    // With two places, the next program gets that of the one before.
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    let first = driver(&mut world, 100, &[(SCREEN_AT, 4)]);
    map(&mut world, first, SCREEN_AT, 1).unwrap();
    world.ok(1, stop(first));
    world.ok(1, wait(first));
    let second = driver(&mut world, 100, &[(SCREEN_AT + 0x4000, 4)]);
    let answer = map(&mut world, second, SCREEN_AT, 1);
    assert_eq!(answer, Err(Error::NotAllowed));
    map(&mut world, second, SCREEN_AT + 0x4000, 4).unwrap();
}

#[test]
fn two_programs_can_use_the_same_piece() {
    let mut world = World::new();
    let ranges = [(SCREEN_AT, 128), (SCREEN_AT + PIECE / 2, 128)];
    let programs = ranges.map(|range| driver(&mut world, 100, &[range]));
    for (program, (start, pages)) in programs.into_iter().zip(ranges) {
        map(&mut world, program, start, pages).unwrap();
        assert_eq!(world.seen().device_pieces, 1);
    }
    world.ok(1, stop(programs[0]));
    // The other one goes on.
    let seen = world.seen();
    assert_eq!((mapped(&world, programs[1]), seen.device_pieces), (128, 1));
    let next = driver(&mut world, 100, &ranges[..1]);
    map(&mut world, next, SCREEN_AT, 128).unwrap();
    assert_eq!(world.seen().device_pieces, 1);
    world.ok(1, stop(next));
    world.ok(1, stop(programs[1]));
    assert_eq!(world.seen().device_pieces, 0);
}

#[test]
fn all_programs_together_have_63_pieces() {
    let mut world = World::new();
    let ranges = [(SCREEN_AT, 32 * 256), (SCREEN_AT + 32 * PIECE, 32 * 256)];
    let programs = ranges.map(|range| driver(&mut world, 200, &[range]));
    for index in 0..63 {
        let program = programs[usize::from(index >= 32)];
        map(&mut world, program, SCREEN_AT + PIECE * index, 1).unwrap();
        assert_eq!(world.seen().device_pieces, index + 1);
    }
    let last = SCREEN_AT + 63 * PIECE;
    let answer = map(&mut world, programs[1], last, 1);
    assert_eq!(answer, Err(Error::LimitReached));
    // As soon as the first program is gone, its pieces are free.
    world.ok(1, stop(programs[0]));
    assert_eq!(world.seen().device_pieces, 31);
    map(&mut world, programs[1], last, 1).unwrap();
}

#[test]
fn a_family_loses_its_device_memory_with_init() {
    let mut world = World::in_steps();
    let ranges = [(SCREEN_AT, 256), (0xa_0000, 32), (0x10_0000, 256)];
    for (start, pages) in ranges {
        let program = driver(&mut world, 100, &[(start, pages)]);
        map(&mut world, program, start, pages).unwrap();
    }
    world.handle(Badge::Request(number(1)), EXIT.encode(), None);
    world.settle();
    let seen = world.seen();
    assert!(seen.devices.is_empty());
    assert_eq!((seen.device_pieces, seen.free), (0, COMPUTER.pages));
}
