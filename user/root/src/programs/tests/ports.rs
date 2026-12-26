//! `give_ports`.

use protocol::Argument;

use super::*;

const PORTS: u64 = 0x2_001f;

fn error_of(world: &mut World, program: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let error = Error::decode(&world.send(program, PORTS, words));
    let after = (world.subject.notes(), world.seen());
    assert!(error.is_none() || before == after, "it changes something");
    error
}

#[test]
fn a_new_program_gets_ports_until_it_ends() {
    let mut world = World::new();
    let child = world.child(1);
    assert_eq!(world.ok(1, give_ports(child, 0x3f8, 8)), Answer::GivePorts);
    assert_eq!(world.seen().ports[&child], (0x3f8, 8));
    world.ok(1, begin(child));
    assert_eq!(world.seen().ports[&child], (0x3f8, 8));
    world.ok(1, stop(child));
    assert!(world.seen().ports.is_empty());
    // They are taken back with the other capabilities, before anything is destroyed.
    let events = &world.events;
    let at = |wanted| events.iter().position(|event| *event == wanted).unwrap();
    assert!(at(Event::StopThread(child)) < at(Event::TakePorts(child)));
    assert!(at(Event::TakePorts(child)) < at(Event::DestroyObjects(child)));
}

#[test]
fn a_program_that_never_ran_loses_its_ports_too() {
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
    let child = world.child(1);
    world.ok(1, give_ports(child, 0, 1));
    world.ok(1, stop(creator));
    assert_eq!(world.seen().ports.len(), 1);
    world.ok(1, stop(child));
    assert!(world.seen().ports.is_empty());
}

#[test]
fn ports_can_be_at_both_ends_of_the_range() {
    let mut world = World::new();
    let ranges = [
        (0, 1),
        (0, 65_536),
        (65_535, 1),
        (65_534, 2),
        (1, 65_535),
        (0, 65_535),
    ];
    for (first, count) in ranges {
        let child = world.child(1);
        let answer = error_of(&mut world, 1, [child, first, count, 0]);
        assert_eq!(answer, None, "{first} {count}");
        assert_eq!(world.seen().ports[&child], (first, count));
        world.ok(1, stop(child));
    }
    let child = world.child(1);
    let wrong = [
        (65_536, 1, Argument::Word2),
        // Both are wrong, and the first one counts.
        (65_536, 0, Argument::Word2),
        (u64::MAX, u64::MAX, Argument::Word2),
        (1 << 32, 1, Argument::Word2),
        (0, 0, Argument::Word3),
        (65_535, 0, Argument::Word3),
        (0, 65_537, Argument::Word3),
        (65_535, 2, Argument::Word3),
        (1, 65_536, Argument::Word3),
        // These would be fine with 64 or 16 bits.
        (1, u64::MAX, Argument::Word3),
        (0, 0x1_0001_0000, Argument::Word3),
    ];
    for (first, count, argument) in wrong {
        let answer = error_of(&mut world, 1, [child, first, count, 0]);
        let expected = Error::InvalidArgument(argument);
        assert_eq!(answer, Some(expected), "{first} {count}");
    }
}

