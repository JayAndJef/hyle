//! `give_more_ports`.

use protocol::Argument;

use super::*;

const PORTS: u64 = 0x2_001f;
const MORE_PORTS: u64 = 0x2_0036;

/// Sends `give_more_ports` with these words. If it fails, nothing may change.
fn error_of(world: &mut World, program: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, MORE_PORTS, words);
    let error = Error::decode(&answer);
    let after = (world.subject.notes(), world.seen());
    match error {
        Some(_) => assert!(before == after, "it changes something"),
        None => assert_eq!(answer, Message::success([0; 4])),
    }
    error
}

/// Makes a new program of `init` with a port in slot 2.
fn child_with_port(world: &mut World) -> u64 {
    let child = world.child(1);
    world.ok(1, give_ports(child, 0xcf9, 1));
    child
}

#[test]
fn three_more_ranges_go_into_the_slots_in_order() {
    let mut world = World::new();
    let child = child_with_port(&mut world);
    assert!(world.seen().more_ports.is_empty());
    // Not in the order of the ports.
    let ranges = [(0x1904, 2), (0xb2, 1), (0x1804, 2)];
    for (index, (first, count)) in ranges.into_iter().enumerate() {
        let answer = world.ok(1, give_more_ports(child, first, count));
        assert_eq!(answer, Answer::GiveMorePorts);
        assert_eq!(world.seen().more_ports[&child], ranges[..=index]);
    }
    let error = error_of(&mut world, 1, [child, 0x70, 2, 0]);
    assert_eq!(error, Some(Error::LimitReached));
    // The range in slot 2 is still the same, and so are all after the start.
    world.ok(1, begin(child));
    let seen = world.seen();
    assert_eq!(seen.ports[&child], (0xcf9, 1));
    assert_eq!(seen.more_ports[&child], ranges);
}

#[test]
fn everything_is_taken_back_at_the_end() {
    for count in 1..=3 {
        let mut world = World::new();
        let child = child_with_port(&mut world);
        for index in 0..count {
            world.ok(1, give_more_ports(child, 0x100 * index, 2));
        }
        world.ok(1, begin(child));
        world.ok(1, stop(child));
        assert!(world.seen().has_nothing_of(child));
        let events = &world.events;
        let at = |wanted| events.iter().position(|event| *event == wanted).unwrap();
        let taken = events
            .iter()
            .filter(|event| **event == Event::TakeMorePorts(child));
        assert_eq!(taken.count() as u64, count);
        // Before anything is destroyed, like the other capabilities.
        assert!(at(Event::StopThread(child)) < at(Event::TakeMorePorts(child)));
        let last = events
            .iter()
            .rposition(|event| *event == Event::TakeMorePorts(child))
            .unwrap();
        assert!(last < at(Event::DestroyObjects(child)));
    }
}

/// However a program ends, and also if it ends with its creator.
#[test]
fn an_end_by_itself_takes_them_back_too() {
    for how in 0..2 {
        let mut world = World::new();
        let child = child_with_port(&mut world);
        world.ok(1, give_more_ports(child, 0x604, 2));
        world.ok(1, begin(child));
        match how {
            0 => assert_eq!(world.ask(child, EXIT), Some(Err(Error::Gone))),
            _ => world.fault(child, [6, 0, 0, START]),
        }
        assert!(world.seen().more_ports.is_empty(), "{how}");
    }
}

#[test]
fn a_program_that_never_ran_loses_them_too() {
    let mut world = World::new();
    let children = [child_with_port(&mut world), child_with_port(&mut world)];
    for child in children {
        world.ok(1, give_more_ports(child, 0x604, 2));
        world.ok(1, give_more_ports(child, 0xb2, 1));
    }
    world.ok(1, stop(children[0]));
    assert!(world.seen().has_nothing_of(children[0]));
    // Those of the other one stay, although they are the same ports.
    assert_eq!(
        world.seen().more_ports[&children[1]],
        [(0x604, 2), (0xb2, 1)]
    );
}

