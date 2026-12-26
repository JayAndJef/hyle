//! What `docs/spec/memory-server.md` promises about `device_pages`, sentence by sentence.
//!
//! [`World::lend`] checks that all Pages of a new range are there, empty, and next to each other
//! for the device too. Until [`World::device_is_off`], `World::check` makes sure after every
//! request and every step that nobody but the driver can use one of them.
//!
//! What is the same with an IOMMU is tested on both kinds of computers. The rest is about one
//! without it, and `limited_devices.rs` has the other half.

use protocol::memory::{
    CHOICE_START, DEVICE_PAGES, MAP_END, MAP_START, MAX_DEVICE_PAGES_RANGES, PAGE_SIZE,
};
use protocol::programs::MAX_DEVICE_PROGRAMS;
use protocol::{Argument, Error};
use root::fake::Fake;
use root::machine::Machine;

use crate::world::*;

/// The address where the server starts to choose.
const A: u64 = CHOICE_START;

/// The size of a Page.
const P: u64 = PAGE_SIZE;

/// How much memory one PageTable of the lowest level covers.
const LEVEL_1: u64 = 512 * P;

/// How many Pages count for a driver at first.
const START: u64 = 80 + DEVICE;

/// Runs a test with one program, at place 9, that has a device. Does it without an IOMMU, and with
/// one.
fn alone(limit: u64, test: impl Fn(&mut World)) {
    with_both(256, |world| {
        world.create(9, limit).unwrap();
        let driver = world.give_device(9).unwrap();
        test(world);
        world.end(9);
        world.device_is_off(driver).unwrap();
        world.assert_all_free();
    });
}

/// Runs a test with a driver at place 9 and another program at place 12, without an IOMMU. They may
/// share memory. The test gets the number of the driver.
fn two(chunks: usize, test: impl FnOnce(&mut World, u64)) {
    with_ram(chunks, |world| {
        world.create(9, PLENTY).unwrap();
        world.create(12, PLENTY).unwrap();
        world.befriend(9, 12);
        let driver = world.give_device(9).unwrap();
        test(world, driver);
    });
}

/// Maps and uses Pages in program 12 until no RAM is free. Each must be empty at first. Returns
/// the physical addresses of all its Pages.
fn use_all_ram(world: &mut World) -> Vec<u64> {
    for pages in [64, 4, 1] {
        while let Ok(start) = world.map(12, 0, pages, RW) {
            for address in (0..pages).map(|page| start + page * P) {
                assert_eq!(world.read(12, address), Some(0));
                assert!(world.write(12, address, 1));
            }
        }
    }
    let pages = world.fake.mapped(at(12));
    pages.map(|(_, frame, _)| Fake::address_of(frame)).collect()
}

/// Returns all of these Pages, by their physical addresses.
fn pages_of((_, device): (u64, u64), pages: u64) -> Vec<u64> {
    (0..pages).map(|page| device + page * P).collect()
}

#[test]
fn the_example_of_device_pages() {
    alone(PLENTY, |world| {
        let (address, device) = world.lend(9, 1, 0).unwrap();
        assert_eq!(address, 0x2000_0000_0000);
        if world.fake.has_iommu() {
            assert_eq!(device, 0x1000_0000);
        }
        // It writes a command there, and the device finds it at the second address.
        assert!(world.write(9, address, 0xc0));
        let frame = world.device_frame(9, device);
        assert!(frame.is_some());
        assert_eq!(world.fake.reach(at(9), address, R), frame);
    });
}

#[test]
fn both_addresses_go_up_page_by_page() {
    alone(PLENTY, |world| {
        // Something of another size lies between them.
        for pages in [1, 2, 3, 4, 4, 3, 2, 1] {
            let (address, device) = world.lend(9, pages, 0).unwrap();
            for page in 0..pages {
                assert!(world.write(9, address + page * P, 100 + page));
                let frame = world.device_frame(9, device + page * P);
                assert_eq!(world.fake.reach(at(9), address + page * P, RW), frame);
            }
            world.map(9, 0, 1, RW).unwrap();
            assert!(world.touch(9, address + pages * P, RW));
        }
    });
}

