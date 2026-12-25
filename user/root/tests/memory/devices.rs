//! What `docs/spec/memory-server.md` promises about `map_device`, sentence by sentence.
//!
//! After every request, `World` also checks all notes against the kernel on paper, and that
//! a request that has failed has changed nothing. [`World::map_device`] checks that all Pages
//! of a new range are there, with the right physical address and kind.

use protocol::memory::{
    CHOICE_START, DEVICE_END, MAP_DEVICE, MAP_END, MAP_START, MAX_DEVICE_RANGES, MAX_PIECES,
    PAGE_SIZE,
};
use protocol::{Argument, Error};

use crate::world::*;

/// The address where the server starts to choose.
const A: u64 = CHOICE_START;

/// The size of a Page.
const P: u64 = PAGE_SIZE;

/// How much memory one PageTable of the lowest level covers.
const LEVEL_1: u64 = 512 * P;

/// The size of the pieces into which the root program divides device memory.
const PIECE: u64 = 0x10_0000;

/// The memory of a screen, as in the example of the page.
const SCREEN: u64 = 0x8000_0000;

/// The device memory of most tests: 1 GiB from [`SCREEN`] on.
const DEVICES: [(u64, u64); 1] = [(SCREEN, 30)];

/// Runs a test with one program, at place 9, that may use these Pages of [`DEVICES`].
fn alone(limit: u64, pages: u64, test: impl FnOnce(&mut World)) {
    with_devices(256, &DEVICES, |world| {
        world.create(9, limit).unwrap();
        world.permit(9, SCREEN, pages);
        test(world);
        world.end(9);
        world.assert_all_free();
    });
}

