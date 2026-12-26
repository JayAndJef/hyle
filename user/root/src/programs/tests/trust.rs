//! `mark_untrusted` and `is_untrusted`: which programs have a mark, and since when.
//!
//! The mark that counts is that of the Thread in the kernel. The kernel on paper refuses to
//! mark one that has started, and `World::check` compares it with the notes after every
//! message.

use protocol::Argument;

use super::*;

const NEXT_PROGRAM: u64 = 0x2_0026;
const MARK_UNTRUSTED: u64 = 0x2_0032;
const IS_UNTRUSTED: u64 = 0x2_0033;

/// A computer whose processor cannot protect others from untrusted programs.
const UNPROTECTED: Computer = Computer {
    protects: false,
    ..COMPUTER
};

fn mark(program: u64) -> Request {
    Request::MarkUntrusted { program }
}

/// Asks as this program whether another one is untrusted.
fn asks(world: &mut World, program: u64, other: u64) -> Result<bool, Error> {
    let answer = world.send(program, IS_UNTRUSTED, [other, 0, 0, 0]);
    match (Error::decode(&answer), answer.words) {
        (Some(error), _) => Err(error),
        (None, [0, 0, 0, 0]) => Ok(false),
        (None, [1, 0, 0, 0]) => Ok(true),
        (None, words) => panic!("{words:?}"),
    }
}

/// Whether a program with a Thread is untrusted. The kernel and the answer have to agree.
fn is_untrusted(world: &mut World, program: u64) -> bool {
    let thread = world.seen().threads[&program];
    assert_eq!(asks(world, 1, program), Ok(thread.is_untrusted));
    thread.is_untrusted
}

/// Makes a program of `init` with this limit, marks it, and starts it.
fn untrusted(world: &mut World, limit: u64) -> u64 {
    let program = world.child_with(1, limit);
    assert_eq!(world.ok(1, mark(program)), Answer::MarkUntrusted);
    world.ok(1, begin(program));
    program
}

#[test]
fn a_program_has_its_mark_before_it_runs() {
    let mut world = World::new();
    let child = world.child(1);
    assert!(!is_untrusted(&mut world, child));
    let answer = world.send(1, MARK_UNTRUSTED, [child, 0, 0, 0]);
    assert_eq!(answer, Message::success([0; 4]));
    let thread = world.seen().threads[&child];
    assert_eq!((thread.is_untrusted, thread.started), (true, None));
    assert!(is_untrusted(&mut world, child));

    world.ok(1, begin(child));
    let thread = world.seen().threads[&child];
    assert!(thread.is_untrusted && thread.started.is_some());
    assert!(is_untrusted(&mut world, child));
    assert!(!is_untrusted(&mut world, 1));
}

#[test]
fn marking_twice_changes_nothing() {
    let mut world = World::new();
    let child = world.child(1);
    world.ok(1, mark(child));
    let before = (world.subject.notes(), world.seen());
    world.ok(1, mark(child));
    assert_eq!((world.subject.notes(), world.seen()), before);
}

/// Nobody asks for the mark of these programs.
#[test]
fn programs_of_an_untrusted_one_are_untrusted_from_the_start() {
    let mut world = World::new();
    let mut creator = untrusted(&mut world, 1000);
    for limit in [800, 600, 400] {
        let new = world.child_with(creator, 80);
        let next = world.child_with(creator, limit);
        for program in [new, next] {
            let thread = world.seen().threads[&program];
            assert_eq!((thread.is_untrusted, thread.started), (true, None));
            assert!(is_untrusted(&mut world, program));
        }
        // Its creator may still ask for what it has already.
        let before = (world.subject.notes(), world.seen());
        world.ok(creator, mark(next));
        assert_eq!((world.subject.notes(), world.seen()), before);
        world.ok(creator, begin(next));
        assert!(is_untrusted(&mut world, next));
        creator = next;
    }
    // Others are not, whether they are older or newer.
    let other = world.spawn(1, &[]);
    let below = world.spawn_large(1, 300, &[]);
    let below = world.spawn(below, &[]);
    for program in [1, other, below] {
        assert!(!is_untrusted(&mut world, program));
    }
}

