//! `give_interrupt`.

use protocol::Argument;

use super::*;

const INTERRUPT: u64 = 0x2_0021;

fn error_of(world: &mut World, program: u64, words: [u64; 4]) -> Option<Error> {
    let before = (world.subject.notes(), world.seen());
    let error = Error::decode(&world.send(program, INTERRUPT, words));
    let after = (world.subject.notes(), world.seen());
    assert!(error.is_none() || before == after, "it changes something");
    error
}

#[test]
fn a_new_program_gets_interrupts_until_it_ends() {
    let mut world = World::new();
    let child = world.child(1);
    let answer = world.ok(1, give_interrupt(child, 12));
    assert_eq!(answer, Answer::GiveInterrupt);
    assert_eq!(world.seen().interrupts[&child], [12]);
    world.ok(1, give_interrupt(child, 1));
    world.ok(1, begin(child));
    assert_eq!(world.seen().interrupts[&child], [12, 1]);
    world.ok(1, stop(child));
    assert!(world.seen().interrupts.is_empty());
    // They are taken back with the other capabilities, before anything is destroyed.
    let events = &world.events;
    let at = |wanted| events.iter().position(|event| *event == wanted).unwrap();
    let taken = Event::TakeInterrupt(child);
    assert!(at(Event::StopThread(child)) < at(taken));
    let last = events.iter().rposition(|event| *event == taken).unwrap();
    assert_eq!(last, at(taken) + 1, "one for each of the two");
    assert!(last < at(Event::DestroyObjects(child)));
}

#[test]
fn a_program_that_never_ran_loses_its_interrupts_too() {
    let mut world = World::new();
    let creator = world.spawn(1, &[]);
    let child = world.child(1);
    for number in 0..4 {
        world.ok(1, give_interrupt(child, number));
    }
    world.ok(1, stop(creator));
    assert_eq!(world.seen().interrupts.len(), 1);
    world.ok(1, stop(child));
    assert!(world.seen().interrupts.is_empty());
}

/// Whoever gets the place next starts without interrupts.
#[test]
fn the_next_program_at_the_same_place_can_have_four_again() {
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    for _ in 0..2 {
        let child = world.child(1);
        assert!(world.seen().interrupts.is_empty());
        for number in [3, 2, 1, 0] {
            world.ok(1, give_interrupt(child, number));
        }
        assert_eq!(world.seen().interrupts[&child], [3, 2, 1, 0]);
        world.ok(1, stop(child));
        world.ok(1, wait(child));
    }
}

#[test]
fn every_number_up_to_175_can_be_given() {
    let mut world = World::new();
    for first in (0..=172).step_by(4) {
        let child = world.child(1);
        let numbers = [first, first + 1, first + 2, first + 3];
        for number in numbers {
            let answer = error_of(&mut world, 1, [child, number, 0, 0]);
            assert_eq!(answer, None, "{number}");
        }
        // They are in the order in which they were given.
        assert_eq!(world.seen().interrupts[&child], numbers);
        world.ok(1, stop(child));
        world.ok(1, wait(child));
    }
    let child = world.child(1);
    // Some of these would be fine with 8 or 32 bits.
    for number in [177, 255, 256, 1 << 32, u64::MAX] {
        let answer = error_of(&mut world, 1, [child, number, 0, 0]);
        let expected = Error::InvalidArgument(Argument::Word2);
        assert_eq!(answer, Some(expected), "{number}");
    }
}

#[test]
fn give_interrupt_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let own = world.child(1);
    for number in [1, 12, 0, 176] {
        world.ok(1, give_interrupt(own, number));
    }
    let cases = [
        // The words count first, also for somebody other than `init`.
        (
            creator,
            [99, 177, 0, 1],
            Error::InvalidArgument(Argument::Unused),
        ),
        (
            creator,
            [99, 177, 0, 0],
            Error::InvalidArgument(Argument::Word2),
        ),
        // Then whose program it is, and whether it is new.
        (creator, [99, 1, 0, 0], Error::NotFound),
        (creator, [own, 1, 0, 0], Error::NotFound),
        (1, [new, 1, 0, 0], Error::NotFound),
        (1, [1, 1, 0, 0], Error::NotFound),
        (creator, [running, 1, 0, 0], Error::NotAllowed),
        (1, [own_running, 1, 0, 0], Error::NotAllowed),
        // Only `init` can do it.
        (creator, [new, 1, 0, 0], Error::NotAllowed),
        // The program has this one already. That counts before the number of them.
        (1, [own, 1, 0, 0], Error::AlreadyExists),
        (1, [own, 176, 0, 0], Error::AlreadyExists),
        // A fifth one.
        (1, [own, 2, 0, 0], Error::LimitReached),
    ];
    for (program, words, expected) in cases {
        let error = error_of(&mut world, program, words);
        assert_eq!(error, Some(expected), "{program} {words:?}");
    }
    assert_eq!(world.seen().interrupts[&own], [1, 12, 0, 176]);
    // It is not new any more.
    world.ok(1, begin(own));
    for number in [1, 2] {
        let error = error_of(&mut world, 1, [own, number, 0, 0]);
        assert_eq!(error, Some(Error::NotAllowed));
    }
}

#[test]
fn an_interrupt_twice_is_refused_before_there_are_four() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_interrupt(child, 5));
    let error = error_of(&mut world, 1, [child, 5, 0, 0]);
    assert_eq!(error, Some(Error::AlreadyExists));
    assert_eq!(world.seen().interrupts[&child], [5]);
}

#[test]
fn a_program_with_an_interrupt_cannot_pass_it_on() {
    let mut world = World::new();
    let driver = world.child_with(1, 300);
    world.ok(1, give_interrupt(driver, 4));
    world.ok(1, begin(driver));
    let child = world.child(driver);
    let error = error_of(&mut world, driver, [child, 4, 0, 0]);
    assert_eq!(error, Some(Error::NotAllowed));
}

#[test]
fn two_programs_can_get_the_same_interrupt() {
    let mut world = World::new();
    let children = [world.child(1), world.child(1)];
    for child in children {
        world.ok(1, give_interrupt(child, 4));
    }
    world.ok(1, stop(children[0]));
    assert_eq!(world.seen().interrupts[&children[1]], [4]);
}

#[test]
fn ports_and_interrupts_do_not_count_together() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_ports(child, 0x60, 5));
    for number in [1, 12, 5, 6] {
        world.ok(1, give_interrupt(child, number));
    }
    let seen = world.seen();
    assert_eq!(seen.ports[&child], (0x60, 5));
    assert_eq!(seen.interrupts[&child], [1, 12, 5, 6]);
}
