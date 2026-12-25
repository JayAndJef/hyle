//! `admit` and `take_back`, and who is a user.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

/// The program needs no special request. Any one makes it a user, and after `take_back`, it
/// still is one.
#[test]
fn the_first_request_makes_a_program_a_user_whatever_it_asks() {
    let requests: [(u64, &[u64]); 11] = [
        (DESCRIBE_STREAMS, &[]),
        (DESCRIBE, &[]),
        (BUFFER_OF_STREAMS, &[]),
        (BUFFER, &[]),
        (MAKE, &[]),
        (KIND, &[999]),
        (CLOSE, &[999]),
        (ADMIT, &[999, 50]),
        (TAKE_BACK, &[50]),
        (READ, &[999, 1]),
        (WRITE, &[999, 1]),
    ];
    for (label, words) in requests {
        let root = StandIn::root();
        let world = World::new(&root);
        let creator = world.new_program(20, 1);
        let (reading, writing) = creator.make().unwrap();
        creator.let_in(reading, 21).unwrap();
        creator.let_in(writing, 21).unwrap();
        let child = world.new_program(21, 20);
        assert!(!child.begin(label, words).is_waiting());
        creator.take_back(21).unwrap();
        assert_eq!(child.direction(reading), Ok(1), "{label:#x}");
        assert_eq!(child.direction(writing), Ok(2), "{label:#x}");
    }
}

/// The first request can use the stream itself.
#[test]
fn the_first_request_can_use_the_stream() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    for stream in [reading, writing] {
        creator.let_in(stream, 21).unwrap();
    }
    let child = world.new_program(21, 20);
    assert_eq!(child.close(writing), Ok(()));
    assert_eq!(child.direction(reading), Ok(1));
    creator.let_in(writing, 22).unwrap();
    assert_eq!(world.new_program(22, 20).let_in(writing, 23), Ok(()));
}

#[test]
fn an_admission_is_for_one_end_only() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(21, &creator, &[reading]);
    let writer = world.child(22, &creator, &[writing]);
    assert!(reader.uses(reading) && !reader.uses(writing));
    assert!(writer.uses(writing) && !writer.uses(reading));
}

#[test]
fn an_admission_counts_as_a_user() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let reader = world.child(21, &maker, &[reading]);
    maker.let_in(writing, 22).unwrap();
    maker.close(writing).unwrap();
    let read = reader.begin_read(reading, 5);
    assert!(read.is_waiting());
    let writer = world.program(22, 20);
    writer.write_all(writing, b"late");
    assert_eq!(reader.bytes(&read).unwrap()[0], b'l');

    let (reading, writing) = maker.make().unwrap();
    maker.let_in(reading, 23).unwrap();
    maker.close(reading).unwrap();
    maker.write_all(writing, b"for 23");
    let late = world.program(23, 20);
    assert_eq!(late.read_exactly(reading, 6), b"for 23");
}

/// `sleep 1 | cat`: the first program ends without having asked for anything.
#[test]
fn a_program_that_never_asks_keeps_its_admission_until_it_is_taken_back() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.new_program(20, 1);
    let (reading, writing) = shell.make().unwrap();
    shell.let_in(writing, 31).unwrap();
    let cat = world.child(32, &shell, &[reading]);
    shell.close(reading).unwrap();
    shell.close(writing).unwrap();
    let read = cat.begin_read(reading, 10);
    world.end(31);
    assert!(read.is_waiting());
    shell.take_back(31).unwrap();
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn taking_back_the_last_admission_for_reading_fails_the_writers() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let writer = world.child(21, &maker, &[writing]);
    maker.let_in(reading, 22).unwrap();
    maker.close(reading).unwrap();
    writer.write_all(writing, &pattern(1, PIPE_SIZE));
    let write = writer.begin_write(writing, b"x");
    assert!(write.is_waiting());
    maker.take_back(22).unwrap();
    assert!(is_own(&write.count(), NO_READER));
}

