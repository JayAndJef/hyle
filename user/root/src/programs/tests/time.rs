//! `give_share` and `time_of`.

use protocol::Argument;
use protocol::programs::TimeNote;

use super::*;

const GIVE_SHARE: u64 = 0x2_002e;
const TIME_OF: u64 = 0x2_002f;

/// Asks as `init`. Returns whose share a program uses, its amount, and how long it was used.
fn time_of(world: &mut World, program: u64) -> Option<(u64, u64, u64)> {
    let Answer::TimeOf { time } = world.ok(1, Request::TimeOf { program }) else {
        panic!("another answer")
    };
    time.map(|time: TimeNote| (time.owner.get(), time.amount.get(), time.nanoseconds))
}

/// The number and the amount of the share that a program uses.
fn share_of(world: &World, program: u64) -> (u64, u64) {
    let seen = world.seen();
    let share = seen.threads[&program].share.expect("a share");
    (share, seen.amounts[&share])
}

#[test]
fn a_family_uses_one_share() {
    let mut world = World::new();
    let shell = world.child_with(1, 1000);
    assert_eq!(world.ok(1, give_share(shell, 125)), Answer::GiveShare);
    world.ok(1, begin(shell));
    let tool = world.spawn_large(shell, 500, &[]);
    let below = world.spawn(tool, &[]);
    let other = world.spawn(1, &[]);

    let own = share_of(&world, shell);
    assert_eq!(own.1, 125);
    assert_eq!(
        (share_of(&world, tool), share_of(&world, below)),
        (own, own)
    );
    // Whoever has got none uses that of `init`.
    assert_eq!(share_of(&world, other), (1, 20));
    assert_eq!(share_of(&world, 1), (1, 20));

    world.subject.run(shell, 5);
    world.subject.run(below, 70);
    world.subject.run(other, 900);
    for program in [shell, tool, below] {
        assert_eq!(time_of(&mut world, program), Some((shell, 125, 75)));
    }
    for program in [1, other] {
        assert_eq!(time_of(&mut world, program), Some((1, 20, 900)));
    }
}

#[test]
fn a_new_program_shows_the_share_that_it_will_use() {
    let mut world = World::new();
    let child = world.child(1);
    assert_eq!(time_of(&mut world, child), Some((1, 20, 0)));
    world.ok(1, give_share(child, 1));
    assert_eq!(time_of(&mut world, child), Some((child, 1, 0)));
}

/// The amount comes back when the family is stopped and the program is cleaned up, and not
/// with its result.
#[test]
fn a_share_ends_with_its_program() {
    let mut world = World::in_steps();
    let first = world.child_with(1, 1000);
    world.ok(1, give_share(first, 900));
    world.ok(1, begin(first));
    let below = world.spawn(first, &[]);
    world.subject.run(below, 33);
    let next = world.child(1);
    world.ok(1, stop(first));
    let mut steps = 0;
    while world.seen().memory.contains(&first) {
        let error = world.refused(1, give_share(next, 21));
        assert_eq!(error, Error::LimitReached);
        assert_eq!(time_of(&mut world, first), Some((first, 900, 33)));
        assert!(world.step(), "the family never ends");
        steps += 1;
    }
    assert!(steps > 5, "{steps} steps");
    // The program below is gone long ago. This one can still be Ending.
    assert_eq!(time_of(&mut world, first), None);
    assert_eq!(world.seen().amounts, BTreeMap::from([(1, 20)]));
    world.ok(1, give_share(next, 920));
    // It gets the same number, and begins with no time.
    world.ok(1, begin(next));
    assert_eq!(share_of(&world, next), (2, 920));
    assert_eq!(time_of(&mut world, next), Some((next, 920, 0)));
    world.settle();
    assert_eq!(time_of(&mut world, first), None, "it has ended");
}

#[test]
fn a_program_that_never_ran_gives_its_share_back() {
    let mut world = World::new();
    for _ in 0..70 {
        let child = world.child(1);
        world.ok(1, give_share(child, 920));
        world.ok(1, stop(child));
        world.ok(1, wait(child));
    }
    assert_eq!(world.seen().amounts, BTreeMap::from([(1, 20)]));
}