/// The next program probably takes the place of the last one in the lists.
#[test]
fn the_next_program_starts_without_any() {
    let mut world = World::new();
    for _ in 0..3 {
        let child = world.child(1);
        let error = error_of(&mut world, 1, [child, 0x604, 2, 0]);
        assert_eq!(error, Some(Error::NotFound), "there is nothing in slot 2");
        world.ok(1, give_ports(child, 0xcf9, 1));
        for index in 0..3 {
            assert_eq!(error_of(&mut world, 1, [child, index, 1, 0]), None);
        }
        world.ok(1, stop(child));
        assert!(world.seen().more_ports.is_empty());
    }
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
        let child = child_with_port(&mut world);
        let answer = error_of(&mut world, 1, [child, first, count, 0]);
        assert_eq!(answer, None, "{first} {count}");
        assert_eq!(world.seen().more_ports[&child], [(first, count)]);
        world.ok(1, stop(child));
    }
    let child = child_with_port(&mut world);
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
fn it_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let without = world.child(1);
    let full = child_with_port(&mut world);
    for port in 0..3 {
        world.ok(1, give_more_ports(full, port, 1));
    }
    let cases = [
        // The words count first, also for somebody other than `init`.
        (
            creator,
            [99, 65_536, 0, 1],
            Error::InvalidArgument(Argument::Unused),
        ),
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
        (1, [full, 0, 0, 0], Error::InvalidArgument(Argument::Word3)),
        // Then whose program it is, and whether it is new.
        (creator, [99, 0, 1, 0], Error::NotFound),
        (creator, [full, 0, 1, 0], Error::NotFound),
        (1, [new, 0, 1, 0], Error::NotFound),
        (1, [1, 0, 1, 0], Error::NotFound),
        (1, [0, 0, 1, 0], Error::NotFound),
        (creator, [running, 0, 1, 0], Error::NotAllowed),
        // It has no ports either, but this counts first.
        (1, [own_running, 0, 1, 0], Error::NotAllowed),
        // Only `init` can do it. That counts before the missing ports, too.
        (creator, [new, 0, 1, 0], Error::NotAllowed),
        (1, [without, 0, 1, 0], Error::NotFound),
        (1, [full, 0, 1, 0], Error::LimitReached),
        (1, [full, 9, 1, 0], Error::LimitReached),
    ];
    for (program, words, expected) in cases {
        let error = error_of(&mut world, program, words);
        assert_eq!(error, Some(expected), "{program} {words:?}");
    }
    // It is not new any more.
    world.ok(1, begin(full));
    let error = error_of(&mut world, 1, [full, 0, 1, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}

/// Unlike `give_ports`, it has no `AlreadyExists`.
#[test]
fn ranges_may_overlap_or_be_the_same() {
    let mut world = World::new();
    let children = [child_with_port(&mut world), child_with_port(&mut world)];
    let ranges = [(0xcf9, 1), (0xcf0, 16), (0xcf9, 1)];
    for child in children {
        for (first, count) in ranges {
            let error = error_of(&mut world, 1, [child, first, count, 0]);
            assert_eq!(error, None);
        }
        assert_eq!(world.seen().more_ports[&child], ranges);
    }
}

/// Slot 2, slots 3 to 6 and slots 7 to 9 have nothing to do with each other.
#[test]
fn they_do_not_count_with_the_other_capabilities() {
    let mut world = World::new();
    let child = child_with_port(&mut world);
    for index in 0..3 {
        world.ok(1, give_interrupt(child, 128 + index));
        world.ok(1, give_more_ports(child, index, 1));
    }
    world.ok(1, give_interrupt(child, 131));
    let error = Error::decode(&world.send(1, PORTS, [child, 0xcf9, 1, 0]));
    assert_eq!(error, Some(Error::AlreadyExists));
    let seen = world.seen();
    assert_eq!(seen.ports[&child], (0xcf9, 1));
    assert_eq!(seen.interrupts[&child], [128, 129, 130, 131]);
    assert_eq!(seen.more_ports[&child], [(0, 1), (1, 1), (2, 1)]);
    world.ok(1, begin(child));
    world.ok(1, stop(child));
    assert!(world.seen().has_nothing_of(child));
}

#[test]
fn a_program_cannot_pass_them_on() {
    let mut world = World::new();
    let driver = world.child_with(1, 300);
    world.ok(1, give_ports(driver, 0xcf9, 1));
    world.ok(1, give_more_ports(driver, 0x604, 2));
    world.ok(1, begin(driver));
    let child = world.child(driver);
    let error = error_of(&mut world, driver, [child, 0x604, 2, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}
