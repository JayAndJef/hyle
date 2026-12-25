//! `allow_device_pages`, `device_is_off` and `pci_area`, and RAM for devices in programs that end.
//!
//! What `device_pages` answers has tests of its own at the memory server. Here, the permission
//! comes from the process server, and the Pages have to outlive their program.

use std::vec;

use super::*;

const PCI_AREA: u64 = 0x2_002b;
const ALLOW: u64 = 0x2_002c;
const IS_OFF: u64 = 0x2_002d;

/// The most Pages of RAM for one range.
const MOST: u64 = 4;

/// Sends a request with these words. If it fails, nothing may change.
fn reply(world: &mut World, program: u64, label: u64, words: [u64; 4]) -> Result<[u64; 4], Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, label, words);
    match Error::decode(&answer) {
        Some(error) => {
            let after = (world.subject.notes(), world.seen());
            assert!(before == after, "it changes something");
            Err(error)
        }
        None => Ok(answer.words),
    }
}

/// Sends `device_is_off` as `init`.
fn turn_off(world: &mut World, program: u64) -> Result<u64, Error> {
    let [pages, zeros @ ..] = reply(world, 1, IS_OFF, [program, 0, 0, 0])?;
    assert_eq!(zeros, [0; 3]);
    Ok(pages)
}

/// Makes a program that may have RAM for a device, and starts it.
fn driver(world: &mut World, limit: u64) -> u64 {
    let driver = world.child_with(1, limit);
    let answer = world.ok(1, allow_device_pages(driver));
    assert_eq!(answer, Answer::AllowDevicePages);
    world.ok(1, begin(driver));
    driver
}

/// Asks for RAM for a device at any address. Returns the address, and the one for the device.
fn lend(world: &mut World, program: u64, pages: u64) -> Result<(u64, u64), Error> {
    let answer = world.memory(program, device_pages(pages, 0))?;
    let [address, device, zeros @ ..] = answer;
    assert_eq!(zeros, [0; 2]);
    for offset in (0..pages).map(|page| page * PAGE_SIZE) {
        let users = vec![(program, address + offset)];
        let found = world.subject.ram_at(device + offset);
        assert_eq!(found, subject::RamUse::Mapped(users));
    }
    Ok((address, device))
}

/// How many Pages are free, as `memory` says.
fn free(world: &mut World) -> u64 {
    let [_, free, ..] = reply(world, 1, 0x2_0028, [0; 4]).unwrap();
    assert_eq!(free, world.seen().free);
    free
}

/// Whether nobody can use one of these Pages, and nothing else is made of them.
fn is_unused(world: &World, device: u64, pages: u64) -> bool {
    let mut pages = (0..pages).map(|page| device + page * PAGE_SIZE);
    pages.all(|page| world.subject.ram_at(page) == subject::RamUse::Unmapped)
}

/// Creates a program that uses all RAM, and returns its number. Each Page has to be empty at
/// first.
fn use_all_ram(world: &mut World) -> u64 {
    let user = world.spawn_with(1, 4000);
    for pages in [64, 1] {
        let request = MemoryRequest::Map {
            place: Place::Any(Pages::new(pages).unwrap()),
            access: protocol::memory::Access::ReadWrite,
        };
        while let Ok([address, ..]) = world.memory(user, request) {
            for page in (0..pages).map(|page| address + page * PAGE_SIZE) {
                world.fault(user, [14, page, 6, START]);
                assert_eq!(world.resumed(), [user]);
                assert_eq!(world.subject.read(user, page), Some(0));
            }
        }
    }
    assert_eq!(world.refused(1, create(80, 0)), Error::OutOfMemory);
    user
}

#[test]
fn pci_area_says_where_the_settings_are() {
    let mut world = World::new();
    let answer = reply(&mut world, 1, PCI_AREA, [0; 4]);
    assert_eq!(answer, Ok([0xb000_0000, 2, 64, 0]));
    let area = Some(PCI);
    assert_eq!(world.ok(1, Request::PciArea), Answer::PciArea { area });

    // The largest area, from bus 0 on.
    let area = PciArea {
        address: DeviceAddress::new((1 << 47) - (256 << 20)).unwrap(),
        first_bus: 0,
        bus_count: 256,
    };
    let mut world = World::on(Computer {
        pci: Some(area),
        ..COMPUTER
    });
    let answer = reply(&mut world, 1, PCI_AREA, [0; 4]);
    assert_eq!(answer, Ok([(1 << 47) - (256 << 20), 0, 256, 0]));
}

