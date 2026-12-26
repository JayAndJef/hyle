//! `give_device`, `interrupt_message`, `device_is_off` and `pci_area`, and RAM for devices in
//! programs that end.
//!
//! What `device_pages` answers has tests of its own at the memory server. Here, the device
//! comes from the process server, and the Pages have to outlive their program.

use std::vec;

use protocol::Argument;
use protocol::programs::DEVICE_COST;

use super::*;

const PCI_AREA: u64 = 0x2_002b;
const IS_OFF: u64 = 0x2_002d;
const GIVE: u64 = 0x2_0030;
const MESSAGE: u64 = 0x2_0031;

/// What a program with a device counts at first.
const COST: u64 = 80 + DEVICE_COST;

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

/// Makes a program with a device, and starts it.
fn driver(world: &mut World, limit: u64) -> u64 {
    let driver = world.child_with(1, limit);
    let answer = world.ok(1, give_device(driver));
    assert_eq!(answer, Answer::GiveDevice { is_limited: false });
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
    world.ok(1, give_device(child));
    world.ok(1, give_memory(child, 0x8000_0000, 1000));
    world.ok(1, begin(child));
    assert_eq!(world.refused(child, Request::PciArea), Error::NotAllowed);
}

#[test]
fn give_device_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let new = world.child(creator);
    let running = world.spawn(creator, &[]);
    let own = world.child(1);
    let own_running = world.spawn(1, &[]);
    let poor = world.child_with(1, COST - 1);
    let enough = world.child_with(1, COST);
    let word_2 = Error::InvalidArgument(Argument::Word2);
    let cases = [
        // The place, before everything else.
        (creator, 0, 0x1_0000, word_2),
        (1, own_running, u64::MAX, word_2),
        (creator, new, 0x1_0000, word_2),
        // Whose program it is.
        (creator, 0, 1, Error::NotFound),
        (creator, 99, 1, Error::NotFound),
        (creator, own, 1, Error::NotFound),
        (creator, creator, 1, Error::NotFound),
        (1, new, 1, Error::NotFound),
        (1, 1, 1, Error::NotFound),
        (1, u64::MAX, 1, Error::NotFound),
        // Whether it is new, and who asks. Both give the same error, before the limits.
        (creator, running, 1, Error::NotAllowed),
        (1, own_running, 1, Error::NotAllowed),
        (creator, new, 1, Error::NotAllowed),
        // Whether one of the two is taken, before the limit of the program.
        (1, poor, 0x100, Error::AlreadyExists),
        (1, poor, 1, Error::LimitReached),
    ];
    let first = world.child(1);
    world.ok(1, give_device_at(first, 0x100));
    for (program, child, device, expected) in cases {
        let answer = reply(&mut world, program, GIVE, [child, device, 0, 0]);
        assert_eq!(answer, Err(expected), "{program} for {child}");
    }
    assert_eq!(
        reply(&mut world, 1, GIVE, [enough, 0xffff, 0, 0]),
        Ok([0; 4])
    );
    world.ok(1, begin(enough));
    assert_eq!(world.usage(enough), (COST, 0));
    for _ in 0..30 {
        let driver = world.child_with(1, COST);
        world.ok(1, give_device(driver));
    }
    let cases = [
        // What is taken counts before the limit of 32.
        (first, 1, Error::AlreadyExists),
        (first, 0x100, Error::AlreadyExists),
        (own, 0x100, Error::AlreadyExists),
        (own, 1, Error::LimitReached),
    ];
    for (child, device, expected) in cases {
        let answer = reply(&mut world, 1, GIVE, [child, device, 0, 0]);
        assert_eq!(answer, Err(expected), "{child} for {device:#x}");
    }
}

/// A new driver can come before `device_is_off`: the one that resets the device needs it too.
#[test]
fn a_device_gets_a_new_driver_when_the_family_of_the_old_one_is_gone() {
    let mut world = World::in_steps();
    let old = world.child_with(1, 500);
    world.ok(1, give_device_at(old, 24));
    world.ok(1, begin(old));
    let below = world.spawn_with(old, 200);
    let next = world.child_with(1, 200);
    let taken = Error::AlreadyExists;
    assert_eq!(world.refused(1, give_device_at(next, 24)), taken);
    world.ok(1, stop(old));
    let mut steps = 0;
    while world.seen().memory.contains(&old) || world.seen().memory.contains(&below) {
        assert_eq!(world.refused(1, give_device_at(next, 24)), taken);
        world.step();
        steps += 1;
    }
    assert!(steps > 2);
    world.settle();
    world.ok(1, give_device_at(next, 24));
    // Both wait for `device_is_off` now.
    world.ok(1, stop(next));
    world.settle();
    assert_eq!(turn_off(&mut world, old), Ok(0));
    assert_eq!(turn_off(&mut world, next), Ok(0));
}