#[test]
fn the_pages_are_there_at_once() {
    alone(PLENTY, |world| {
        for pages in 1..=4 {
            let (address, _) = world.lend(9, pages, 0).unwrap();
            let actions = world.fake.actions();
            for page in 0..pages {
                assert!(world.touch(9, address + page * P, R));
                assert!(world.touch(9, address + (page + 1) * P - 1, RW));
            }
            assert_eq!(world.fake.actions(), actions, "there was a fault");
        }
    });
}

#[test]
fn a_program_can_execute_nothing_there() {
    alone(PLENTY, |world| {
        world.lend(9, 2, A).unwrap();
        assert!(!world.touch(9, A, RX));
        assert!(!world.touch(9, A + P, RX));
        // The Pages around them are not there.
        assert!(!world.touch(9, A - P, R));
        assert!(!world.touch(9, A + 2 * P, R));
    });
}

#[test]
fn the_pages_count_until_unmap() {
    alone(PLENTY, |world| {
        world.lend(9, 3, A).unwrap();
        // Three PageTables.
        assert_eq!(world.used(9), START + 3 + 6);
        world.lend(9, 4, A + LEVEL_1 - 2 * P).unwrap();
        assert_eq!(world.used(9), START + 3 + 6 + 4 + 2);
        world.unmap(9, A, 1).unwrap();
        // The second range needs the first PageTable too.
        assert_eq!(world.used(9), START + 6 + 4 + 2);
        world.unmap(9, A + LEVEL_1, 1).unwrap();
        assert_eq!(world.used(9), START);
    });
}

#[test]
fn the_limit_can_be_reached_and_not_exceeded() {
    alone(START + 6 + 4, |world| {
        world.lend(9, 4, 0).unwrap();
        assert_eq!(world.used(9), 102);
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
        // What it has given back counts for nobody, although nobody can use it either.
        world.unmap(9, A, 4).unwrap();
        world.lend(9, 4, 0).unwrap();
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
    });
    alone(START + 6 + 3, |world| {
        assert_eq!(world.lend(9, 4, 0), Err(Error::LimitReached));
        world.lend(9, 3, 0).unwrap();
    });
}

#[test]
fn unmap_of_a_part_ends_all_of_the_range() {
    for (first, pages) in [(0, 1), (1, 1), (3, 1), (1, 2), (0, 4), (0, 256)] {
        alone(PLENTY, |world| {
            world.lend(9, 4, A).unwrap();
            world.unmap(9, A + first * P, pages).unwrap();
            assert_eq!(world.used(9), START);
            for page in 0..4 {
                assert!(!world.touch(9, A + page * P, R));
            }
            // Doing it twice does no harm.
            world.unmap(9, A + first * P, pages).unwrap();
        });
    }
}

#[test]
fn unmap_leaves_all_other_ranges() {
    alone(PLENTY, |world| {
        world.map(9, A, 2, RW).unwrap();
        world.lend(9, 2, A + 2 * P).unwrap();
        world.lend(9, 2, A + 4 * P).unwrap();
        world.map(9, A + 6 * P, 2, RW).unwrap();
        // The last Page of its own, and one of the first range for a device.
        world.unmap(9, A + P, 2).unwrap();
        let there: Vec<_> = (0..8)
            .map(|page| world.touch(9, A + page * P, RW))
            .collect();
        let expected = [true, false, false, false, true, true, true, true];
        assert_eq!(there, expected);
        assert_eq!(world.used(9), START + 6 + 1 + 2 + 2);
    });
}