#[test]
fn without_an_area_all_words_are_0() {
    let mut world = World::on(Computer {
        pci: None,
        ..COMPUTER
    });
    assert_eq!(reply(&mut world, 1, PCI_AREA, [0; 4]), Ok([0; 4]));
    let area = None;
    assert_eq!(world.ok(1, Request::PciArea), Answer::PciArea { area });
    // Others do not learn that there is none.
    let child = world.spawn(1, &[]);
    assert_eq!(world.refused(child, Request::PciArea), Error::NotAllowed);
}

#[test]
fn only_init_can_ask_for_the_area() {
    let mut world = World::new();
    let child = world.child(1);
    // No other permission helps.
    world.ok(1, allow_inspect(child));
    world.ok(1, allow_device_pages(child));
    world.ok(1, give_memory(child, 0x8000_0000, 1000));
    world.ok(1, begin(child));
    assert_eq!(world.refused(child, Request::PciArea), Error::NotAllowed);
}

#[test]
fn allow_device_pages_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let new = world.child(creator);
    let running = world.spawn(creator, &[]);
    let own = world.child(1);
    let own_running = world.spawn(1, &[]);
    for _ in 0..16 {
        let driver = world.child_with(1, 80);
        world.ok(1, allow_device_pages(driver));
    }
    let cases = [
        // Whose program it is.
        (creator, 0, Error::NotFound),
        (creator, 99, Error::NotFound),
        (creator, own, Error::NotFound),
        (creator, creator, Error::NotFound),
        (1, new, Error::NotFound),
        (1, 1, Error::NotFound),
        (1, u64::MAX, Error::NotFound),
        // Whether it is new, and who asks. Both give the same error, before the limit.
        (creator, running, Error::NotAllowed),
        (1, own_running, Error::NotAllowed),
        (creator, new, Error::NotAllowed),
        // 16 others have the permission.
        (1, own, Error::LimitReached),
    ];
    for (program, words, expected) in cases {
        let answer = reply(&mut world, program, ALLOW, [words, 0, 0, 0]);
        assert_eq!(answer, Err(expected), "{program} for {words}");
    }
}

#[test]
fn a_driver_cannot_pass_the_permission_on() {
    let mut world = World::new();
    let driver = driver(&mut world, 500);
    let child = world.child(driver);
    let error = world.refused(driver, allow_device_pages(child));
    assert_eq!(error, Error::NotAllowed);
    world.ok(driver, begin(child));
    assert_eq!(lend(&mut world, child, 1), Err(Error::NotAllowed));
    lend(&mut world, driver, 1).unwrap();
}

#[test]
fn without_the_permission_nobody_gets_pages_for_a_device() {
    let mut world = World::new();
    let other = world.child(1);
    world.ok(1, allow_inspect(other));
    world.ok(1, give_memory(other, 0x8000_0000, 1000));
    world.ok(1, begin(other));
    // `init` can hand it out, but does not have it.
    for program in [1, other] {
        assert_eq!(lend(&mut world, program, 1), Err(Error::NotAllowed));
    }
}

#[test]
fn a_second_permission_changes_nothing() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, allow_device_pages(child));
    let seen = world.seen();
    for _ in 0..20 {
        world.ok(1, allow_device_pages(child));
    }
    assert_eq!(world.seen(), seen);
    // It counts once among the 16.
    for _ in 0..15 {
        let other = world.child_with(1, 80);
        world.ok(1, allow_device_pages(other));
    }
    // Also when no other program could get it.
    world.ok(1, allow_device_pages(child));
    world.ok(1, begin(child));
    lend(&mut world, child, 1).unwrap();
    world.ok(1, stop(child));
    assert_eq!(turn_off(&mut world, child), Ok(1));
    assert_eq!(turn_off(&mut world, child), Err(Error::NotFound));
}

#[test]
fn device_is_off_has_its_errors_in_order() {
    let mut world = World::new();
    let driver = driver(&mut world, 200);
    let other = world.spawn(1, &[]);
    let ended = world.spawn(1, &[]);
    world.ok(1, stop(ended));
    // Who asks, also about itself and about nobody.
    for program in [0, 1, driver, other, 99, u64::MAX] {
        for who in [driver, other] {
            let answer = reply(&mut world, who, IS_OFF, [program, 0, 0, 0]);
            assert_eq!(answer, Err(Error::NotAllowed), "{who} for {program}");
        }
    }
    // Programs without the permission, although most of them have not ended.
    for program in [0, 1, other, ended, 99, u64::MAX] {
        assert_eq!(turn_off(&mut world, program), Err(Error::NotFound));
    }
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
}

