//! Programs that end while they wait, before they begin, and as the last user.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn a_program_that_ends_is_no_user_any_more() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    writer.write_all(writing, b"rest");
    world.end(writer.number);
    assert_eq!(reader.read_exactly(reading, 4), b"rest");
    assert_eq!(reader.read(reading, 1), Ok(Vec::new()));

    let (reader, writer, _, writing) = world.pipe(30);
    writer.write_all(writing, b"lost");
    world.end(reader.number);
    let result = writer.begin_write(writing, b"x").count();
    assert!(is_own(&result, NO_READER), "{result:?}");
}

#[test]
fn the_end_of_the_last_writer_answers_a_waiting_reader() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, _) = world.pipe(20);
    let read = reader.begin_read(reading, 1);
    assert!(read.is_waiting());
    world.end(writer.number);
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn the_end_of_the_last_reader_answers_a_waiting_writer() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, _, writing) = world.pipe(20);
    writer.write_all(writing, &pattern(1, PIPE_SIZE));
    let write = writer.begin_write(writing, b"x");
    assert!(write.is_waiting());
    world.end(reader.number);
    assert!(is_own(&write.count(), NO_READER));
}

#[test]
fn others_go_on_when_one_of_several_users_ends() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let readers = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let writers = [23, 24].map(|number| world.child(number, &maker, &[writing]));
    world.end(20);
    let read = readers[0].begin_read(reading, 9);
    world.end(24);
    assert!(read.is_waiting());
    writers[0].write_all(writing, b"a");
    assert_eq!(readers[0].bytes(&read).unwrap(), b"a");
    world.end(21);
    writers[0].write_all(writing, b"b");
    assert_eq!(readers[1].read_exactly(reading, 1), b"b");
}

#[test]
fn a_waiting_reader_that_ends_takes_no_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let of_first = first.begin_read(reading, 9);
    let of_second = second.begin_read(reading, 9);
    world.end(21);
    maker.write_all(writing, b"for 22");
    assert!(of_first.is_waiting(), "nobody waits for this answer");
    assert_eq!(second.bytes(&of_second).unwrap()[0], b'f');
}

/// The program has ended, but the server has not heard of it yet. "Each byte goes to one of
/// them", and this one does not read any more.
#[test]
fn a_reader_that_has_ended_unnoticed_takes_no_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    first.begin_read(reading, 9);
    let of_second = second.begin_read(reading, 2);
    world.end_silently(21);
    maker.write_all(writing, b"abcd");
    let mut arrived = second.bytes(&of_second).unwrap();
    arrived.extend(maker.read_exactly(reading, 4 - arrived.len()));
    assert_eq!(arrived, b"abcd");

    // The same without another reader: the bytes wait for the next one.
    second.begin_read(reading, 9);
    world.end_silently(22);
    maker.write_all(writing, b"efgh");
    assert_eq!(maker.read_exactly(reading, 4), b"efgh");
    world.announce();
    assert!(maker.begin_read(reading, 1).is_waiting());
}

#[test]
fn a_waiting_writer_that_ends_brings_no_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(2, PIPE_SIZE);
    writer.write_all(writing, &all);
    writer.begin_write(writing, b"never");
    world.end(writer.number);
    assert!(reader.read_exactly(reading, PIPE_SIZE) == all);
    assert_eq!(reader.read(reading, 1), Ok(Vec::new()));
}

/// The page leaves open whether the bytes of this writer arrive: a request of a program that
/// has ended may or may not be carried out. But they cannot arrive in part and out of order,
/// and the next writer goes on.
#[test]
fn a_writer_that_has_ended_unnoticed_does_not_stop_the_next_one() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let all = pattern(3, PIPE_SIZE);
    maker.write_all(writing, &all);
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[writing]));
    first.begin_write(writing, b"1");
    let of_second = second.begin_write(writing, b"2");
    world.end_silently(21);
    assert!(maker.read_exactly(reading, PIPE_SIZE) == all);
    assert_eq!(of_second.count(), Ok(1));
    world.announce();
    let first = maker.read_exactly(reading, 1);
    if first == b"1" {
        assert_eq!(maker.read_exactly(reading, 1), b"2");
    } else {
        assert_eq!(first, b"2");
    }
    assert!(maker.begin_read(reading, 1).is_waiting());
}

#[test]
fn the_place_of_a_waiting_program_that_ends_is_free() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, _writing) = maker.make().unwrap();
    for number in 100..130 {
        let reader = world.child(number, &maker, &[reading]);
        assert!(reader.begin_read(reading, 1).is_waiting());
    }
    assert_eq!(maker.read(reading, 1), Err(Error::LimitReached));
    world.end(115);
    let read = maker.begin_read(reading, 1);
    assert!(read.is_waiting());
}

/// More programs than can wait at once end while they wait.
#[test]
fn a_hundred_programs_can_wait_and_end_one_after_the_other() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let (full, into_full) = maker.make().unwrap();
    let all = pattern(4, PIPE_SIZE);
    maker.write_all(into_full, &all);
    for number in 100..200 {
        let program = world.child(number, &maker, &[reading, into_full]);
        let waiter = if number % 2 == 0 {
            program.begin_read(reading, 1)
        } else {
            program.begin_write(into_full, b"x")
        };
        assert!(waiter.is_waiting(), "program {number} does not wait");
        world.end(number);
    }
    maker.write_all(writing, b"a");
    assert_eq!(maker.read_exactly(reading, 1), b"a");
    assert!(maker.read_exactly(full, PIPE_SIZE) == all);
}