#[test]
fn neighbours_are_never_joined() {
    alone(PLENTY, |world| {
        // All with the same access. If they were one range, the middle one would take the others
        // with it.
        world.map(9, A, 1, RW).unwrap();
        for index in 1..4 {
            world.lend(9, 1, A + index * P).unwrap();
        }
        world.map(9, A + 4 * P, 1, RW).unwrap();
        world.unmap(9, A + 2 * P, 1).unwrap();
        for (page, is_there) in [(0, true), (1, true), (2, false), (3, true), (4, true)] {
            assert_eq!(world.touch(9, A + page * P, RW), is_there, "{page}");
        }
    });
}

#[test]
fn they_cannot_be_shared() {
    two(256, |world, _| {
        world.map(9, A, 2, R).unwrap();
        world.lend(9, 4, A + 2 * P).unwrap();
        world.map(9, A + 6 * P, 2, RW).unwrap();
        for access in [R, RW] {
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
    two(256, |world, _| {
        world.map(9, A, 2, RW).unwrap();
        world.lend(9, 4, A + 2 * P).unwrap();
        for (first, pages) in [(2, 4), (3, 1), (0, 3), (5, 1)] {
            let answer = world.fill(12, A, (9, A + first * P), pages, R);
            assert_eq!(answer, Err(Error::NotFound), "{first} {pages}");
        }
        world.fill(12, A, (9, A), 2, R).unwrap();
    });
}

#[test]
fn nothing_can_be_put_where_they_are() {
    two(256, |world, _| {
        world.lend(9, 2, A).unwrap();
        world.map(12, A, 2, RW).unwrap();
        let share = world.share(12, A, 2, RW, 9).unwrap();
        for address in [A - P, A, A + P] {
            assert_eq!(world.map(9, address, 2, R), Err(Error::AlreadyExists));
            let answer = world.map_shared(9, share, address);
            assert_eq!(answer, Err(Error::AlreadyExists));
            let answer = world.fill(9, address, (12, A), 2, R);
            assert_eq!(answer, Err(Error::AlreadyExists));
        }
        // The server chooses the next address behind them.
        assert_eq!(world.map(9, 0, 1, RW), Ok(A + 2 * P));
    });
}

#[test]
fn the_errors_come_in_order() {
    with_ram(256, |world| {
        // 91 Pages are enough for one range of 4, and one more Page. Program 12 has no device.
        for (index, limit) in [(9, 91 + DEVICE), (12, 91)] {
            world.create(index, limit).unwrap();
            world.map(index, A, 1, RW).unwrap();
        }
        world.give_device(9).unwrap();
        let (word_1, word_2) = (Argument::Word1, Argument::Word2);
        let word = Error::InvalidArgument;
        let cases = [
            // How many Pages, before the address and the device.
            (12, [0, 1], word(word_1)),
            (12, [5, 1], word(word_1)),
            (12, [256, 0], word(word_1)),
            (12, [1 << 32 | 1, 0], word(word_1)),
            (12, [u64::MAX, u64::MAX], word(word_1)),
            // The address, before the device.
            (12, [1, 1], word(word_2)),
            (12, [1, A + 1], word(word_2)),
            (12, [1, MAP_START - P], word(word_2)),
            (12, [1, MAP_END], word(word_2)),
            (12, [2, MAP_END - P], word(word_2)),
            (12, [4, MAP_END - 3 * P], word(word_2)),
            (12, [1, u64::MAX - P + 1], word(word_2)),
            // The device, before a place that is in use and the limit.
            (12, [1, A], Error::NotAllowed),
            (12, [4, A + P], Error::NotAllowed),
            (12, [4, 0], Error::NotAllowed),
            // The place, before the limit: 5 Pages and 6 for PageTables would be too much.
            (9, [1, A], Error::AlreadyExists),
            (9, [2, A - P], Error::AlreadyExists),
            (9, [4, A - 3 * P], Error::AlreadyExists),
            // There, it would need PageTables of its own.
            (9, [4, MAP_START], Error::LimitReached),
            (9, [4, MAP_END - 4 * P], Error::LimitReached),
        ];
        for (index, [pages, address], expected) in cases {
            let answer = world.ask(index, DEVICE_PAGES, [pages, address, 0, 0]);
            assert_eq!(answer, Err(expected), "{index}: {pages}, {address:#x}");
        }
        // Next to the other range, it is exactly enough.
        world.lend(9, 4, A + P).unwrap();
        assert_eq!(world.used(9), 91 + DEVICE);
    });
}

#[test]
fn the_first_and_the_last_address_are_valid() {
    alone(PLENTY, |world| {
        world.lend(9, 4, MAP_START).unwrap();
        world.lend(9, 4, MAP_END - 4 * P).unwrap();
        world.lend(9, 1, MAP_END - 5 * P).unwrap();
    });
}

#[test]
fn the_limit_counts_before_the_ram() {
    with_ram(64, |world| {
        world.create(9, 1000).unwrap();
        world.give_device(9).unwrap();
        while world.map(9, 0, 1, RW).is_ok() {}
        assert_eq!(world.lend(9, 1, 0), Err(Error::OutOfMemory));
        let limit = world.used(9);
        world.end(9);
        // The same again, but now the limit is reached at the same moment.
        world.create(9, limit).unwrap();
        world.give_device(9).unwrap();
        while world.used(9) < limit {
            world.map(9, 0, 1, RW).unwrap();
        }
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
    });
}

#[test]
fn the_ram_must_be_free_in_one_piece() {
    two(64, |world, _| {
        world.lend(9, 1, A).unwrap();
        use_all_ram(world);
        for pages in 1..=4 {
            assert_eq!(world.lend(9, pages, 0), Err(Error::OutOfMemory));
        }
        // With the rest of the memory again, all is well.
        world.end(12);
        world.lend(9, 4, 0).unwrap();
    });
}

#[test]
fn a_program_can_have_63_ranges_with_those_it_has_given_back() {
    assert_eq!(MAX_DEVICE_PAGES_RANGES, 63);
    // All at once, each one given back at once, and a mixture.
    for keep in [1, 100, 3] {
        with_ram(500, |world| {
            world.create(9, PLENTY).unwrap();
            let driver = world.give_device(9).unwrap();
            for index in 0..63 {
                let (address, _) = world.lend(9, 1, 0).unwrap();
                if index % keep != 0 || keep == 100 {
                    world.unmap(9, address, 1).unwrap();
                }
            }
            for address in [0, MAP_START] {
                assert_eq!(world.lend(9, 1, address), Err(Error::LimitReached));
            }
            // A place in use still counts first.
            world.map(9, A + LEVEL_1, 1, RW).unwrap();
            let answer = world.lend(9, 1, A + LEVEL_1);
            assert_eq!(answer, Err(Error::AlreadyExists));
            // It does not help to give back the rest.
            world.unmap(9, A, 256).unwrap();
            assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
            // The limit is that of this program, and not of the next one.
            world.end(9);
            world.create(9, PLENTY).unwrap();
            assert_eq!(world.lend(9, 1, 0), Err(Error::NotAllowed));
            let next = world.give_device(9).unwrap();
            world.lend(9, 1, 0).unwrap();
            world.device_is_off(driver).unwrap();
            world.end(9);
            world.device_is_off(next).unwrap();
            world.assert_all_free();
        });
    }
}

#[test]
fn they_are_among_the_128_ranges() {
    with_ram(1000, |world| {
        world.create(9, PLENTY).unwrap();
        world.give_device(9).unwrap();
        // Neighbours with different access are not joined.
        for index in 0..127 {
            let access = if index % 2 == 0 { RW } else { R };
            world.map(9, A + index * P, 1, access).unwrap();
        }
        world.lend(9, 4, 0).unwrap();
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
        assert_eq!(world.map(9, MAP_START, 1, RX), Err(Error::LimitReached));
        // Those that it has given back are no ranges any more.
        world.unmap(9, A + 127 * P, 1).unwrap();
        world.map(9, MAP_START, 1, RX).unwrap();
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
    });
}

#[test]
fn without_a_device_nobody_gets_any() {
    two(256, |world, _| {
        for address in [0, A] {
            for pages in 1..=4 {
                assert_eq!(world.lend(12, pages, address), Err(Error::NotAllowed));
            }
        }
        // The device of the program before at this place is not the one of the next.
        world.end(9);
        world.create(9, PLENTY).unwrap();
        assert_eq!(world.lend(9, 1, 0), Err(Error::NotAllowed));
    });
}

#[test]
fn nobody_gets_the_pages_after_unmap() {
    two(64, |world, driver| {
        let first = world.lend(9, 4, A).unwrap();
        let second = world.lend(9, 2, A + 4 * P).unwrap();
        for page in 0..6 {
            assert!(world.write(9, A + page * P, 42));
        }
        let before = world.memory.free_pages();
        world.unmap(9, A + 3 * P, 2).unwrap();
        // Only the three PageTables are free again.
        assert_eq!(world.memory.free_pages(), before + 6);
        let used = use_all_ram(world);
        let lent = [pages_of(first, 4), pages_of(second, 2)].concat();
        assert!(lent.iter().all(|page| !used.contains(page)));
        // Not even the driver itself gets them again.
        world.end(12);
        while let Ok(third) = world.lend(9, 4, 0) {
            assert!(pages_of(third, 4).iter().all(|page| !lent.contains(page)));
        }
        world.end(9);
        world.device_is_off(driver).unwrap();
        world.assert_all_free();
    });
}

#[test]
fn nobody_gets_the_pages_after_the_end_until_the_device_is_off() {
    two(64, |world, driver| {
        let given_back = world.lend(9, 4, A).unwrap();
        world.unmap(9, A, 1).unwrap();
        let kept = world.lend(9, 4, A).unwrap();
        for page in 0..4 {
            assert!(world.write(9, A + page * P, 42));
        }
        let lent = [pages_of(given_back, 4), pages_of(kept, 4)].concat();
        world.end(9);
        let used = use_all_ram(world);
        assert!(lent.iter().all(|page| !used.contains(page)));
        // All of it is in use, and still the Pages for the device are not there.
        assert_eq!(world.map(12, 0, 1, RW), Err(Error::OutOfMemory));
        assert_eq!(world.memory.free_pages(), 0);

        assert_eq!(world.device_is_off(driver), Ok(8));
        assert_eq!(world.memory.free_pages(), 8);
        // Now they are RAM like any other, and hold nothing of the driver. `use_all_ram` checks
        // that.
        let used = use_all_ram(world);
        assert!(lent.iter().any(|page| used.contains(page)));
        world.end(12);
        world.assert_all_free();
    });
}

#[test]
fn a_device_gets_empty_pages_that_another_one_has_used() {
    two(64, |world, driver| {
        let mut old = Vec::new();
        while let Ok((address, device)) = world.lend(9, 4, 0) {
            for page in 0..4 {
                assert!(world.write(9, address + page * P, 7));
            }
            old.extend(pages_of((address, device), 4));
        }
        world.end(9);
        world.device_is_off(driver).unwrap();
        let next = world.give_device(12).unwrap();
        let mut again = 0;
        // `World::lend` checks that they are empty.
        while let Ok(range) = world.lend(12, 4, 0) {
            again += pages_of(range, 4)
                .iter()
                .filter(|p| old.contains(p))
                .count();
        }
        assert!(again > 0);
        world.end(12);
        world.device_is_off(next).unwrap();
        world.assert_all_free();
    });
}

#[test]
fn device_is_off_frees_only_the_pages_of_this_driver() {
    two(64, |world, first| {
        let second = world.give_device(12).unwrap();
        world.lend(9, 4, 0).unwrap();
        world.lend(12, 4, 0).unwrap();
        world.lend(12, 4, 0).unwrap();
        world.end(9);
        world.end(12);
        let free = world.memory.free_pages();
        assert_eq!(world.device_is_off(second), Ok(8));
        assert_eq!(world.memory.free_pages(), free + 8);
        assert_eq!(world.device_is_off(second), Err(Error::NotFound));
        assert_eq!(world.device_is_off(first), Ok(4));
        world.assert_all_free();
    });
}

#[test]
fn device_is_off_needs_a_program_that_is_gone() {
    two(64, |world, driver| {
        assert_eq!(world.device_is_off(driver), Err(Error::NotAllowed));
        world.lend(9, 1, 0).unwrap();
        assert_eq!(world.device_is_off(driver), Err(Error::NotAllowed));
        assert_eq!(world.device_is_off(driver + 1), Err(Error::NotFound));
        world.end(9);
        world.device_is_off(driver).unwrap();
        assert_eq!(world.device_is_off(driver), Err(Error::NotFound));
    });
}

#[test]
fn a_driver_that_has_used_nothing_frees_nothing() {
    two(64, |world, driver| {
        world.end(9);
        let free = world.memory.free_pages();
        assert_eq!(world.device_is_off(driver), Ok(0));
        assert_eq!(world.memory.free_pages(), free);
    });
}

#[test]
fn at_most_32_programs_can_have_a_device() {
    assert_eq!(MAX_DEVICE_PROGRAMS, 32);
    with_ram(1_000, |world| {
        let mut drivers = Vec::new();
        for index in 0..33 {
            world.create(index, START).unwrap();
        }
        for index in 0..32 {
            drivers.push(world.give_device(index).unwrap());
        }
        assert_eq!(world.give_device(32), Err(Error::LimitReached));
        // That it has one already counts first.
        assert_eq!(world.give_device(3), Err(Error::AlreadyExists));
        assert_eq!(world.give_device_at(32, 0x103), Err(Error::AlreadyExists));
        // The end of a program is not enough.
        world.end(5);
        assert_eq!(world.give_device(32), Err(Error::LimitReached));
        world.device_is_off(drivers[5]).unwrap();
        world.give_device(32).unwrap();
        world.create(5, START).unwrap();
        assert_eq!(world.give_device(5), Err(Error::LimitReached));
    });
}

#[test]
fn a_device_has_one_driver_until_that_one_has_ended_completely() {
    two(256, |world, driver| {
        // A second device for the same program, and the same device for another one.
        assert_eq!(world.give_device_at(9, 7), Err(Error::AlreadyExists));
        assert_eq!(world.give_device_at(12, 0x109), Err(Error::AlreadyExists));
        world.end(9);
        world.ending = Some(driver);
        assert_eq!(world.give_device_at(12, 0x109), Err(Error::AlreadyExists));
        world.ending = None;
        // The device need not be off for the next one, which only resets it.
        let next = world.give_device_at(12, 0x109).unwrap();
        world.end(12);
        world.device_is_off(driver).unwrap();
        world.device_is_off(next).unwrap();
        world.assert_all_free();
    });
}

#[test]
fn a_device_needs_twelve_pages_of_the_limit() {
    with_ram(256, |world| {
        for (index, limit) in [(1, 91), (2, 92)] {
            world.create(index, limit).unwrap();
        }
        assert_eq!(world.give_device(1), Err(Error::LimitReached));
        world.give_device(2).unwrap();
        // That somebody has the device counts first.
        let answer = world.give_device_at(1, 0x102);
        assert_eq!(answer, Err(Error::AlreadyExists));
        assert_eq!(world.map(2, 0, 1, RW), Err(Error::LimitReached));
    });
}
