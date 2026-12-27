//! `make`, the numbers of streams, and how many pipes there can be.

use std::collections::BTreeSet;

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn make_returns_the_stream_for_reading_and_then_the_one_for_writing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let (reading, writing) = program.make().unwrap();
    assert_eq!(program.ask(KIND, &[reading]), Ok([3, 1, 0, 0]));
    assert_eq!(program.ask(KIND, &[writing]), Ok([3, 2, 0, 0]));
}

#[test]
fn a_number_is_never_used_twice() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let mut seen = BTreeSet::from([0]);
    for _ in 0..200 {
        let (reading, writing) = program.make().unwrap();
        assert!(seen.insert(reading) && seen.insert(writing));
        program.close(reading).unwrap();
        program.close(writing).unwrap();
        assert!(!program.uses(reading) && !program.uses(writing));
    }
}

#[test]
fn only_the_caller_uses_a_new_pipe() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let creator = world.program(1, 1);
    let child = world.program(21, 20);
    let (reading, writing) = maker.make().unwrap();
    for other in [&creator, &child] {
        for stream in [reading, writing] {
            assert_eq!(other.direction(stream), Err(Error::NotFound));
            assert_eq!(other.close(stream), Err(Error::NotFound));
            assert_eq!(other.let_in(stream, 40), Err(Error::NotFound));
        }
        assert_eq!(other.read(reading, 1), Err(Error::NotFound));
        assert_eq!(other.write(writing, b"x"), Err(Error::NotFound));
    }
}

/// `make` needs no buffer, because the page names no such error.
#[test]
fn a_program_without_a_buffer_can_make_a_pipe() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.new_program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let child = world.child(21, &maker, &[reading, writing]);
    child.write_all(writing, b"abc");
    assert_eq!(child.read_exactly(reading, 3), b"abc");
}

#[test]
fn a_user_of_62_streams_can_make_a_pipe_and_one_of_63_cannot() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let mut pipes = Vec::new();
    // The 32nd call comes from a user of 62 streams, and makes 64 of them.
    for _ in 0..32 {
        pipes.push(program.make().unwrap());
    }
    assert_eq!(program.make(), Err(Error::LimitReached));
    program.close(pipes[0].0).unwrap();
    assert_eq!(program.make(), Err(Error::LimitReached));
    program.close(pipes[5].1).unwrap();
    let new = program.make().unwrap();
    assert!(program.uses(new.0) && program.uses(new.1));
    assert_eq!(program.make(), Err(Error::LimitReached));
    // The limit is one for each program.
    assert!(world.new_program(21, 1).make().is_ok());
}

/// The program becomes a user with its first request, and that can be `make` itself.
#[test]
fn streams_from_admissions_count_before_make() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let child = world.new_program(21, 20);
    for _ in 0..31 {
        child.make().unwrap();
    }
    let (reading, _) = creator.make().unwrap();
    creator.let_in(reading, 21).unwrap();
    assert_eq!(child.make(), Err(Error::LimitReached));
    assert!(child.uses(reading));
    child.close(reading).unwrap();
    assert!(child.make().is_ok());
}

#[test]
fn there_can_be_128_pipes_and_not_129() {
    let root = StandIn::root();
    let world = World::new(&root);
    let mut pipes = Vec::new();
    for number in 20..28 {
        let program = world.new_program(number, 1);
        for _ in 0..16 {
            pipes.push((number, program.make().unwrap()));
        }
    }
    assert_eq!(pipes.len(), MAX_PIPES);
    let late = world.new_program(40, 1);
    assert_eq!(late.make(), Err(Error::LimitReached));

    // A pipe with a user at one end still exists.
    let (number, (reading, writing)) = pipes[77];
    let owner = world.new_program(number, 1);
    owner.close(reading).unwrap();
    assert_eq!(late.make(), Err(Error::LimitReached));
    owner.close(writing).unwrap();
    assert!(late.make().is_ok());
    assert_eq!(late.make(), Err(Error::LimitReached));

    // The same in the other order.
    let (number, (reading, writing)) = pipes[3];
    let owner = world.new_program(number, 1);
    owner.close(writing).unwrap();
    assert_eq!(late.make(), Err(Error::LimitReached));
    owner.close(reading).unwrap();
    assert!(late.make().is_ok());
    assert_eq!(late.make(), Err(Error::LimitReached));

    // All 16 of a program that ends are gone.
    world.end(27);
    assert_eq!(world.free_pipes(100), 16);
}

#[test]
fn an_admission_keeps_a_pipe() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.new_program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    maker.let_in(reading, 21).unwrap();
    maker.close(reading).unwrap();
    maker.close(writing).unwrap();
    assert_eq!(world.free_pipes(100), MAX_PIPES - 1);
    maker.take_back(21).unwrap();
    assert_eq!(world.free_pipes(200), MAX_PIPES);
}

/// Makes and closes far more pipes than fit into the memory of the server together.
#[test]
fn a_pipe_that_is_gone_leaves_nothing_behind() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    for round in 0..400 {
        let (reading, writing) = program.make().unwrap();
        // Nothing of the last pipe is in the new one.
        let read = program.begin_read(reading, 10);
        assert!(read.is_waiting());
        program.write_all(writing, &pattern(round, 5_000));
        program.close(writing).unwrap();
        assert_eq!(program.read_exactly(reading, 7), pattern(round, 7));
        program.close(reading).unwrap();
    }
    assert_eq!(world.free_pipes(100), MAX_PIPES);
}

/// The page leaves open for what the server needs memory, so `make` can also succeed. If it
/// fails, it is with `Full`, and nothing is left of the attempt.
#[test]
fn without_memory_make_fails_with_full_or_succeeds() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    program.make().unwrap();
    world.take_memory();
    let mut made = 1;
    for _ in 0..10 {
        let result = program.make();
        assert!(result.is_ok() || is_own(&result, FULL), "{result:?}");
        made += usize::from(result.is_ok());
    }
    world.set_limit(3_000);
    while program.make().is_ok() {
        made += 1;
    }
    assert_eq!(made, 32);
    assert_eq!(world.free_pipes(100), MAX_PIPES - 32);
}

#[test]
fn both_limits_of_make_count_before_the_memory() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let other = world.new_program(21, 1);
    other.say_hello();
    for _ in 0..32 {
        program.make().unwrap();
    }
    world.take_memory();
    assert_eq!(program.make(), Err(Error::LimitReached));
    assert_eq!(other.ask(MAKE, &[0, 0, 0, 1]), Err(wrong(0)));
    world.set_limit(3_000);
    for number in 30..36 {
        let program = world.new_program(number, 1);
        for _ in 0..16 {
            program.make().unwrap();
        }
    }
    world.take_memory();
    assert_eq!(other.make(), Err(Error::LimitReached));
    // A word that must be 0 counts before both limits.
    for program in [&program, &other] {
        for place in 0..4 {
            let mut words = [0; 4];
            words[place] = 1;
            assert_eq!(program.ask(MAKE, &words), Err(wrong(0)));
        }
    }
}