#[test]
fn a_device_is_never_off_too_early() {
    let mut world = World::in_steps();
    let driver = world.child_with(1, 300);
    world.ok(1, allow_device_pages(driver));
    // While it is new, while it runs, and while it ends.
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
    world.ok(1, begin(driver));
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
    let (_, device) = lend(&mut world, driver, 4).unwrap();
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
    world.ok(1, stop(driver));
    while world.seen().memory.contains(&driver) {
        assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
        world.step();
    }
    world.settle();
    assert!(is_unused(&world, device, 4));
    assert_eq!(turn_off(&mut world, driver), Ok(4));
}

/// The page says "it has not ended yet, with all that belongs to it", and a program has ended
/// when its whole family is gone. This test looks at the memory of the family. The state that
/// `next_program` returns has a test of its own.
#[test]
fn a_device_is_not_off_while_the_family_of_its_driver_is_there() {
    // At first, a child, a grandchild, or nobody has ended by itself, and some steps are done.
    for (first, steps) in [
        (None, 0),
        (Some(1), 1),
        (Some(1), 9),
        (Some(2), 1),
        (Some(2), 9),
    ] {
        let mut world = World::in_steps();
        let driver = driver(&mut world, 2500);
        let child = world.spawn_with(driver, 1500);
        let family = [
            driver,
            child,
            world.spawn_with(child, 600),
            world.spawn_with(child, 300),
        ];
        // The end of this one takes several steps.
        let request = MemoryRequest::Map {
            place: Place::Any(Pages::new(256).unwrap()),
            access: protocol::memory::Access::ReadWrite,
        };
        world.memory(family[2], request).unwrap();
        let (_, device) = lend(&mut world, driver, 4).unwrap();
        if let Some(first) = first {
            world.exit(family[first], 0);
            for _ in 0..steps {
                assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
                world.step();
            }
        }
        world.ok(1, stop(driver));
        let is_there = |world: &World| {
            let seen = world.seen();
            family.iter().any(|member| seen.memory.contains(member))
        };
        while is_there(&world) {
            assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
            world.step();
        }
        world.settle();
        assert!(is_unused(&world, device, 4));
        assert_eq!(turn_off(&mut world, driver), Ok(4));
    }
}

/// A program is Ending until everything that belongs to it is gone, and then Ended. So these two
/// answers have to agree at every step.
#[test]
fn a_device_is_not_off_while_its_driver_is_ending() {
    let mut world = World::in_steps();
    let driver = driver(&mut world, 200);
    lend(&mut world, driver, 4).unwrap();
    world.ok(1, stop(driver));
    loop {
        // 3 means Ending, and 4 means Ended.
        let next = reply(&mut world, 1, 0x2_0026, [driver - 1, 0, 0, 0]);
        let [program, state, ..] = next.unwrap();
        assert_eq!(program, driver);
        let answer = turn_off(&mut world, driver);
        if state == 4 {
            assert_eq!(answer, Ok(4));
            break;
        }
        assert_eq!(state, 3);
        assert_eq!(answer, Err(Error::NotAllowed), "it is still Ending");
        world.step();
    }
}

#[test]
fn a_device_can_be_off_before_and_after_wait() {
    for asks_first in [true, false] {
        let mut world = World::new();
        let before = free(&mut world);
        let driver = driver(&mut world, 200);
        lend(&mut world, driver, 4).unwrap();
        lend(&mut world, driver, 4).unwrap();
        world.exit(driver, 0);
        if asks_first {
            world.ok(1, wait(driver));
        }
        // Until then, `memory` shows them as used.
        assert_eq!(free(&mut world), before - 8);
        assert_eq!(turn_off(&mut world, driver), Ok(8));
        assert_eq!(free(&mut world), before);
        // Once is enough, also if the result is still there.
        assert_eq!(turn_off(&mut world, driver), Err(Error::NotFound));
        if !asks_first {
            world.ok(1, wait(driver));
            assert_eq!(turn_off(&mut world, driver), Err(Error::NotFound));
        }
    }
}