#[test]
fn all_shares_together_have_at_most_920() {
    let mut world = World::new();
    // The programs of `docs/spec/init.md`.
    let amounts = [30, 30, 10, 60, 70, 20, 40, 60];
    let amounts = amounts.into_iter().chain([25; 4]).chain([125; 4]);
    for amount in amounts {
        let child = world.child(1);
        world.ok(1, give_share(child, amount));
        world.ok(1, begin(child));
    }
    let child = world.child(1);
    assert_eq!(world.refused(1, give_share(child, 1)), Error::LimitReached);
    // It still uses that of `init`.
    world.ok(1, begin(child));
    assert_eq!(share_of(&world, child), (1, 20));
}

#[test]
fn at_most_62_programs_have_a_share() {
    let mut world = World::on(Computer {
        places: 70,
        ..computer(70 * 88, 70 * 80)
    });
    let children: Vec<u64> = (0..62).map(|_| world.child_with(1, 80)).collect();
    for child in &children {
        world.ok(1, give_share(*child, 14));
        world.ok(1, begin(*child));
    }
    let numbers: BTreeSet<u64> = children
        .iter()
        .map(|child| share_of(&world, *child).0)
        .collect();
    assert!(numbers.into_iter().eq(2..64));
    let child = world.child_with(1, 80);
    // The amount alone would fit.
    assert_eq!(world.refused(1, give_share(child, 1)), Error::LimitReached);
    world.ok(1, stop(children[17]));
    world.ok(1, give_share(child, 52));
}

#[test]
fn give_share_has_its_errors_in_order() {
    let mut world = World::new();
    let creator = world.spawn_large(1, 500, &[]);
    let running = world.spawn(creator, &[]);
    let new = world.child(creator);
    let own_running = world.spawn(1, &[]);
    let own = world.child(1);
    world.ok(1, give_share(own, 900));
    let empty = world.child(1);
    let wrong = Error::InvalidArgument(Argument::Word2);
    let cases = [
        // The words count first, also for somebody other than `init`.
        (creator, [99, 0, 0, 0], wrong),
        (creator, [99, 1001, 0, 0], wrong),
        // Then whose program it is, and whether it is new.
        (creator, [99, 1, 0, 0], Error::NotFound),
        (creator, [own, 1, 0, 0], Error::NotFound),
        (1, [new, 1, 0, 0], Error::NotFound),
        (1, [1, 1, 0, 0], Error::NotFound),
        (creator, [running, 1, 0, 0], Error::NotAllowed),
        (1, [own_running, 1, 0, 0], Error::NotAllowed),
        // Only `init` can do it.
        (creator, [new, 1, 0, 0], Error::NotAllowed),
        // Twice, also if it would be too much.
        (1, [own, 1, 0, 0], Error::AlreadyExists),
        (1, [own, 1000, 0, 0], Error::AlreadyExists),
        (1, [empty, 21, 0, 0], Error::LimitReached),
        (1, [empty, 1000, 0, 0], Error::LimitReached),
    ];
    for (program, words, expected) in cases {
        let before = (world.subject.notes(), world.seen());
        let answer = world.send(program, GIVE_SHARE, words);
        let after = (world.subject.notes(), world.seen());
        assert_eq!(
            Error::decode(&answer),
            Some(expected),
            "{program} {words:?}"
        );
        assert_eq!(before, after, "it changes something");
    }
    world.ok(1, give_share(empty, 20));
}

#[test]
fn time_of_has_its_errors_in_order() {
    let mut world = World::new();
    let blind = world.spawn(1, &[]);
    let looks = world.child(1);
    world.ok(1, allow_inspect(looks));
    world.ok(1, begin(looks));
    let mut ask = |who, program| {
        let answer = world.send(who, TIME_OF, [program, 0, 0, 0]);
        Error::decode(&answer)
    };
    assert_eq!(ask(blind, 99), Some(Error::NotAllowed));
    assert_eq!(ask(blind, blind), Some(Error::NotAllowed));
    for program in [0, 99, ProgramNumber::MAX, u64::MAX] {
        assert_eq!(ask(looks, program), Some(Error::NotFound));
    }
    for program in [1, blind, looks] {
        assert_eq!(ask(looks, program), None);
    }
}

#[test]
fn nothing_is_left_of_the_shares_after_the_end_of_init() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, give_share(child, 500));
    world.ok(1, begin(child));
    world.exit(1, 0);
    assert_eq!(world.seen().amounts, BTreeMap::new());
}