#[test]
fn everybody_can_mark_its_own_programs() {
    let mut world = World::new();
    let shell = world.spawn_large(1, 500, &[]);
    let plain = world.child(shell);
    let marked = world.child(shell);
    world.ok(shell, mark(marked));
    let later = world.child(shell);
    for program in [plain, marked, later] {
        world.ok(shell, begin(program));
    }
    let programs = [1, shell, plain, marked, later];
    let marks = programs.map(|program| is_untrusted(&mut world, program));
    assert_eq!(marks, [false, false, false, true, false]);
}

/// The same errors come first with and without protection.
#[test]
fn mark_untrusted_has_its_errors_in_order() {
    for computer in [COMPUTER, UNPROTECTED] {
        let mut world = World::on(computer);
        let shell = world.spawn_large(1, 500, &[]);
        let below = world.child(shell);
        let new = world.child(1);
        let running = world.spawn(1, &[]);
        let ended = world.spawn(1, &[]);
        world.crash(ended);
        for (who, program, error) in [
            // Not one of its own, whether or not there is such a program.
            (1, 0, Error::NotFound),
            (1, 1, Error::NotFound),
            (1, 99, Error::NotFound),
            (1, u64::MAX, Error::NotFound),
            (1, below, Error::NotFound),
            (shell, shell, Error::NotFound),
            (shell, new, Error::NotFound),
            (shell, running, Error::NotFound),
            // Its own one, but not new any more.
            (1, running, Error::NotAllowed),
            (1, ended, Error::NotAllowed),
            (1, shell, Error::NotAllowed),
        ] {
            assert_eq!(world.refused(who, mark(program)), error, "{who} {program}");
        }
        for word in 1..4 {
            let mut words = [new, 0, 0, 0];
            words[word] = 1;
            for label in [MARK_UNTRUSTED, IS_UNTRUSTED] {
                let answer = world.send(1, label, words);
                let expected = Error::InvalidArgument(Argument::Unused);
                assert_eq!(answer, expected.encode());
            }
        }
        for program in [1, shell, below, new, running] {
            assert!(!is_untrusted(&mut world, program));
        }
    }
}

#[test]
fn without_protection_no_program_gets_a_mark() {
    let mut world = World::on(UNPROTECTED);
    let child = world.child_with(1, 300);
    assert_eq!(world.refused(1, mark(child)), Error::NotFound);
    assert!(!is_untrusted(&mut world, child));
    // Its creator should stop it, but the page leaves that to it.
    world.ok(1, stop(child));
    world.ok(1, wait(child));
    let other = world.spawn_large(1, 300, &[]);
    let below = world.child(other);
    assert_eq!(world.refused(other, mark(below)), Error::NotFound);
    assert!(!is_untrusted(&mut world, below));
}

/// There are places for `init` and one more program, so each one comes to the same place.
#[test]
fn the_next_program_at_this_place_has_no_mark() {
    let mut world = World::on(Computer {
        places: 2,
        ..COMPUTER
    });
    for round in 0..6 {
        let is_marked = round % 2 == 0;
        let program = world.child(1);
        assert!(!is_untrusted(&mut world, program));
        if is_marked {
            world.ok(1, mark(program));
        }
        // Some never begin.
        if round < 4 {
            world.ok(1, begin(program));
        }
        assert_eq!(is_untrusted(&mut world, program), is_marked);
        world.ok(1, stop(program));
        world.ok(1, wait(program));
    }
}