#[test]
fn a_device_can_write_after_its_driver_has_ended() {
    // In each way in which a program can end.
    for how in 0..3 {
        // Little RAM, so that a program can use all of it.
        let mut world = World::on(Computer {
            pages: 600,
            ..COMPUTER
        });
        let driver = driver(&mut world, 200);
        let (old_address, old) = lend(&mut world, driver, 4).unwrap();
        world.memory(driver, unmap(old_address, 1)).unwrap();
        let (address, new) = lend(&mut world, driver, 4).unwrap();
        for page in 0..4 {
            assert!(world.subject.write(driver, address + page * PAGE_SIZE, 42));
        }
        match how {
            0 => world.exit(driver, 0),
            1 => world.crash(driver),
            _ => assert_eq!(world.ok(1, stop(driver)), Answer::Stop),
        }
        world.ok(1, wait(driver));

        // Nobody gets one of these Pages, even if no other RAM is left.
        let user = use_all_ram(&mut world);
        assert!(is_unused(&world, old, 4) && is_unused(&world, new, 4));
        assert_eq!(free(&mut world), 0);
        assert_eq!(turn_off(&mut world, driver), Ok(8));
        assert_eq!(free(&mut world), 8);
        world.ok(1, stop(user));
        // Now somebody does, and finds only zeros.
        use_all_ram(&mut world);
        assert!(!is_unused(&world, old, 4) && !is_unused(&world, new, 4));
    }
}

#[test]
fn the_pages_count_for_the_driver_and_afterwards_for_nobody() {
    let mut world = World::new();
    let driver = driver(&mut world, 200);
    let (address, _) = lend(&mut world, driver, 3).unwrap();
    // Three PageTables.
    assert_eq!(world.usage(driver), (80 + 6 + 3, 0));
    assert_eq!(world.usage(1), (INIT_PAGES + 200, 200));
    world.memory(driver, unmap(address, 1)).unwrap();
    assert_eq!(world.usage(driver), (80, 0));
    lend(&mut world, driver, 4).unwrap();
    world.exit(driver, 0);
    assert_eq!(world.usage(1), (INIT_PAGES + 80, 80));
    world.ok(1, wait(driver));
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
    turn_off(&mut world, driver).unwrap();
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
}

#[test]
fn sixteen_programs_have_or_had_the_permission() {
    let mut world = World::new();
    let mut drivers = Vec::new();
    for index in 0..16 {
        let driver = world.child_with(1, 80);
        world.ok(1, allow_device_pages(driver));
        // Some have ended, with and without a result, and some have never run.
        if index % 2 == 0 {
            world.ok(1, stop(driver));
        }
        if index % 4 == 0 {
            world.ok(1, wait(driver));
        }
        drivers.push(driver);
    }
    let next = world.child(1);
    let error = world.refused(1, allow_device_pages(next));
    assert_eq!(error, Error::LimitReached);
    // One that has ended makes room as soon as its device is off, and only once.
    for ended in [drivers[0], drivers[2]] {
        assert_eq!(turn_off(&mut world, ended), Ok(0));
        let child = world.child_with(1, 80);
        world.ok(1, allow_device_pages(child));
        let error = world.refused(1, allow_device_pages(next));
        assert_eq!(error, Error::LimitReached);
    }
    assert_eq!(turn_off(&mut world, drivers[1]), Err(Error::NotAllowed));
}

#[test]
fn a_program_that_never_ran_has_had_the_permission_too() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, allow_device_pages(child));
    world.ok(1, stop(child));
    world.ok(1, wait(child));
    assert_eq!(turn_off(&mut world, child), Ok(0));
    assert_eq!(turn_off(&mut world, child), Err(Error::NotFound));
}

#[test]
fn the_next_program_at_this_place_has_nothing_of_the_driver() {
    // With two places, the next program gets that of the one before.
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    let first = driver(&mut world, 200);
    let (_, device) = lend(&mut world, first, 4).unwrap();
    world.ok(1, stop(first));
    world.ok(1, wait(first));
    let second = world.spawn_with(1, 200);
    assert_eq!(lend(&mut world, second, 1), Err(Error::NotAllowed));
    assert_eq!(turn_off(&mut world, second), Err(Error::NotFound));
    world.ok(1, stop(second));
    world.ok(1, wait(second));

    // Another driver has its own Pages, and does not end those of the first one.
    let third = driver(&mut world, 200);
    let (_, other) = lend(&mut world, third, 4).unwrap();
    assert!(device.abs_diff(other) >= MOST * PAGE_SIZE);
    assert_eq!(turn_off(&mut world, third), Err(Error::NotAllowed));
    assert_eq!(turn_off(&mut world, first), Ok(4));
    assert!(!is_unused(&world, other, 4));
    world.ok(1, stop(third));
    assert_eq!(turn_off(&mut world, third), Ok(4));
}

#[test]
fn the_pages_are_not_free_after_the_end_of_init() {
    let mut world = World::in_steps();
    let driver = driver(&mut world, 200);
    let (_, device) = lend(&mut world, driver, 4).unwrap();
    world.handle(Badge::Request(number(1)), EXIT.encode(), None);
    world.settle();
    // Nobody can say any more that the device is off.
    assert!(is_unused(&world, device, 4));
    assert_eq!(world.seen().free, COMPUTER.pages - 4);
}