#[test]
fn only_the_creator_can_admit() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let stranger = world.new_program(30, 1);
    let (own, _) = creator.make().unwrap();
    let (reading, writing) = stranger.make().unwrap();
    stranger.let_in(reading, 21).unwrap();
    stranger.let_in(writing, 21).unwrap();
    creator.let_in(own, 21).unwrap();
    let child = world.new_program(21, 20);
    assert_eq!(child.direction(reading), Err(Error::NotFound));
    assert_eq!(child.direction(writing), Err(Error::NotFound));
    // Those of its creator count at the same time.
    assert_eq!(child.direction(own), Ok(1));
}

/// The admission of a stranger counts as a user, until the server forgets it with the first
/// request.
#[test]
fn the_admission_of_a_stranger_ends_with_the_first_request() {
    let root = StandIn::root();
    let world = World::new(&root);
    let stranger = world.new_program(30, 1);
    let (reading, writing) = stranger.make().unwrap();
    let reader = world.child(31, &stranger, &[reading]);
    stranger.let_in(writing, 21).unwrap();
    stranger.close(writing).unwrap();
    let read = reader.begin_read(reading, 1);
    assert!(read.is_waiting());
    world.new_program(21, 20).say_hello();
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn a_running_program_can_be_admitted() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let child = world.program(21, 20);
    for _ in 0..3 {
        let (reading, writing) = creator.make().unwrap();
        assert!(!child.uses(reading));
        creator.let_in(reading, 21).unwrap();
        creator.let_in(writing, 21).unwrap();
        child.write_all(writing, b"hi");
        assert_eq!(child.read_exactly(reading, 2), b"hi");
    }
}

#[test]
fn the_same_admission_twice_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(21, &creator, &[reading]);
    for _ in 0..100 {
        creator.let_in(writing, 22).unwrap();
    }
    // They count as one of the 64.
    for number in 100..163 {
        creator.let_in(reading, number).unwrap();
    }
    assert_eq!(creator.let_in(reading, 163), Err(Error::LimitReached));
    creator.close(writing).unwrap();
    let read = reader.begin_read(reading, 1);
    assert!(read.is_waiting());
    // One `take_back` ends them all.
    creator.take_back(22).unwrap();
    assert_eq!(read.count(), Ok(0));
}

/// "If the program uses the stream already, nothing changes."
#[test]
fn a_user_that_is_admitted_again_is_still_one_user() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(21, &creator, &[reading]);
    let writer = world.child(22, &creator, &[writing]);
    creator.let_in(writing, 22).unwrap();
    creator.close(writing).unwrap();
    assert!(writer.uses(writing));
    let read = reader.begin_read(reading, 1);
    writer.close(writing).unwrap();
    assert!(!writer.uses(writing));
    assert_eq!(read.count(), Ok(0));
}

/// Two programs admit the same one. Each admission belongs to whoever has given it.
#[test]
fn take_back_ends_only_what_the_caller_has_given() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(21, &creator, &[reading]);
    let friend = world.child(22, &creator, &[writing]);
    creator.let_in(writing, 31).unwrap();
    friend.let_in(writing, 31).unwrap();
    creator.close(writing).unwrap();
    friend.close(writing).unwrap();
    let read = reader.begin_read(reading, 1);
    // Neither somebody else's, nor those for another program.
    world.new_program(23, 1).take_back(31).unwrap();
    creator.take_back(32).unwrap();
    friend.take_back(31).unwrap();
    assert!(read.is_waiting());
    creator.take_back(31).unwrap();
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn take_back_ends_the_admissions_to_all_streams() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let pipes = [(); 4].map(|()| creator.make().unwrap());
    for (reading, writing) in pipes {
        creator.let_in(reading, 21).unwrap();
        creator.let_in(writing, 21).unwrap();
        creator.let_in(writing, 22).unwrap();
    }
    creator.take_back(21).unwrap();
    let [first, second] = [21, 22].map(|number| world.new_program(number, 20));
    for (reading, writing) in pipes {
        assert!(!first.uses(reading) && !first.uses(writing));
        assert!(second.uses(writing));
    }
}

#[test]
fn what_a_program_has_used_stays_after_take_back() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let child = world.child(21, &creator, &[reading]);
    // This one has not been used yet.
    creator.let_in(writing, 21).unwrap();
    creator.take_back(21).unwrap();
    assert!(child.uses(reading));
    assert!(!child.uses(writing));
}

