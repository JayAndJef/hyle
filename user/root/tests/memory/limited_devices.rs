//! What `docs/spec/memory-server.md` promises about devices that the kernel limits, because the
//! computer has an IOMMU.
//!
//! `World::check` makes sure after every request and every step that a device reaches only ranges
//! of its driver, and that nobody else can use one of these Pages. `World::end` checks that the
//! first step of an end takes the device away.

use protocol::Error;
use protocol::memory::{CHOICE_START, MAX_DEVICE_PAGES_RANGES, PAGE_SIZE};
use protocol::pci::Place;
use root::fake::{ChunkState, Fake};

use crate::world::*;

/// The address where the server starts to choose.
const A: u64 = CHOICE_START;

/// The size of a Page.
const P: u64 = PAGE_SIZE;

/// Where the first range is for a device.
const D: u64 = 0x1000_0000;

/// How far two ranges are apart for a device.
const STEP: u64 = 4 * P;

/// The device that the driver at place 9 has.
const DISK: Place = Place(0x109);

/// Runs a test with a driver at place 9 and another program at place 12. The test gets the number
/// of the driver.
fn limited(chunks: usize, test: impl FnOnce(&mut World, u64)) {
    with_iommu(chunks, &[], |world| {
        world.create(9, PLENTY).unwrap();
        world.create(12, PLENTY).unwrap();
        world.befriend(9, 12);
        let driver = world.give_device(9).unwrap();
        test(world, driver);
    });
}

/// Returns the addresses that a device reaches.
fn reached(world: &World, device: Place) -> Vec<u64> {
    let pages = world.fake.reached(device);
    pages.map(|(address, _)| address).collect()
}

/// Maps Pages in program 12 until no RAM is free, and returns how many it has got.
fn use_all_ram(world: &mut World) -> u64 {
    let mut count = 0;
    for pages in [64, 4, 1] {
        while world.map(12, 0, pages, RW).is_ok() {
            count += pages;
        }
    }
    count
}

#[test]
fn each_range_has_an_address_of_its_own() {
    limited(256, |world, _| {
        for (pages, number) in [(1, 0), (4, 1), (2, 2), (3, 3)] {
            let (_, device) = world.lend(9, pages, 0).unwrap();
            assert_eq!(device, D + number * STEP);
        }
        let expected = [0, 4, 5, 6, 7, 8, 9, 12, 13, 14].map(|page| D + page * P);
        assert_eq!(reached(world, DISK), expected);
    });
}

#[test]
fn a_new_range_gets_the_lowest_address_that_is_free() {
    limited(256, |world, _| {
        for number in 0..4 {
            let answer = world.lend(9, 1, A + number * STEP);
            assert_eq!(answer, Ok((A + number * STEP, D + number * STEP)));
        }
        for number in [2, 1] {
            world.unmap(9, A + number * STEP, 1).unwrap();
        }
        for expected in [1, 2, 4] {
            let (_, device) = world.lend(9, 4, 0).unwrap();
            assert_eq!(device, D + expected * STEP);
        }
    });
}

#[test]
fn all_devices_have_the_same_addresses_and_other_pages() {
    limited(256, |world, _| {
        world.give_device(12).unwrap();
        let (_, first) = world.lend(9, 4, 0).unwrap();
        let (_, second) = world.lend(12, 4, 0).unwrap();
        assert_eq!((first, second), (D, D));
        for page in 0..4 {
            let address = D + page * P;
            assert_ne!(
                world.device_frame(9, address),
                world.device_frame(12, address)
            );
        }
        // The end of one changes nothing for the other.
        world.end(9);
        assert_eq!(reached(world, Place(0x10c)).len(), 4);
    });
}

#[test]
fn a_program_can_have_63_ranges_at_once() {
    limited(500, |world, driver| {
        for number in 0..MAX_DEVICE_PAGES_RANGES {
            let (_, device) = world.lend(9, 4, A + number * STEP).unwrap();
            assert_eq!(device, D + number * STEP);
        }
        for address in [0, A + 100 * STEP] {
            assert_eq!(world.lend(9, 1, address), Err(Error::LimitReached));
        }
        // Those that are gone do not count.
        for number in [62, 0, 31] {
            world.unmap(9, A + number * STEP, 1).unwrap();
            assert_eq!(world.lend(9, 4, 0).unwrap().1, D + number * STEP);
            assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
        }
        world.end(9);
        world.end(12);
        world.assert_all_free();
        assert_eq!(world.device_is_off(driver), Ok(0));
    });
}