#[test]
fn a_program_that_is_admitted_but_never_starts_keeps_the_pipe_open() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.program(20, 1);
    // One pipe where a writer is missing, and one where a reader is.
    let (reading, writing) = shell.make().unwrap();
    let (other, into_other) = shell.make().unwrap();
    let reader = world.child(21, &shell, &[reading]);
    let writer = world.child(22, &shell, &[into_other]);
    shell.let_in(writing, 31).unwrap();
    shell.let_in(other, 31).unwrap();
    for stream in [reading, writing, other, into_other] {
        shell.close(stream).unwrap();
    }
    writer.write_all(into_other, &pattern(5, PIPE_SIZE));
    let read = reader.begin_read(reading, 1);
    let write = writer.begin_write(into_other, b"x");
    world.end(31);
    assert!(read.is_waiting() && write.is_waiting());
    shell.take_back(31).unwrap();
    assert_eq!(read.count(), Ok(0));
    assert!(is_own(&write.count(), NO_READER));
    assert_eq!(world.free_pipes(100), MAX_PIPES - 2);
}

/// "It ends with that program." Program 31 has never begun, and program 20 cannot call
/// `take_back` any more.
#[test]
fn the_admissions_that_a_program_has_given_end_with_it() {
    let root = StandIn::root();
    let world = World::new(&root);
    let giver = world.program(20, 1);
    let (reading, writing) = giver.make().unwrap();
    let (other, into_other) = giver.make().unwrap();
    let reader = world.child(21, &giver, &[reading]);
    let writer = world.child(22, &giver, &[into_other]);
    giver.let_in(writing, 31).unwrap();
    giver.let_in(other, 31).unwrap();
    for stream in [reading, writing, other, into_other] {
        giver.close(stream).unwrap();
    }
    writer.write_all(into_other, &pattern(6, PIPE_SIZE));
    let read = reader.begin_read(reading, 1);
    let write = writer.begin_write(into_other, b"x");
    world.end(20);
    assert_eq!(read.count(), Ok(0));
    assert!(is_own(&write.count(), NO_READER));
    let late = world.new_program(31, 20);
    assert!(!late.uses(writing) && !late.uses(other));
}

/// What the program has used is its own, also without the one that has admitted it.
#[test]
fn an_admission_that_was_used_outlives_its_giver() {
    let root = StandIn::root();
    let world = World::new(&root);
    let giver = world.new_program(20, 1);
    let (reading, writing) = giver.make().unwrap();
    let child = world.child(21, &giver, &[reading, writing]);
    world.end(20);
    child.write_all(writing, b"on");
    assert_eq!(child.read_exactly(reading, 2), b"on");
}

/// An admission for a program that uses others here already stays after its end too.
#[test]
fn a_program_that_ends_before_its_next_request_leaves_the_new_admission() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.new_program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let reader = world.child(21, &maker, &[reading]);
    let _child = world.program(22, 20);
    maker.let_in(writing, 22).unwrap();
    maker.close(writing).unwrap();
    let read = reader.begin_read(reading, 1);
    world.end(22);
    assert!(read.is_waiting());
    maker.take_back(22).unwrap();
    assert_eq!(read.count(), Ok(0));
}

#[test]
fn a_program_that_ends_with_both_ends_takes_the_pipe_along() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let mut last = 0;
    for _ in 0..16 {
        let (reading, writing) = program.make().unwrap();
        program.write_all(writing, b"x");
        program.read_exactly(reading, 1);
        last = reading;
    }
    assert!(program.begin_read(last, 1).is_waiting());
    world.end(20);
    assert_eq!(world.free_pipes(100), MAX_PIPES);
}

#[test]
fn several_programs_can_end_before_the_server_hears_of_it() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let readers = [21, 22, 23].map(|number| world.child(number, &maker, &[reading]));
    let _writers = [24, 25].map(|number| world.child(number, &maker, &[writing]));
    let reads = readers.each_ref().map(|one| one.begin_read(reading, 1));
    for number in [20, 21, 25, 24, 22] {
        world.end_silently(number);
    }
    // Nobody can know it yet.
    assert!(reads[2].is_waiting());
    world.announce();
    assert_eq!(reads[2].count(), Ok(0));
    world.end(23);
    assert_eq!(world.free_pipes(100), MAX_PIPES);
    // A signal without a reason does no harm.
    world.announce();
    world.server.signal(1 << 63);
    assert_eq!(world.free_pipes(200), MAX_PIPES);
}

/// A request of a program that has ended can still arrive. The server keeps nothing for it.
#[test]
fn a_program_that_has_ended_gets_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let known = world.program(20, 1);
    let new = world.new_program(21, 1);
    world.end(20);
    world.end(21);
    for program in [&known, &new] {
        assert_eq!(program.make(), Err(Error::Gone));
        assert_eq!(program.ask(BUFFER, &[]), Err(Error::Gone));
    }
    assert_eq!(world.free_pipes(100), MAX_PIPES);
}

/// More programs than the server has memory for, one after the other.
#[test]
fn the_buffer_of_a_program_ends_with_it_and_the_next_one_is_empty() {
    let root = StandIn::root();
    let world = World::new(&root);
    for number in 100..400 {
        let program = world.program(number, 1);
        assert!(program.get(BUFFER_SIZE).iter().all(|byte| *byte == 0));
        program.put(&[b'x'; BUFFER_SIZE]);
        world.end(number);
    }
}