#[test]
fn interrupt_message_is_for_the_driver_with_the_interrupt() {
    let mut world = World::new();
    let driver = world.child(1);
    world.ok(1, give_device_at(driver, 24));
    for interrupt in [1, 128, 175] {
        world.ok(1, give_interrupt(driver, interrupt));
    }
    world.ok(1, begin(driver));
    let other = world.child(1);
    world.ok(1, give_interrupt(other, 128));
    world.ok(1, begin(other));
    for number in [128, 175] {
        let (address, value) = subject::message_for(number, 24);
        let answer = reply(&mut world, driver, MESSAGE, [number, 0, 0, 0]);
        assert_eq!(answer, Ok([address, value, 0, 0]));
    }
    let word_1 = Error::InvalidArgument(Argument::Word1);
    let cases = [
        // The number, also if it has this interrupt, and before the device.
        (driver, 1, word_1),
        (driver, 127, word_1),
        (driver, 176, word_1),
        (other, 176, word_1),
        // Without the interrupt, without the device, and without both.
        (driver, 129, Error::NotAllowed),
        (other, 128, Error::NotAllowed),
        (1, 128, Error::NotAllowed),
    ];
    for (program, number, expected) in cases {
        let answer = reply(&mut world, program, MESSAGE, [number, 0, 0, 0]);
        assert_eq!(answer, Err(expected), "{program} for {number}");
    }
}

#[test]
fn a_driver_cannot_pass_a_device_on() {
    let mut world = World::new();
    let driver = driver(&mut world, 500);
    let child = world.child(driver);
    let error = world.refused(driver, give_device_at(child, 1));
    assert_eq!(error, Error::NotAllowed);
    world.ok(driver, begin(child));
    assert_eq!(lend(&mut world, child, 1), Err(Error::NotAllowed));
    lend(&mut world, driver, 1).unwrap();
}

#[test]
fn without_a_device_nobody_gets_pages_for_one() {
    let mut world = World::new();
    let other = world.child(1);
    world.ok(1, allow_inspect(other));
    world.ok(1, give_memory(other, 0x8000_0000, 1000));
    world.ok(1, begin(other));
    // `init` can hand devices out, but does not have one.
    for program in [1, other] {
        assert_eq!(lend(&mut world, program, 1), Err(Error::NotAllowed));
    }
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
    // Programs without a device, although most of them have not ended.
    for program in [0, 1, other, ended, 99, u64::MAX] {
        assert_eq!(turn_off(&mut world, program), Err(Error::NotFound));
    }
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotAllowed));
}

#[test]
fn a_device_is_never_off_too_early() {
    let mut world = World::in_steps();
    let driver = world.child_with(1, 300);
    world.ok(1, give_device(driver));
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
    assert_eq!(world.usage(driver), (COST + 6 + 3, 0));
    assert_eq!(world.usage(1), (INIT_PAGES + 200, 200));
    world.memory(driver, unmap(address, 1)).unwrap();
    assert_eq!(world.usage(driver), (COST, 0));
    lend(&mut world, driver, 4).unwrap();
    world.exit(driver, 0);
    assert_eq!(world.usage(1), (INIT_PAGES + 80, 80));
    world.ok(1, wait(driver));
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
    turn_off(&mut world, driver).unwrap();
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
}

#[test]
fn at_most_32_programs_have_or_had_a_device() {
    let mut world = World::new();
    let mut drivers = Vec::new();
    for index in 0..32 {
        let driver = world.child_with(1, COST);
        world.ok(1, give_device(driver));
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
    let error = world.refused(1, give_device(next));
    assert_eq!(error, Error::LimitReached);
    // One that has ended makes room as soon as its device is off, and only once.
    for ended in [drivers[0], drivers[2]] {
        assert_eq!(turn_off(&mut world, ended), Ok(0));
        let child = world.child_with(1, COST);
        world.ok(1, give_device(child));
        let error = world.refused(1, give_device(next));
        assert_eq!(error, Error::LimitReached);
    }
    assert_eq!(turn_off(&mut world, drivers[1]), Err(Error::NotAllowed));
}

#[test]
fn a_program_that_never_ran_has_had_a_device_too() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_device(child));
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

/// A computer with an IOMMU, which cannot limit the device at place 7.
const LIMITED: Computer = Computer {
    iommu: Some(&[7]),
    ..COMPUTER
};

/// What the device at a place reaches, or `None` if it is not connected with anything.
fn reached(world: &World, device: u16) -> Option<Vec<u64>> {
    let reached = world.seen().reached;
    reached
        .get(&device)
        .map(|pages| pages.keys().copied().collect())
}

/// Makes a program with the device at a place, on a computer with an IOMMU, and starts it.
fn limited_driver(world: &mut World, device: u16) -> u64 {
    let driver = world.child_with(1, 300);
    let answer = world.ok(1, give_device_at(driver, device));
    assert_eq!(answer, Answer::GiveDevice { is_limited: true });
    world.ok(1, begin(driver));
    driver
}

