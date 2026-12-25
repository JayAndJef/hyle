//! What goes through a pipe, and what happens at both of its ends.

use runtime::stand_in::StandIn;

use crate::common::*;

#[test]
fn bytes_arrive_in_the_order_in_which_they_were_written() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(1, 3_000);
    let mut rest = &all[..];
    for size in [1, 7, 500, 2, 1_490, 1_000] {
        let (part, others) = rest.split_at(size);
        writer.write_all(writing, part);
        rest = others;
    }
    let mut arrived = Vec::new();
    for size in [3, 1, 1_996, 1_000] {
        arrived.extend(reader.read_exactly(reading, size));
    }
    assert!(arrived == all);
    assert!(reader.begin_read(reading, 1).is_waiting());
}

/// Fills and empties the pipe in uneven pieces, so that the bytes go round in any ring.
#[test]
fn bytes_stay_in_order_when_far_more_go_through_than_the_pipe_holds() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(2, 1_000_000);
    let (mut written, mut read) = (0, 0);
    let sizes = [1, 65_536, 40_000, 25_537, 4_096, 65_535, 12_345];
    for round in 0.. {
        if read == all.len() {
            break;
        }
        let size = sizes[round % 7].min(PIPE_SIZE - (written - read));
        let end = all.len().min(written + size);
        writer.write_all(writing, &all[written..end]);
        written = end;
        let size = sizes[round % 5].min(written - read);
        let part = reader.read_exactly(reading, size);
        assert!(part == all[read..read + size], "after {read} bytes");
        read += size;
    }
}

#[test]
fn two_pipes_do_not_mix() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (first, into_first) = program.make().unwrap();
    let (second, into_second) = program.make().unwrap();
    for _ in 0..10 {
        program.write_all(into_first, b"one");
        program.write_all(into_second, b"second");
    }
    assert_eq!(program.read_exactly(second, 60), b"second".repeat(10));
    assert_eq!(program.read_exactly(first, 30), b"one".repeat(10));
}

#[test]
fn a_pipe_holds_65536_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(3, PIPE_SIZE);
    writer.write_all(writing, &all);
    assert!(writer.begin_write(writing, b"x").is_waiting());
    assert!(reader.read_exactly(reading, PIPE_SIZE) == all);
}

#[test]
fn with_room_for_one_byte_write_takes_that_one() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    writer.write_all(writing, &pattern(4, PIPE_SIZE - 1));
    assert_eq!(writer.write(writing, b"abc"), Ok(1));
    assert!(writer.begin_write(writing, b"bc").is_waiting());
    reader.read_exactly(reading, PIPE_SIZE - 1);
    assert_eq!(reader.read(reading, 3).unwrap()[0], b'a');
}

#[test]
fn a_waiting_write_gets_room_as_soon_as_one_byte_is_read() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(5, PIPE_SIZE);
    writer.write_all(writing, &all);
    let more = pattern(6, 1_000);
    let write = writer.begin_write(writing, &more);
    assert!(write.is_waiting());
    assert_eq!(reader.read(reading, 1).unwrap(), all[..1]);
    assert_eq!(write.count(), Ok(1));
    assert!(reader.read_exactly(reading, PIPE_SIZE) == [&all[1..], &more[..1]].concat());
    assert!(reader.begin_read(reading, 1).is_waiting());
}

/// The largest request waits, and all of its bytes come from the right place.
#[test]
fn a_waiting_write_of_a_whole_buffer_arrives_complete() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    writer.write_all(writing, &pattern(7, PIPE_SIZE));
    let more = pattern(8, BUFFER_SIZE);
    let write = writer.begin_write(writing, &more);
    let mut arrived = reader.read_exactly(reading, PIPE_SIZE);
    let taken = write.count().unwrap();
    assert!((1..=BUFFER_SIZE).contains(&taken));
    writer.write_all(writing, &more[taken..]);
    arrived.extend(reader.read_exactly(reading, BUFFER_SIZE));
    assert!(arrived == [pattern(7, PIPE_SIZE), more].concat());
}

#[test]
fn a_waiting_read_gets_its_answer_with_the_first_byte() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let read = reader.begin_read(reading, BUFFER_SIZE);
    assert!(read.is_waiting());
    writer.say_hello();
    assert!(read.is_waiting());
    writer.write_all(writing, b"x");
    assert_eq!(reader.bytes(&read).unwrap(), b"x");
}