#[test]
fn a_program_can_have_any_number_one_after_the_other() {
    limited(64, |world, _| {
        let free = world.memory.free_pages();
        for _ in 0..200 {
            let (address, device) = world.lend(9, 3, 0).unwrap();
            assert_eq!(device, D);
            world.unmap(9, address + P, 1).unwrap();
            assert_eq!(world.memory.free_pages(), free);
        }
    });
}

#[test]
fn unmap_takes_the_pages_from_the_device_at_once() {
    limited(64, |world, _| {
        world.lend(9, 4, A).unwrap();
        world.lend(9, 2, A + 4 * P).unwrap();
        assert!(world.write(9, A, 42));
        let free = world.memory.free_pages();
        // One Page is enough to end the range.
        world.unmap(9, A + 3 * P, 1).unwrap();
        assert_eq!(reached(world, DISK), [D + STEP, D + STEP + P]);
        assert_eq!(world.memory.free_pages(), free + 4);
        // Others get them, and `World::check` sees that the device does not reach them.
        let free = world.memory.free_pages();
        assert!(use_all_ram(world) > free / 2);
        assert_eq!(world.memory.free_pages(), 0);
        assert_eq!(reached(world, DISK), [D + STEP, D + STEP + P]);
    });
}

#[test]
fn the_end_frees_everything_without_device_is_off() {
    limited(64, |world, driver| {
        for _ in 0..3 {
            world.lend(9, 4, 0).unwrap();
        }
        world.end(9);
        assert_eq!(world.fake.connected().count(), 0);
        assert_eq!(world.device_is_off(driver + 1), Err(Error::NotFound));
        world.end(12);
        world.assert_all_free();
        // The note is still there until somebody says so, and there is nothing to free.
        assert_eq!(world.device_is_off(driver), Ok(0));
        assert_eq!(world.device_is_off(driver), Err(Error::NotFound));
    });
}

#[test]
fn the_next_driver_starts_with_nothing() {
    limited(64, |world, driver| {
        world.lend(9, 4, 0).unwrap();
        world.end(9);
        // It can have the device before `device_is_off`, to reset it.
        let next = world.give_device_at(12, DISK.0).unwrap();
        assert_eq!(reached(world, DISK), []);
        assert_eq!(world.device_is_off(driver), Ok(0));
        assert_eq!(world.lend(12, 1, 0).unwrap().1, D);
        world.end(12);
        world.device_is_off(next).unwrap();
        world.assert_all_free();
    });
}

#[test]
fn a_device_takes_twelve_pages_of_ram() {
    with_iommu(64, &[], |world| {
        world.create(9, PLENTY).unwrap();
        let free = world.memory.free_pages();
        world.give_device(9).unwrap();
        assert_eq!(world.memory.free_pages(), free - DEVICE);
        let chunks = world.fake.chunks().iter();
        let tables = chunks.filter(|state| **state == ChunkState::CopyTable);
        assert_eq!(tables.count(), 1);
    });
    // Without an IOMMU they only count.
    with_ram(64, |world| {
        world.create(9, PLENTY).unwrap();
        let free = world.memory.free_pages();
        world.give_device(9).unwrap();
        assert_eq!(world.memory.free_pages(), free);
    });
}

#[test]
fn without_enough_ram_no_device_is_given() {
    with_iommu(64, &[], |world| {
        world.create(9, PLENTY).unwrap();
        world.create(12, PLENTY).unwrap();
        use_all_ram(world);
        assert_eq!(world.give_device(9), Err(Error::OutOfMemory));
        // Three chunks are enough. Two are not.
        let start = A;
        let mut free = 0;
        while world.give_device(9).is_err() {
            assert!(world.memory.free_pages() < 16, "enough for a device");
            world.unmap(12, start + free * P, 1).unwrap();
            free += 1;
        }
        assert!(free >= DEVICE);
        assert_eq!(world.fake.connected().collect::<Vec<_>>(), [DISK]);
    });
}