/// Runs a test with the programs 9 and 12, which may share memory. Each may use 64 MiB of
/// [`DEVICES`]: program 9 the first ones, and program 12 those behind them.
fn two(test: impl FnOnce(&mut World)) {
    with_devices(256, &DEVICES, |world| {
        for (index, start) in [(9, SCREEN), (12, SCREEN + 64 * PIECE)] {
            world.create(index, PLENTY).unwrap();
            world.permit(index, start, 64 * 256);
        }
        world.befriend(9, 12);
        test(world);
        for index in [9, 12] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn the_example_of_map_device() {
    alone(PLENTY, 1000, |world| {
        let first = world.map_device(9, 0x8000_0000, 256, COMBINE, 0);
        assert_eq!(first, Ok(0x2000_0000_0000));
        let second = world.map_device(9, 0x8010_0000, 256, COMBINE, 0x2000_0010_0000);
        assert_eq!(second, Ok(0x2000_0010_0000));
        let behind = world.map_device(9, 0x803e_8000, 1, REGISTERS, 0);
        assert_eq!(behind, Err(Error::NotAllowed));
        world.unmap(9, 0x2000_0000_0000, 1).unwrap();
        let left = world.device_pages(9);
        assert_eq!(left.len(), 256);
        assert_eq!(left[0], (0x2000_0010_0000, 0x8010_0000, COMBINE));
    });
}

#[test]
fn the_pages_are_there_at_once_and_take_no_ram() {
    for kind in [REGISTERS, COMBINE] {
        alone(PLENTY, 256, |world| {
            let free = world.memory.free_pages();
            // `World::map_device` checks that they are there.
            world.map_device(9, SCREEN, 256, kind, 0).unwrap();
            assert_eq!(world.memory.free_pages(), free - 6);
            assert_eq!(world.fake.mapped(at(9)).count(), 0);
        });
    }
}

#[test]
fn a_program_can_read_and_write_there_and_execute_nothing() {
    for kind in [REGISTERS, COMBINE] {
        alone(PLENTY, 256, |world| {
            world.map_device(9, SCREEN, 2, kind, A + P).unwrap();
            for address in [A + P, A + 2 * P, A + 3 * P - 1] {
                assert!(world.touch(9, address, R));
                assert!(world.touch(9, address, RW));
                assert!(!world.touch(9, address, RX));
            }
            for address in [A, A + P - 1, A + 3 * P] {
                for access in [R, RW, RX] {
                    assert!(!world.touch(9, address, access));
                }
            }
        });
    }
}

#[test]
fn only_the_page_tables_count() {
    alone(PLENTY, 1000, |world| {
        assert_eq!(world.used(9), 80);
        world.map_device(9, SCREEN, 256, COMBINE, A).unwrap();
        assert_eq!(world.used(9), 80 + 6);
        // The same PageTables again.
        let second = SCREEN + 256 * P;
        world
            .map_device(9, second, 256, COMBINE, A + 256 * P)
            .unwrap();
        assert_eq!(world.used(9), 80 + 6);
        // One more, and one that a range of the program's own shares with it.
        let third = SCREEN + 512 * P;
        world
            .map_device(9, third, 1, REGISTERS, A + LEVEL_1)
            .unwrap();
        assert_eq!(world.used(9), 80 + 8);
        world.map(9, A + LEVEL_1 + P, 5, RW).unwrap();
        assert_eq!(world.used(9), 80 + 8 + 5);
        world.unmap(9, A + LEVEL_1, 1).unwrap();
        assert_eq!(world.used(9), 80 + 8 + 5);
        world.unmap(9, A + LEVEL_1 + P, 5).unwrap();
        assert_eq!(world.used(9), 80 + 6);
        world.unmap(9, A, 256).unwrap();
        assert_eq!(world.used(9), 80 + 6);
        world.unmap(9, A + 256 * P, 1).unwrap();
        assert_eq!(world.used(9), 80);
        // A range over the border of two PageTables needs both.
        world
            .map_device(9, SCREEN, 2, COMBINE, A + LEVEL_1 - P)
            .unwrap();
        assert_eq!(world.used(9), 80 + 8);
    });
}

#[test]
fn the_limit_can_be_reached_and_not_exceeded() {
    for limit in [80, 85] {
        alone(limit, 256, |world| {
            for pages in [1, 256] {
                let answer = world.map_device(9, SCREEN, pages, COMBINE, 0);
                assert_eq!(answer, Err(Error::LimitReached), "{limit}");
            }
        });
    }
    alone(86, 256, |world| {
        world.map_device(9, SCREEN, 255, COMBINE, 0).unwrap();
        // No more PageTables, so it costs nothing.
        world
            .map_device(9, SCREEN + 255 * P, 1, COMBINE, 0)
            .unwrap();
        assert_eq!(world.used(9), 86);
        assert_eq!(world.map(9, 0, 1, RW), Err(Error::LimitReached));
    });
}

#[test]
fn they_cannot_be_shared() {
    two(|world| {
        world.map(9, A, 2, R).unwrap();
        world.map_device(9, SCREEN, 4, COMBINE, A + 2 * P).unwrap();
        world.map(9, A + 6 * P, 2, RW).unwrap();
        for access in [R, RW] {
            // All of them, one of them, and a part next to other memory.
            for (first, pages) in [(2, 4), (3, 1), (0, 3), (5, 3), (0, 8)] {
                let answer = world.share(9, A + first * P, pages, access, 12);
                assert_eq!(answer, Err(Error::NotFound), "{first} {pages}");
            }
        }
        // It counts before the access that Page 0 does not allow, and before the program.
        assert_eq!(world.share(9, A, 3, RW, 77), Err(Error::NotFound));
        world.share(9, A + 6 * P, 2, RW, 12).unwrap();
    });
}

#[test]
fn they_cannot_be_copied() {
    two(|world| {
        world.map(9, A, 2, RW).unwrap();
        world.map_device(9, SCREEN, 4, COMBINE, A + 2 * P).unwrap();
        for (first, pages) in [(2, 4), (3, 1), (0, 3), (5, 1)] {
            let answer = world.fill(12, A, (9, A + first * P), pages, R);
            assert_eq!(answer, Err(Error::NotFound), "{first} {pages}");
        }
        world.fill(12, A, (9, A), 2, R).unwrap();
        assert_eq!(world.memory.page(at(9), A + 2 * P), None);
    });
}

#[test]
fn unmap_of_a_part_ends_all_of_the_range() {
    for (first, pages) in [(0, 1), (99, 1), (199, 1), (0, 200), (50, 100), (0, 256)] {
        alone(PLENTY, 1000, |world| {
            world.map_device(9, SCREEN, 200, COMBINE, A).unwrap();
            world
                .map_device(9, SCREEN + 200 * P, 56, REGISTERS, A + 300 * P)
                .unwrap();
            world.unmap(9, A + first * P, pages).unwrap();
            // All Pages of the other range are still there.
            let left = world.device_pages(9);
            assert_eq!(left.len(), 56);
            assert_eq!(left[0], (A + 300 * P, SCREEN + 200 * P, REGISTERS));
            for page in [0, 100, 199] {
                assert!(!world.touch(9, A + page * P, R));
            }
        });
    }
}

#[test]
fn unmap_treats_each_kind_of_range_in_its_own_way() {
    two(|world| {
        // 4 Pages of its own, 4 of a device, 4 of another device, and 4 borrowed ones.
        world.map(9, A, 4, RW).unwrap();
        world.map_device(9, SCREEN, 4, COMBINE, A + 4 * P).unwrap();
        world
            .map_device(9, SCREEN + 4 * P, 4, COMBINE, A + 8 * P)
            .unwrap();
        world.map(12, A, 4, RW).unwrap();
        let share = world.share(12, A, 4, RW, 9).unwrap();
        world.map_shared(9, share, A + 12 * P).unwrap();
        // The last Page of its own, all of the first device, and one of the second.
        world.unmap(9, A + 3 * P, 6).unwrap();
        assert_eq!(world.device_pages(9), []);
        assert!(world.touch(9, A + 2 * P, RW) && !world.touch(9, A + 3 * P, RW));
        assert!(world.touch(9, A + 12 * P, RW));
        assert_eq!(world.used(9), 80 + 6 + 3 + 2);
        // Doing it twice does no harm.
        world.unmap(9, A + 3 * P, 6).unwrap();
    });
}

#[test]
fn neighbours_are_never_joined() {
    alone(PLENTY, 1000, |world| {
        // One device range behind the other, also with the same kind, and both next to a
        // range of the program's own with the same access.
        world.map(9, A, 1, RW).unwrap();
        world.map_device(9, SCREEN, 1, COMBINE, A + P).unwrap();
        world
            .map_device(9, SCREEN + P, 1, COMBINE, A + 2 * P)
            .unwrap();
        world.map(9, A + 3 * P, 1, RW).unwrap();
        world.unmap(9, A + P, 1).unwrap();
        assert_eq!(world.device_pages(9), [(A + 2 * P, SCREEN + P, COMBINE)]);
        world.map(9, A + P, 1, RW).unwrap();
        world.unmap(9, A + 2 * P, 1).unwrap();
        assert!(world.touch(9, A, RW) && world.touch(9, A + P, RW));
        assert!(world.touch(9, A + 3 * P, RW));
    });
}

#[test]
fn after_unmap_the_pages_can_be_mapped_again() {
    with_devices(256, &DEVICES, |world| {
        for (index, start, pages) in [(9, SCREEN, 250), (12, SCREEN + 250 * P, 6)] {
            world.create(index, PLENTY).unwrap();
            world.permit(index, start, pages);
        }
        // Another range of the same program, and one of another program, stay in the piece.
        world
            .map_device(9, SCREEN + 200 * P, 50, REGISTERS, 0)
            .unwrap();
        world
            .map_device(12, SCREEN + 250 * P, 6, REGISTERS, 0)
            .unwrap();
        // More often than there are Pages in a piece, or numbers for anything small.
        world.is_checked = false;
        for round in 0..600 {
            let kind = [REGISTERS, COMBINE][usize::from(round % 3 == 0)];
            let (first, pages) = (round % 7, 1 + round % 100);
            let address = A + LEVEL_1 + (round % 5) * P;
            world
                .map_device(9, SCREEN + first * P, pages, kind, address)
                .unwrap();
            assert_eq!(world.fake.device_pieces(), 1);
            world.unmap(9, address + (pages - 1) * P, 1).unwrap();
        }
        world.is_checked = true;
        world.check();
        let left = [9, 12].map(|index| world.device_pages(index).len());
        assert_eq!(left, [50, 6]);
        for index in [9, 12] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn a_piece_that_is_empty_can_be_used_again() {
    alone(PLENTY, 64 * 256, |world| {
        // Every piece in turn, and each range lies in two of them.
        for round in 0..200 {
            let physical = SCREEN + (round % 63) * PIECE + PIECE - P;
            world.map_device(9, physical, 2, REGISTERS, A).unwrap();
            assert_eq!(world.fake.device_pieces(), 2);
            world.unmap(9, A, 1).unwrap();
            assert_eq!(world.fake.device_pieces(), 0);
        }
    });
}

#[test]
fn errors_of_map_device_in_order() {
    alone(PLENTY, 1000, |world| {
        let error = |world: &mut World, words: [u64; 3]| {
            let [physical, size, address] = words;
            world
                .ask(9, MAP_DEVICE, [physical, size, address, 0])
                .unwrap_err()
        };
        let wrong = Error::InvalidArgument;
        world.map(9, A, 1, RW).unwrap();
        world.map_device(9, SCREEN, 2, COMBINE, A + P).unwrap();
        // Each has one more thing right than those before it.
        for physical in [1, SCREEN + 1, DEVICE_END, u64::MAX] {
            let answer = error(world, [physical, 0, 1]);
            assert_eq!(answer, wrong(Argument::Word1), "{physical:#x}");
        }
        for size in [0, 257, 1 << 32, 2 << 32 | 1, u64::MAX] {
            let answer = error(world, [SCREEN, size, 1]);
            assert_eq!(answer, wrong(Argument::Word2), "{size:#x}");
        }
        for address in [1, P, MAP_START - P, MAP_END - P, MAP_END, u64::MAX] {
            // The first Page behind what the program may use.
            let answer = error(world, [SCREEN + 1000 * P, 2, address]);
            assert_eq!(answer, wrong(Argument::Word3), "{address:#x}");
        }
        // This address is in use already.
        for physical in [0, SCREEN - P, SCREEN + 999 * P, DEVICE_END - P] {
            let answer = error(world, [physical, 2, A]);
            assert_eq!(answer, Error::NotAllowed, "{physical:#x}");
        }
        for (physical, address) in [
            // The Pages are mapped, or the target is in use, or both.
            (SCREEN, 0),
            (SCREEN + P, 0),
            (SCREEN + P, MAP_START),
            (SCREEN + 2 * P, A),
            (SCREEN + 2 * P, A + 2 * P),
            (SCREEN + 2 * P, A - P),
            (SCREEN, A),
        ] {
            let answer = error(world, [physical, 2, address]);
            assert_eq!(answer, Error::AlreadyExists, "{physical:#x} {address:#x}");
        }
        // The kind makes no difference.
        assert_eq!(error(world, [SCREEN + P, 1, 0]), Error::AlreadyExists);
    });
}

#[test]
fn a_page_that_is_mapped_counts_before_the_limits() {
    // The limit in Pages, and then the number of ranges.
    alone(86, 1000, |world| {
        world.map_device(9, SCREEN, 1, COMBINE, A).unwrap();
        for (physical, address) in [(SCREEN, A + LEVEL_1), (SCREEN + P, A)] {
            let answer = world.map_device(9, physical, 1, COMBINE, address);
            assert_eq!(answer, Err(Error::AlreadyExists));
        }
        let answer = world.map_device(9, SCREEN + P, 1, COMBINE, A + LEVEL_1);
        assert_eq!(answer, Err(Error::LimitReached));
    });
    alone(PLENTY, 1000, |world| {
        for page in 0..MAX_DEVICE_RANGES {
            world
                .map_device(9, SCREEN + page * P, 1, COMBINE, 0)
                .unwrap();
        }
        let answer = world.map_device(9, SCREEN, 1, COMBINE, 0);
        assert_eq!(answer, Err(Error::AlreadyExists));
        let answer = world.map_device(9, SCREEN + 100 * P, 1, COMBINE, A);
        assert_eq!(answer, Err(Error::AlreadyExists));
        let answer = world.map_device(9, SCREEN + 100 * P, 1, COMBINE, 0);
        assert_eq!(answer, Err(Error::LimitReached));
    });
}

/// Takes all RAM that is left, so that there is none for a PageTable.
fn take_all_ram(world: &mut World, index: usize) {
    for pages in [256, 16, 1] {
        while world.map(index, 0, pages, RW).is_ok() {}
    }
    // This would need a PageTable.
    let answer = world.map(index, MAP_START, 1, RW);
    assert_eq!(answer, Err(Error::OutOfMemory));
}

#[test]
fn ram_is_needed_for_page_tables_and_counts_last() {
    // A program with a limit takes the RAM, so that both limits can be reached first.
    with_devices(128, &DEVICES, |world| {
        world.create(9, 86).unwrap();
        world.create(12, PLENTY).unwrap();
        world.permit(9, SCREEN, 256);
        world.permit(12, SCREEN + PIECE, 64 * 256);
        world.map_device(9, SCREEN, 1, COMBINE, A).unwrap();
        world.map_device(12, SCREEN + PIECE, 1, COMBINE, A).unwrap();
        take_all_ram(world, 12);
        // 5. comes before 8., and so does 6.
        let physical = SCREEN + PIECE;
        let answer = world.map_device(12, physical, 1, COMBINE, MAP_START);
        assert_eq!(answer, Err(Error::AlreadyExists));
        let answer = world.map_device(9, SCREEN + P, 1, COMBINE, A + LEVEL_1);
        assert_eq!(answer, Err(Error::LimitReached));
        let answer = world.map_device(12, physical + P, 1, COMBINE, MAP_START);
        assert_eq!(answer, Err(Error::OutOfMemory));
        // With the PageTables that are there, it needs no RAM.
        world
            .map_device(9, SCREEN + P, 255, COMBINE, A + P)
            .unwrap();
        for index in [9, 12] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn the_pieces_count_after_the_limits_and_before_the_ram() {
    with_devices(128, &DEVICES, |world| {
        world.create(9, 86).unwrap();
        world.create(12, PLENTY).unwrap();
        world.permit(9, SCREEN, 256);
        world.permit(12, SCREEN + PIECE, 64 * 256);
        world.is_checked = false;
        for piece in 1..=MAX_PIECES {
            world
                .map_device(12, SCREEN + piece * PIECE, 1, COMBINE, 0)
                .unwrap();
        }
        world.is_checked = true;
        assert_eq!(world.fake.device_pieces(), 63);
        take_all_ram(world, 12);
        let physical = SCREEN + 64 * PIECE;
        // The target is in use, or the Page is mapped.
        for (physical, address) in [(physical, A), (physical - PIECE, MAP_START)] {
            let answer = world.map_device(12, physical, 1, COMBINE, address);
            assert_eq!(answer, Err(Error::AlreadyExists));
        }
        // No piece and no RAM are left.
        let answer = world.map_device(12, physical, 1, COMBINE, MAP_START);
        assert_eq!(answer, Err(Error::LimitReached));
        // The piece is there, but no RAM.
        let answer = world.map_device(12, physical - PIECE + P, 1, COMBINE, MAP_START);
        assert_eq!(answer, Err(Error::OutOfMemory));
        for index in [9, 12] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn all_pages_have_to_lie_in_one_range_of_the_program() {
    with_devices(256, &DEVICES, |world| {
        for index in [9, 12, 13] {
            world.create(index, PLENTY).unwrap();
        }
        // Two ranges next to each other, one of another program, and one after a gap.
        world.permit(9, SCREEN, 10);
        world.permit(9, SCREEN + 10 * P, 10);
        world.permit(12, SCREEN + 20 * P, 10);
        world.permit(9, SCREEN + 31 * P, 10);
        for (first, pages) in [
            (0, 11),
            (9, 2),
            (10, 11),
            (0, 20),
            (19, 2),
            (20, 1),
            (25, 5),
            (30, 1),
            (30, 2),
            (40, 2),
            (41, 1),
            (0, 256),
        ] {
            let answer = world.map_device(9, SCREEN + first * P, pages, COMBINE, 0);
            assert_eq!(answer, Err(Error::NotAllowed), "{first} {pages}");
        }
        for (first, pages) in [(0, 10), (10, 10), (31, 10)] {
            let physical = SCREEN + first * P;
            world.map_device(9, physical, pages, COMBINE, 0).unwrap();
            let answer = world.map_device(13, physical, pages, COMBINE, 0);
            assert_eq!(answer, Err(Error::NotAllowed));
        }
        // Even the owner of both cannot get a Page of the other program.
        world
            .map_device(12, SCREEN + 20 * P, 10, COMBINE, 0)
            .unwrap();
        for index in [9, 12, 13] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn a_page_cannot_be_mapped_twice() {
    alone(PLENTY, 1000, |world| {
        world
            .map_device(9, SCREEN + 10 * P, 10, COMBINE, 0)
            .unwrap();
        for (first, pages) in [(10, 10), (0, 11), (19, 1), (19, 30), (12, 3), (0, 256)] {
            for kind in [REGISTERS, COMBINE] {
                let physical = SCREEN + first * P;
                let answer = world.map_device(9, physical, pages, kind, 0);
                assert_eq!(answer, Err(Error::AlreadyExists), "{first} {pages}");
            }
        }
        world.map_device(9, SCREEN, 10, COMBINE, 0).unwrap();
        world
            .map_device(9, SCREEN + 20 * P, 10, COMBINE, 0)
            .unwrap();
    });
}

#[test]
fn nothing_can_lie_over_a_device_range() {
    two(|world| {
        world.map_device(9, SCREEN, 4, COMBINE, A + 4 * P).unwrap();
        world.map(12, A, 2, RW).unwrap();
        let share = world.share(12, A, 2, RW, 9).unwrap();
        for first in [3, 4, 7] {
            let address = A + first * P;
            let taken = Err(Error::AlreadyExists);
            assert_eq!(world.map(9, address, 2, RW), taken);
            let filled = world.fill(9, address, (12, A), 2, R);
            assert_eq!(filled, Err(Error::AlreadyExists));
            let shared = world.map_shared(9, share, address);
            assert_eq!(shared, Err(Error::AlreadyExists));
            let physical = SCREEN + 100 * P;
            assert_eq!(world.map_device(9, physical, 2, COMBINE, address), taken);
        }
        // The same over other kinds of ranges.
        world.map(9, A, 1, R).unwrap();
        world.map_shared(9, share, A + P).unwrap();
        for first in 0..3 {
            let address = A + first * P;
            let answer = world.map_device(9, SCREEN + 100 * P, 1, COMBINE, address);
            assert_eq!(answer, Err(Error::AlreadyExists));
        }
    });
}

#[test]
fn the_server_chooses_the_lowest_address_for_a_device_too() {
    alone(PLENTY, 1000, |world| {
        world.map(9, A + 4 * P, 1, RW).unwrap();
        let device = |world: &mut World, first: u64, pages| {
            world.map_device(9, SCREEN + first * P, pages, COMBINE, 0)
        };
        assert_eq!(device(world, 0, 5), Ok(A + 5 * P));
        assert_eq!(device(world, 5, 4), Ok(A));
        assert_eq!(world.map(9, 0, 1, RW), Ok(A + 10 * P));
        assert_eq!(device(world, 9, 1), Ok(A + 11 * P));
        world.unmap(9, A + 3 * P, 1).unwrap();
        assert_eq!(world.map(9, 0, 4, RW), Ok(A));
    });
}

#[test]
fn a_program_has_at_most_64_device_ranges() {
    alone(PLENTY, 1000, |world| {
        // Each is next to the one before, in both kinds of addresses.
        for page in 0..64 {
            world
                .map_device(9, SCREEN + page * P, 1, COMBINE, A + page * P)
                .unwrap();
        }
        assert_eq!(world.fake.device_pieces(), 1);
        let physical = SCREEN + 64 * P;
        for address in [0, A + 64 * P, MAP_START] {
            let answer = world.map_device(9, physical, 1, COMBINE, address);
            assert_eq!(answer, Err(Error::LimitReached));
        }
        // They count towards the 128.
        for index in 0..64 {
            world.map(9, A + (100 + 2 * index) * P, 1, RW).unwrap();
        }
        let answer = world.map(9, A + 1000 * P, 1, RW);
        assert_eq!(answer, Err(Error::LimitReached));
        // One less, and there is room for one of either kind.
        world.unmap(9, A + 30 * P, 1).unwrap();
        world.map(9, A + 1000 * P, 1, RW).unwrap();
        let answer = world.map_device(9, physical, 1, COMBINE, 0);
        assert_eq!(answer, Err(Error::LimitReached));
        world.unmap(9, A + 1000 * P, 1).unwrap();
        world.map_device(9, physical, 1, COMBINE, 0).unwrap();
        assert_eq!(world.device_pages(9).len(), 64);
        // A device range is never split, so this works with 128 ranges.
        world.unmap(9, A, 1).unwrap();
    });
}

/// `unmap` can fail only because it would split a range in two.
#[test]
fn a_device_range_is_never_split() {
    alone(PLENTY, 1000, |world| {
        world.map_device(9, SCREEN, 3, COMBINE, A).unwrap();
        for index in 0..127 {
            world.map(9, A + (4 + 2 * index) * P, 1, RW).unwrap();
        }
        assert_eq!(world.map(9, MAP_START, 1, RW), Err(Error::LimitReached));
        world.unmap(9, A + P, 1).unwrap();
        assert_eq!(world.device_pages(9), []);
        world.map(9, MAP_START, 1, RW).unwrap();
    });
}

#[test]
fn another_program_has_64_of_its_own() {
    two(|world| {
        for page in 0..64 {
            for (index, start) in [(9, SCREEN + 63 * PIECE), (12, SCREEN + 64 * PIECE)] {
                world
                    .map_device(index, start + page * P, 1, REGISTERS, 0)
                    .unwrap();
            }
        }
        for (index, start) in [(9, SCREEN + 63 * PIECE), (12, SCREEN + 64 * PIECE)] {
            let answer = world.map_device(index, start + 64 * P, 1, REGISTERS, 0);
            assert_eq!(answer, Err(Error::LimitReached));
        }
    });
}

#[test]
fn a_range_needs_every_piece_in_which_it_lies() {
    alone(PLENTY, 1000, |world| {
        for (first, pages, pieces) in [
            (0, 1, 1),
            (0, 256, 1),
            (255, 1, 1),
            (255, 2, 2),
            (1, 256, 2),
            (511, 256, 2),
            (256, 256, 1),
        ] {
            let physical = SCREEN + first * P;
            world.map_device(9, physical, pages, COMBINE, A).unwrap();
            assert_eq!(world.fake.device_pieces(), pieces, "{first} {pages}");
            world.unmap(9, A, 1).unwrap();
            assert_eq!(world.fake.device_pieces(), 0);
        }
        // Three ranges, of which two share each piece.
        for (first, pages) in [(100, 100), (200, 100), (300, 100)] {
            let physical = SCREEN + first * P;
            world.map_device(9, physical, pages, COMBINE, 0).unwrap();
        }
        assert_eq!(world.fake.device_pieces(), 2);
        // The one in the middle goes, and both pieces stay.
        world.unmap(9, A + 100 * P, 1).unwrap();
        assert_eq!(world.fake.device_pieces(), 2);
        world.unmap(9, A, 1).unwrap();
        assert_eq!(world.fake.device_pieces(), 1);
    });
}

/// Maps one Page in each of these pieces, counted from [`SCREEN`] on, in the program that
/// may use it.
fn hold(world: &mut World, pieces: impl Iterator<Item = u64>) {
    let is_checked = std::mem::replace(&mut world.is_checked, false);
    for piece in pieces {
        let index = if piece < 64 { 9 } else { 12 };
        let physical = SCREEN + piece * PIECE + (piece % 256) * P;
        world.map_device(index, physical, 1, COMBINE, 0).unwrap();
    }
    world.is_checked = is_checked;
    world.check();
}

#[test]
fn there_are_63_pieces_for_all_programs_together() {
    // They lie next to each other, from every kind of start.
    for start in [0, 1, 2, 3, 7, 16, 31, 32, 33, 48, 63, 64] {
        two(|world| {
            let last = start + 62;
            hold(world, start..last);
            assert_eq!(world.fake.device_pieces(), 62);
            // Two more are too many, and one more is not.
            let both = SCREEN + last * PIECE + 255 * P;
            let who = if last < 64 { 9 } else { 12 };
            if last != 63 {
                let answer = world.map_device(who, both, 2, COMBINE, 0);
                assert_eq!(answer, Err(Error::LimitReached), "{start}");
            }
            world.map_device(who, both, 1, COMBINE, 0).unwrap();
            assert_eq!(world.fake.device_pieces(), 63);
            for index in [9, 12] {
                // A free piece of this program, and one that is there already.
                let of_9 = if start > 0 { 0 } else { 63 };
                let of_12 = if last < 127 { 127 } else { 64 };
                let free = if index == 9 { of_9 } else { of_12 };
                if (start..=last).contains(&free) {
                    continue;
                }
                let answer = world.map_device(index, SCREEN + free * PIECE, 1, COMBINE, 0);
                assert_eq!(answer, Err(Error::LimitReached), "{start} {index}");
            }
            let known = SCREEN + last * PIECE + 200 * P;
            world.map_device(who, known, 10, COMBINE, 0).unwrap();
            assert_eq!(world.fake.device_pieces(), 63);
        });
    }
}

#[test]
fn a_piece_is_free_again_when_its_last_range_is_gone() {
    two(|world| {
        hold(world, 1..64);
        world
            .map_device(9, SCREEN + PIECE + 9 * P, 1, COMBINE, A + LEVEL_1)
            .unwrap();
        let next = SCREEN + 64 * PIECE;
        let full = Err(Error::LimitReached);
        assert_eq!(world.map_device(12, next, 1, COMBINE, 0), full);
        // The first Page of piece 1 is at `A`.
        world.unmap(9, A, 1).unwrap();
        assert_eq!(world.map_device(12, next, 1, COMBINE, 0), full);
        world.unmap(9, A + LEVEL_1, 1).unwrap();
        assert_eq!(world.fake.device_pieces(), 62);
        // Now 2 to 64 are in use.
        world.map_device(12, next, 1, COMBINE, 0).unwrap();
        assert_eq!(world.map_device(12, next + PIECE, 1, COMBINE, 0), full);
        // The end of a program frees its pieces too.
        world.end(9);
        assert_eq!(world.fake.device_pieces(), 1);
        hold(world, 65..127);
        world.create(9, PLENTY).unwrap();
        assert_eq!(world.map_device(9, SCREEN, 1, COMBINE, 0), full);
    });
}

#[test]
fn whole_pieces_can_be_mapped_63_times() {
    alone(PLENTY, 64 * 256, |world| {
        world.is_checked = false;
        for piece in 0..63 {
            let physical = SCREEN + piece * PIECE;
            world.map_device(9, physical, 256, COMBINE, 0).unwrap();
        }
        world.is_checked = true;
        world.check();
        assert_eq!(world.device_pages(9).len(), 63 * 256);
        // 63 MiB need 32 PageTables of the lowest level.
        assert_eq!(world.used(9), 80 + 2 * (32 + 2));
        let answer = world.map_device(9, SCREEN + 63 * PIECE, 256, COMBINE, 0);
        assert_eq!(answer, Err(Error::LimitReached));
    });
}

#[test]
fn several_programs_can_use_the_same_piece() {
    with_devices(256, &DEVICES, |world| {
        let programs = [0, 9, 12, 127];
        for (index, start) in programs.into_iter().zip([0, 60, 120, 180]) {
            world.create(index, PLENTY).unwrap();
            world.permit(index, SCREEN + start * P, 60);
            world
                .map_device(index, SCREEN + start * P, 60, COMBINE, 0)
                .unwrap();
        }
        assert_eq!(world.fake.device_pieces(), 1);
        // Each can take its Pages back and get them again, and all others notice nothing.
        for (index, start) in programs.into_iter().zip([0, 60, 120, 180]) {
            world.unmap(index, A, 1).unwrap();
            for other in programs {
                let count = if other == index { 0 } else { 60 };
                assert_eq!(world.device_pages(other).len(), count);
            }
            world
                .map_device(index, SCREEN + start * P, 60, REGISTERS, 0)
                .unwrap();
        }
        // The same if one of them ends.
        for (count, index) in (1..4).rev().zip(programs) {
            world.end(index);
            let pages = world.fake.device_mappings().count();
            assert_eq!((pages, world.fake.device_pieces()), (60 * count, 1));
        }
        world.end(127);
        world.assert_all_free();
    });
}

#[test]
fn untypeds_of_every_size_can_be_used() {
    // From 4 KiB to 1 TiB, each right behind the one before.
    let devices: Vec<_> = (12..=40).map(|size| (1 << size, size)).collect();
    with_devices(256, &devices, |world| {
        world.create(9, PLENTY).unwrap();
        for &(start, size) in &devices {
            world.permit(9, start, 1 << (size - 12));
        }
        for &(start, size) in &devices {
            let end = 2 * start;
            // The first Pages, those in the middle, and the last ones.
            let pages = (1 << (size - 12)).min(256);
            let middle = start + (end - start) / 2;
            for physical in [start, middle.min(end - pages * P), end - pages * P] {
                world.map_device(9, physical, pages, REGISTERS, 0).unwrap();
                world.unmap(9, A, 1).unwrap();
            }
        }
        world.end(9);
        world.assert_all_free();
    });
}

#[test]
fn a_range_can_lie_in_several_untypeds() {
    let devices: Vec<_> = (12..=40).map(|size| (1 << size, size)).collect();
    with_devices(256, &devices, |world| {
        world.create(9, PLENTY).unwrap();
        // All of them.
        world.permit(9, P, (1 << 29) - 1);
        // The first nine are in one piece.
        world.map_device(9, P, 255, REGISTERS, A).unwrap();
        assert_eq!(world.fake.device_pieces(), 1);
        for size in 20..=40 {
            // The border between two.
            let physical = (1 << size) - 100 * P;
            let address = A + LEVEL_1;
            if size == 20 {
                // A part of it is mapped.
                let answer = world.map_device(9, physical, 200, REGISTERS, address);
                assert_eq!(answer, Err(Error::AlreadyExists));
                world.unmap(9, A, 1).unwrap();
            }
            world
                .map_device(9, physical, 200, REGISTERS, address)
                .unwrap();
            assert_eq!(world.fake.device_pieces(), 2);
            world.unmap(9, address, 1).unwrap();
        }
        world.end(9);
        world.assert_all_free();
    });
}

#[test]
fn there_can_be_holes_between_untypeds_in_one_piece() {
    // Every second Page of a piece, and one Untyped at each end.
    let devices: Vec<_> = (0..64)
        .map(|index| (SCREEN + (64 + 2 * index) * P, 12))
        .chain([(SCREEN + 192 * P, 18)])
        .collect();
    let mut devices = devices;
    devices.insert(0, (SCREEN, 17));
    with_devices(256, &devices, |world| {
        for index in [9, 12] {
            world.create(index, PLENTY).unwrap();
        }
        let owner = |index: usize| if index.is_multiple_of(3) { 12 } else { 9 };
        for round in 0..3 {
            for (index, &(start, size)) in devices.iter().enumerate() {
                let pages = 1 << (size - 12);
                if round == 0 {
                    world.permit(owner(index), start, pages);
                }
                world
                    .map_device(owner(index), start, pages, REGISTERS, 0)
                    .unwrap();
            }
            assert_eq!(world.fake.device_pieces(), 1);
            let pages = world.device_pages(9).len() + world.device_pages(12).len();
            assert_eq!(pages, 32 + 64 + 64);
            for index in [9, 12] {
                world.unmap(index, A, 256).unwrap();
            }
            assert_eq!(world.fake.device_pieces(), 0);
        }
        for index in [9, 12] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

#[test]
fn both_ends_of_all_addresses_can_be_used() {
    let top = DEVICE_END - (1 << 40);
    with_devices(256, &[(0, 12), (P, 12), (top, 40)], |world| {
        world.create(9, PLENTY).unwrap();
        world.permit(9, 0, 2);
        world.permit(9, top, 1 << 28);
        // The physical address 0 is one like any other.
        world.map_device(9, 0, 2, REGISTERS, MAP_START).unwrap();
        world.unmap(9, MAP_START, 1).unwrap();
        let physical = DEVICE_END - 256 * P;
        let last = MAP_END - 256 * P;
        world.map_device(9, physical, 256, COMBINE, last).unwrap();
        assert!(world.touch(9, MAP_END - 1, RW));
        world.unmap(9, MAP_END - P, 1).unwrap();
        // These Pages would go beyond the end. Each number alone is right.
        for pages in [2, 256] {
            let words = [DEVICE_END - P, pages, 0, 0];
            let answer = world.ask(9, MAP_DEVICE, words);
            assert_eq!(answer, Err(Error::NotAllowed));
        }
        world
            .map_device(9, DEVICE_END - P, 1, REGISTERS, 0)
            .unwrap();
        world.end(9);
        world.assert_all_free();
    });
}

#[test]
fn the_end_of_a_program_takes_back_its_device_pages_in_steps() {
    two(|world| {
        for piece in 0..5 {
            // Close to those of program 12, so that all of them can be kept.
            let physical = SCREEN + (58 + piece) * PIECE + 100 * P;
            world.map_device(9, physical, 256, COMBINE, 0).unwrap();
        }
        world.map(9, 0, 100, RW).unwrap();
        world
            .map_device(12, SCREEN + 64 * PIECE, 1, COMBINE, 0)
            .unwrap();
        let frames = world.memory.object_frames(at(9)).unwrap();
        for frame in [frames.thread, frames.objects] {
            root::machine::Machine::clear(&mut world.fake, frame);
        }
        let mut steps = 0;
        loop {
            let before = world.device_pages(9).len();
            let is_gone = world.memory.end(&mut world.fake, at(9));
            world.check();
            assert!(before - world.device_pages(9).len() <= 256);
            steps += 1;
            if is_gone {
                break;
            }
            // Others go on, also in the pieces that become free.
            let address = world
                .map_device(12, SCREEN + 65 * PIECE, 256, REGISTERS, 0)
                .unwrap();
            world.unmap(12, address, 1).unwrap();
        }
        assert!(steps > 5, "{steps}");
        assert_eq!(world.device_pages(9), []);
        assert_eq!(world.device_pages(12).len(), 1);
        assert_eq!(world.fake.device_pieces(), 1);
        // The next program at this place has none of it, and can get it.
        world.create(9, PLENTY).unwrap();
        assert_eq!(world.device_pages(9), []);
        let physical = SCREEN + 60 * PIECE;
        world.map_device(9, physical, 256, REGISTERS, 0).unwrap();
    });
}