#[test]
fn a_read_returns_what_is_there_and_leaves_the_rest() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    writer.write_all(writing, b"abcdef");
    // More than there is: it does not wait for the others.
    let some = reader.read(reading, BUFFER_SIZE).unwrap();
    assert!(!some.is_empty() && b"abcdef".starts_with(&some));
    reader.read_exactly(reading, 6 - some.len());
    writer.write_all(writing, b"abcdef");
    assert_eq!(reader.read_exactly(reading, 2), b"ab");
    assert_eq!(reader.read_exactly(reading, 4), b"cdef");
}

#[test]
fn after_the_last_writer_readers_get_the_rest_and_then_the_end() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(9, PIPE_SIZE);
    writer.write_all(writing, &all);
    writer.close(writing).unwrap();
    assert!(reader.read_exactly(reading, PIPE_SIZE) == all);
    for _ in 0..3 {
        assert_eq!(reader.read(reading, 10), Ok(Vec::new()));
    }
    // The end is no reason to lose the stream.
    assert_eq!(reader.direction(reading), Ok(1));
}

#[test]
fn a_pipe_into_which_nobody_has_written_ends_at_once() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    program.close(writing).unwrap();
    assert_eq!(program.read(reading, 1), Ok(Vec::new()));
}

#[test]
fn the_end_reaches_every_waiting_reader() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.new_program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let readers = [21, 22, 23].map(|number| world.child(number, &maker, &[reading]));
    let reads = readers.each_ref().map(|one| one.begin_read(reading, 10));
    maker.close(reading).unwrap();
    assert!(reads.iter().all(Waiter::is_waiting));
    maker.close(writing).unwrap();
    for read in reads {
        assert_eq!(read.count(), Ok(0));
    }
}

/// The page: "a reader waits for bytes that can only come from itself".
#[test]
fn a_reader_that_can_write_itself_waits() {
    let root = StandIn::root();
    let world = World::new(&root);
    let alone = world.program(20, 1);
    let (reading, _) = alone.make().unwrap();
    assert!(alone.begin_read(reading, 1).is_waiting());
}

#[test]
fn a_writer_that_can_read_itself_waits_when_the_pipe_is_full() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (_, writing) = program.make().unwrap();
    program.write_all(writing, &pattern(10, PIPE_SIZE));
    assert!(program.begin_write(writing, b"x").is_waiting());
}

#[test]
fn without_a_reader_write_fails_with_no_reader() {
    let root = StandIn::root();
    let world = World::new(&root);
    // An empty pipe, one with some bytes, and a full one.
    for (number, bytes) in [(20, 0), (30, 5), (40, PIPE_SIZE)] {
        let (reader, writer, reading, writing) = world.pipe(number);
        writer.write_all(writing, &pattern(11, bytes));
        reader.close(reading).unwrap();
        for _ in 0..2 {
            let result = writer.begin_write(writing, b"x").count();
            assert!(is_own(&result, NO_READER), "{result:?}");
        }
        assert_eq!(writer.direction(writing), Ok(2));
    }
}

#[test]
fn every_waiting_write_fails_when_the_last_reader_closes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    maker.write_all(writing, &pattern(12, PIPE_SIZE));
    let writers = [21, 22, 23].map(|number| world.child(number, &maker, &[writing]));
    let writes = writers.each_ref().map(|one| one.begin_write(writing, b"x"));
    let other_reader = world.child(24, &maker, &[reading]);
    maker.close(reading).unwrap();
    assert!(writes.iter().all(Waiter::is_waiting));
    other_reader.close(reading).unwrap();
    for write in writes {
        assert!(is_own(&write.count(), NO_READER));
    }
}

#[test]
fn a_stream_ends_only_with_its_last_user() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let reader = world.child(21, &maker, &[reading]);
    let writer = world.child(22, &maker, &[writing]);
    maker.close(writing).unwrap();
    maker.close(reading).unwrap();
    let read = reader.begin_read(reading, 10);
    assert!(read.is_waiting());
    writer.write_all(writing, b"abc");
    assert_eq!(reader.bytes(&read).unwrap()[0], b'a');
}

#[test]
fn each_byte_goes_to_one_of_several_readers() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let other = world.child(21, &maker, &[reading]);
    let all = pattern(13, 1_000);
    maker.write_all(writing, &all);
    let mut arrived = Vec::new();
    for round in 0..100 {
        let reader = if round % 3 == 0 { &other } else { &maker };
        arrived.extend(reader.read_exactly(reading, 10));
    }
    assert!(arrived == all);
}