#[test]
fn a_device_that_cannot_be_limited_is_given_to_nobody() {
    with_iommu(64, &[7], |world| {
        world.create(9, PLENTY).unwrap();
        assert_eq!(world.give_device_at(9, 7), Err(Error::NotAllowed));
        // The program can still get another one.
        world.give_device(9).unwrap();
    });
    with_ram(64, |world| {
        world.create(9, PLENTY).unwrap();
        world.give_device_at(9, 7).unwrap();
    });
}

#[test]
fn the_errors_of_give_device_come_in_order() {
    with_iommu(600, &[7], |world| {
        for index in 0..16 {
            world.create(index, PLENTY).unwrap();
        }
        // Enough for the program, but not for a device.
        world.create(20, 91).unwrap();
        world.create(21, 92).unwrap();
        world.create(22, PLENTY).unwrap();
        // The program has a device already, before a device that is not possible.
        world.give_device(0).unwrap();
        assert_eq!(world.give_device_at(0, 7), Err(Error::AlreadyExists));
        // The limit, before that too.
        assert_eq!(world.give_device_at(20, 7), Err(Error::LimitReached));
        assert_eq!(world.give_device_at(21, 7), Err(Error::NotAllowed));
        // All of these come before the RAM.
        while world.map(22, 0, 1, RW).is_ok() {}
        assert_eq!(world.give_device_at(0, 7), Err(Error::AlreadyExists));
        assert_eq!(world.give_device_at(21, 0x100), Err(Error::AlreadyExists));
        assert_eq!(world.give_device_at(20, 1), Err(Error::LimitReached));
        assert_eq!(world.give_device_at(21, 7), Err(Error::NotAllowed));
        assert_eq!(world.give_device_at(21, 1), Err(Error::OutOfMemory));
        world.end(22);
        // Sixteen programs, before a device that is not possible.
        for index in 1..16 {
            world.give_device(index).unwrap();
        }
        assert_eq!(world.give_device_at(21, 7), Err(Error::LimitReached));
        // Notes of programs that are gone count until the device is off.
        world.end(3);
        assert_eq!(world.give_device_at(21, 1), Err(Error::LimitReached));
    });
}

#[test]
fn the_limits_of_a_program_are_the_same_with_and_without_an_iommu() {
    with_both(256, |world| {
        world.create(9, 80 + DEVICE + 6 + 4).unwrap();
        world.give_device(9).unwrap();
        world.lend(9, 4, 0).unwrap();
        assert_eq!(world.lend(9, 1, 0), Err(Error::LimitReached));
        assert_eq!(world.used(9), 80 + DEVICE + 6 + 4);
    });
}

#[test]
fn the_ram_of_other_ranges_never_reaches_the_device() {
    limited(256, |world, _| {
        world.map(9, A, 4, RW).unwrap();
        world.lend(9, 1, A + 4 * P).unwrap();
        for page in 0..5 {
            assert!(world.write(9, A + page * P, 1));
        }
        assert_eq!(reached(world, DISK), [D]);
        let frame = world.device_frame(9, D).unwrap();
        // Also not what is left of the chunk, which is in use with the range.
        let chunk = Fake::address_of(frame) / STEP;
        for page in 0..4 {
            let own = world.fake.reach(at(9), A + page * P, R).unwrap();
            assert_ne!(Fake::address_of(own) / STEP, chunk);
        }
    });
}

/// The first step takes the device away and frees its 12 Pages. `World::end` checks that no step
/// frees more than 256, so this one has to leave the rest to the next.
#[test]
fn the_step_that_takes_the_device_away_does_not_do_too_much() {
    // With some of these numbers, everything else would fit into one step.
    for pages in 150..=180 {
        with_iommu(100, &[], |world| {
            world.create(9, PLENTY).unwrap();
            let driver = world.give_device(9).unwrap();
            world.map(9, 0, pages, RW).unwrap();
            world.end(9);
            world.device_is_off(driver).unwrap();
            world.assert_all_free();
        });
    }
}