#[test]
fn take_back_accepts_any_number() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let (reading, _) = program.make().unwrap();
    for number in [0, 1, 20, 21, LAST_PROGRAM, LAST_PROGRAM + 1, u64::MAX] {
        assert_eq!(program.take_back(number), Ok(()), "{number}");
    }
    assert!(program.uses(reading));
}

#[test]
fn a_program_can_have_64_admissions_waiting_and_not_65() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    for number in 100..132 {
        creator.let_in(reading, number).unwrap();
        creator.let_in(writing, number).unwrap();
    }
    assert_eq!(creator.let_in(reading, 200), Err(Error::LimitReached));
    // Another program has 64 of its own.
    let other = world.child(21, &world.new_program(20, 1), &[]);
    let (own, _) = other.make().unwrap();
    other.let_in(own, 200).unwrap();

    // One that is used does not wait any more. Program 100 uses two.
    world.new_program(100, 20).say_hello();
    creator.let_in(reading, 200).unwrap();
    creator.let_in(writing, 200).unwrap();
    assert_eq!(creator.let_in(reading, 201), Err(Error::LimitReached));
    // The same for one that is taken back.
    creator.take_back(131).unwrap();
    creator.let_in(reading, 201).unwrap();
    creator.let_in(writing, 201).unwrap();
    assert_eq!(creator.let_in(reading, 202), Err(Error::LimitReached));
    // The refused ones are not there.
    assert!(!world.new_program(202, 20).uses(reading));
    assert!(world.new_program(201, 20).uses(writing));
}

#[test]
fn a_user_of_31_streams_can_become_one_of_32() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let child = world.new_program(21, 20);
    let pipes = [(); 16].map(|()| child.make().unwrap());
    child.close(pipes[0].0).unwrap();
    let (reading, writing) = creator.make().unwrap();
    creator.let_in(reading, 21).unwrap();
    assert!(child.uses(reading));

    // Now there are 32, so the server forgets the next one.
    creator.let_in(writing, 21).unwrap();
    assert!(!child.uses(writing));
    child.close(reading).unwrap();
    assert!(!child.uses(writing));
    creator.let_in(writing, 21).unwrap();
    assert!(child.uses(writing));
}

#[test]
fn an_admission_that_is_forgotten_for_lack_of_room_is_no_user() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let child = world.new_program(21, 20);
    for _ in 0..16 {
        child.make().unwrap();
    }
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(22, &creator, &[reading]);
    creator.let_in(writing, 21).unwrap();
    creator.close(writing).unwrap();
    let read = reader.begin_read(reading, 1);
    assert!(read.is_waiting());
    child.say_hello();
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn an_admission_outlives_the_use_of_its_giver() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    for stream in [reading, writing] {
        creator.let_in(stream, 21).unwrap();
        creator.close(stream).unwrap();
    }
    let child = world.new_program(21, 20);
    assert!(child.uses(reading) && child.uses(writing));
    assert!(!creator.uses(reading));
}

/// Fills the server with programs, whatever number it has room for. A program that finds no
/// room keeps its admissions.
#[test]
fn an_admission_waits_until_the_server_has_room_for_the_program() {
    let root = StandIn::root();
    let world = World::new(&root);
    let creator = world.new_program(20, 1);
    let (reading, writing) = creator.make().unwrap();
    let reader = world.child(21, &creator, &[reading]);
    creator.let_in(writing, 22).unwrap();
    creator.close(writing).unwrap();
    let mut last = 100;
    while let Ok(answer) = world.new_program(last, 1).ask(BUFFER, &[]) {
        assert_eq!(answer[1], 16);
        last += 1;
        assert!(last < 10_000, "the server has room for everybody");
    }
    let mut late = world.new_program(22, 20);
    for _ in 0..2 {
        assert_eq!(late.ask(BUFFER, &[]), Err(Error::LimitReached));
    }
    let read = reader.begin_read(reading, 9);
    assert!(read.is_waiting());
    world.end(100);
    late.open_buffer();
    late.write_all(writing, b"late");
    assert_eq!(reader.bytes(&read).unwrap()[0], b'l');
}