/// `init` starts a server again after a crash. No mark of others gets to it.
#[test]
fn programs_that_init_starts_again_stay_trusted() {
    let mut world = World::new();
    let shell = world.spawn_large(1, 1000, &[]);
    for _ in 0..3 {
        let server = world.server("echo");
        let tool = world.child_with(shell, 300);
        world.ok(shell, mark(tool));
        world.ok(shell, begin(tool));
        let below = world.spawn(tool, &[]);
        assert!(!is_untrusted(&mut world, server));
        assert!(is_untrusted(&mut world, tool) && is_untrusted(&mut world, below));
        world.crash(server);
        world.ok(1, wait(server));
        world.ok(shell, stop(tool));
        world.ok(shell, wait(tool));
        assert!(!is_untrusted(&mut world, shell));
    }
}

/// `create` fails after the program has been marked, or before.
#[test]
fn a_create_that_fails_leaves_no_mark() {
    let mut world = World::on(computer(400, 100 * 80));
    let program = untrusted(&mut world, 1000);
    let error = world.refused(program, create(1000, 0));
    assert_eq!(error, Error::LimitReached);
    let mut others = std::vec![];
    let error = loop {
        match world.ask(program, create(80, 0)).unwrap() {
            Ok(Answer::Create { program }) => others.push(program.get()),
            Ok(other) => panic!("{other:?}"),
            Err(error) => break error,
        }
    };
    assert_eq!(error, Error::OutOfMemory);
    assert!(!others.is_empty());
    for other in others {
        assert!(is_untrusted(&mut world, other));
        world.ok(program, stop(other));
        world.ok(program, wait(other));
    }
    let trusted = world.child(1);
    assert!(!is_untrusted(&mut world, trusted));
}

#[test]
fn is_untrusted_has_its_errors_in_order() {
    let mut world = World::new();
    let looks = world.child_with(1, 300);
    world.ok(1, allow_inspect(looks));
    world.ok(1, begin(looks));
    let plain = world.spawn_large(1, 300, &[]);
    let own = world.child(plain);
    world.ok(plain, mark(own));
    // Without `inspect`, there is no answer about its own ones, itself, or nobody.
    for program in [own, plain, 1, 0, 99, u64::MAX] {
        assert_eq!(asks(&mut world, plain, program), Err(Error::NotAllowed));
        let request = Request::IsUntrusted { program };
        assert_eq!(world.refused(plain, request), Error::NotAllowed);
    }
    for program in [0, 99, u64::MAX] {
        let request = Request::IsUntrusted { program };
        assert_eq!(world.refused(looks, request), Error::NotFound);
    }
    assert_eq!(asks(&mut world, looks, own), Ok(true));
    for program in [1, looks, plain] {
        assert_eq!(asks(&mut world, looks, program), Ok(false));
    }
}

/// Asks in every state, and for the state itself: its number is the same as for all others.
#[test]
fn a_mark_lasts_as_long_as_its_program() {
    let mut world = World::in_steps();
    let state = |world: &mut World, program: u64| {
        let answer = world.send(1, NEXT_PROGRAM, [program - 1, 0, 0, 0]);
        assert_eq!((answer.label, answer.words[0]), (0, program));
        (answer.words[1], asks(world, 1, program).unwrap())
    };
    let child = world.child_with(1, 300);
    assert_eq!(state(&mut world, child), (1, false));
    world.ok(1, mark(child));
    assert_eq!(state(&mut world, child), (1, true));
    world.ok(1, begin(child));
    assert_eq!(state(&mut world, child), (2, true));
    let below = world.child(child);
    assert_eq!(state(&mut world, below), (1, true));
    world.ok(1, stop(child));
    let mut steps = 0;
    while state(&mut world, child) == (3, true) {
        assert!(world.step() || steps > 0, "it never ends");
        steps += 1;
    }
    world.settle();
    assert_eq!(state(&mut world, child), (4, true));
    assert_eq!(asks(&mut world, 1, below), Err(Error::NotFound));
    world.ok(1, wait(child));
    assert_eq!(asks(&mut world, 1, child), Err(Error::NotFound));
}