#[test]
fn a_limited_device_reaches_only_the_ranges_of_its_driver() {
    let mut world = World::on(LIMITED);
    let before = free(&mut world);
    let driver = limited_driver(&mut world, 24);
    assert_eq!(reached(&world, 24), Some(vec![]));
    let request = device_pages(2, 0);
    let [address, device, 0, 0] = world.memory(driver, request).unwrap() else {
        panic!("words without a meaning");
    };
    // The numbers of the example in `memory-server.md`.
    assert_eq!((address, device), (0x2000_0000_0000, 0x1000_0000));
    assert_eq!(reached(&world, 24), Some(vec![device, device + PAGE_SIZE]));
    let physical = world.seen().reached[&24][&device];
    let users = subject::RamUse::Mapped(vec![(driver, address)]);
    assert_eq!(world.subject.ram_at(physical), users);

    world.memory(driver, unmap(address + PAGE_SIZE, 1)).unwrap();
    assert_eq!(reached(&world, 24), Some(vec![]));
    world.memory(driver, device_pages(4, 0)).unwrap();
    world.ok(1, stop(driver));
    world.ok(1, wait(driver));
    // Everything is free, and nobody had to say that the device is off.
    assert_eq!(reached(&world, 24), None);
    assert_eq!(free(&mut world), before);
    assert_eq!(turn_off(&mut world, driver), Ok(0));
    assert_eq!(turn_off(&mut world, driver), Err(Error::NotFound));
}

#[test]
fn a_limited_device_is_gone_before_any_ram_of_its_driver_is_free() {
    let mut world = World::in_steps_on(LIMITED);
    let driver = limited_driver(&mut world, 24);
    let request = MemoryRequest::Map {
        place: Place::Any(Pages::new(150).unwrap()),
        access: protocol::memory::Access::ReadWrite,
    };
    world.memory(driver, device_pages(4, 0)).unwrap();
    world.memory(driver, request).unwrap();
    world.ok(1, stop(driver));
    let before = free(&mut world);
    // Until then, the device reaches the same as before.
    while reached(&world, 24).is_some() {
        assert_eq!(reached(&world, 24).unwrap().len(), 4);
        assert_eq!(free(&mut world), before);
        world.step();
    }
    world.settle();
    assert_eq!(turn_off(&mut world, driver), Ok(0));
}

#[test]
fn a_restarted_driver_gets_the_same_device_with_nothing_in_it() {
    let mut world = World::on(LIMITED);
    let first = limited_driver(&mut world, 24);
    world.memory(first, device_pages(4, 0)).unwrap();
    world.ok(1, stop(first));
    // The one that resets it, and the next driver.
    let reset = limited_driver(&mut world, 24);
    assert_eq!(reached(&world, 24), Some(vec![]));
    world.ok(1, stop(reset));
    for ended in [first, reset] {
        assert_eq!(turn_off(&mut world, ended), Ok(0));
    }
    let next = limited_driver(&mut world, 24);
    let answer = world.memory(next, device_pages(1, 0)).unwrap();
    assert_eq!(answer[1], 0x1000_0000);
}

#[test]
fn give_device_refuses_what_cannot_be_limited_after_the_limits() {
    let mut world = World::on(LIMITED);
    let poor = world.child_with(1, COST - 1);
    let enough = world.child_with(1, COST);
    limited_driver(&mut world, 24);
    let refused = Error::NotAllowed;
    for (child, device, expected) in [
        (poor, 24, Error::AlreadyExists),
        (poor, 7, Error::LimitReached),
        (enough, 7, refused),
    ] {
        let answer = reply(&mut world, 1, GIVE, [child, device, 0, 0]);
        assert_eq!(answer, Err(expected), "{child} for {device}");
    }
    // It can still have another one.
    let answer = reply(&mut world, 1, GIVE, [enough, 8, 0, 0]);
    assert_eq!(answer, Ok([1, 0, 0, 0]));
}

#[test]
fn give_device_needs_ram_only_with_an_iommu() {
    for (iommu, expected) in [
        (None, Ok([0; 4])),
        (Some(&[7][..]), Err(Error::OutOfMemory)),
    ] {
        let mut world = World::on(Computer {
            pages: 600,
            iommu,
            ..COMPUTER
        });
        let new = world.child_with(1, COST);
        use_all_ram(&mut world);
        // What cannot be limited counts before the RAM.
        if iommu.is_some() {
            let answer = reply(&mut world, 1, GIVE, [new, 7, 0, 0]);
            assert_eq!(answer, Err(Error::NotAllowed));
        }
        assert_eq!(reply(&mut world, 1, GIVE, [new, 24, 0, 0]), expected);
    }
}

#[test]
fn interrupt_message_works_for_a_limited_device() {
    let mut world = World::on(LIMITED);
    let driver = world.child_with(1, 300);
    world.ok(1, give_interrupt(driver, 130));
    world.ok(1, give_device_at(driver, 24));
    world.ok(1, begin(driver));
    // The machine on paper refuses this if the device is not connected.
    let (address, value) = subject::message_for(130, 24);
    let answer = reply(&mut world, driver, MESSAGE, [130, 0, 0, 0]);
    assert_eq!(answer, Ok([address, value, 0, 0]));
}