#[test]
fn give_ports_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let own = world.child(1);
    world.ok(1, give_ports(own, 0x60, 1));
    let cases = [
        // The words count first, also for somebody other than `init`.
        (
            creator,
            [99, 65_536, 0, 0],
            Error::InvalidArgument(Argument::Word2),
        ),
        (
            creator,
            [99, 0, 0, 0],
            Error::InvalidArgument(Argument::Word3),
        ),
        // Then whose program it is, and whether it is new.
        (creator, [99, 0, 1, 0], Error::NotFound),
        (creator, [own, 0, 1, 0], Error::NotFound),
        (1, [new, 0, 1, 0], Error::NotFound),
        (1, [1, 0, 1, 0], Error::NotFound),
        (creator, [running, 0, 1, 0], Error::NotAllowed),
        (1, [own_running, 0, 1, 0], Error::NotAllowed),
        // Only `init` can do it.
        (creator, [new, 0, 1, 0], Error::NotAllowed),
        // Twice, also with the same ports.
        (1, [own, 0x64, 1, 0], Error::AlreadyExists),
        (1, [own, 0x60, 1, 0], Error::AlreadyExists),
    ];
    for (program, words, expected) in cases {
        let error = error_of(&mut world, program, words);
        assert_eq!(error, Some(expected), "{program} {words:?}");
    }
    assert_eq!(world.seen().ports[&own], (0x60, 1));
    // It is not new any more.
    world.ok(1, begin(own));
    let error = error_of(&mut world, 1, [own, 0x64, 1, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}

#[test]
fn a_program_with_ports_cannot_pass_them_on() {
    let mut world = World::new();
    let driver = world.child_with(1, 300);
    world.ok(1, give_ports(driver, 0x3f8, 8));
    world.ok(1, begin(driver));
    let child = world.child(driver);
    let error = error_of(&mut world, driver, [child, 0x3f8, 8, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}

#[test]
fn two_programs_can_get_the_same_ports() {
    let mut world = World::new();
    let children = [world.child(1), world.child(1)];
    for child in children {
        world.ok(1, give_ports(child, 0x3f8, 8));
    }
    world.ok(1, stop(children[0]));
    assert_eq!(world.seen().ports[&children[1]], (0x3f8, 8));
}

const MORE_PORTS: u64 = 0x2_0036;

/// Sends `give_more_ports`, which must change nothing if it fails.
fn more_error(world: &mut World, program: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let error = Error::decode(&world.send(program, MORE_PORTS, words));
    let after = (world.subject.notes(), world.seen());
    assert!(error.is_none() || before == after, "it changes something");
    error
}

#[test]
fn a_new_program_gets_up_to_three_more_ranges_until_it_ends() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_ports(child, 0xcf9, 1));
    let ranges = [(0x604, 2), (0xb2, 1), (0x604, 2)];
    for (first, count) in ranges {
        let answer = world.ok(1, give_more_ports(child, first, count));
        assert_eq!(answer, Answer::GiveMorePorts);
    }
    let error = more_error(&mut world, 1, [child, 0x80, 1, 0]);
    assert_eq!(error, Some(Error::LimitReached));
    world.ok(1, begin(child));
    let seen = world.seen();
    assert_eq!(seen.ports[&child], (0xcf9, 1));
    assert_eq!(seen.more_ports[&child], ranges);

    world.ok(1, stop(child));
    assert!(world.seen().ports.is_empty() && world.seen().more_ports.is_empty());
    let taken = Event::TakeMorePorts(child);
    let count = world.events.iter().filter(|event| **event == taken);
    assert_eq!(count.count(), 3);
    let at = |wanted| {
        let mut events = world.events.iter();
        events.rposition(|event| *event == wanted).unwrap()
    };
    assert!(at(taken) < at(Event::DestroyObjects(child)));
}

/// Whoever gets the place next starts without ports.
#[test]
fn the_next_program_at_the_same_place_can_have_three_again() {
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    for _ in 0..2 {
        let child = world.child(1);
        assert!(world.seen().more_ports.is_empty());
        world.ok(1, give_ports(child, 0, 1));
        for port in 1..=3 {
            world.ok(1, give_more_ports(child, port, 1));
        }
        assert_eq!(world.seen().more_ports[&child], [(1, 1), (2, 1), (3, 1)]);
        world.ok(1, stop(child));
        world.ok(1, wait(child));
    }
}

#[test]
fn give_more_ports_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let own = world.child(1);
    let word = Error::InvalidArgument;
    let cases = [
        // The words count first, also for somebody other than `init`.
        (creator, [99, 65_536, 0, 0], word(Argument::Word2)),
        (creator, [99, 0, 0, 0], word(Argument::Word3)),
        (creator, [99, 65_535, 2, 0], word(Argument::Word3)),
        // Then whose program it is, and whether it is new.
        (creator, [own, 0, 1, 0], Error::NotFound),
        (1, [new, 0, 1, 0], Error::NotFound),
        (creator, [running, 0, 1, 0], Error::NotAllowed),
        (1, [own_running, 0, 1, 0], Error::NotAllowed),
        // Only `init` can do it, and that counts before the missing ports.
        (creator, [new, 0, 1, 0], Error::NotAllowed),
        (1, [own, 0, 1, 0], Error::NotFound),
    ];
    for (program, words, expected) in cases {
        let error = more_error(&mut world, program, words);
        assert_eq!(error, Some(expected), "{program} {words:?}");
    }
    // After the ports from `give_ports`, it works.
    world.ok(1, give_ports(own, 0x60, 1));
    assert_eq!(more_error(&mut world, 1, [own, 0, 65_536, 0]), None);
    assert_eq!(world.seen().more_ports[&own], [(0, 65_536)]);
}
