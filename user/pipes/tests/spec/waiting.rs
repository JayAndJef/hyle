//! Who waits, for how long, and how many can.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

/// Lets programs from `first` on read from an empty pipe until `count` of them wait. Program 20
/// has made the pipe and uses both ends, but does not wait.
fn crowd<'w, 'a>(
    world: &'w World<'a>,
    maker: &Program<'w, 'a>,
    reading: u64,
    count: u64,
) -> Vec<(Program<'w, 'a>, Waiter<'w, 'a>)> {
    let mut crowd = Vec::new();
    for number in 100..100 + count {
        let reader = world.child(number, maker, &[reading]);
        let read = reader.begin_read(reading, 1);
        assert!(read.is_waiting(), "program {number} does not wait");
        crowd.push((reader, read));
    }
    crowd
}

#[test]
fn the_reader_that_has_waited_longest_gets_its_answer_first() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    // The numbers of the programs are not in the order in which they wait.
    let readers = [25, 21, 23].map(|number| world.child(number, &maker, &[reading]));
    let reads = readers.each_ref().map(|one| one.begin_read(reading, 1));
    for (index, byte) in b"abc".iter().copied().enumerate() {
        maker.write_all(writing, &[byte]);
        assert_eq!(readers[index].bytes(&reads[index]).unwrap(), [byte]);
        assert!(reads[index + 1..].iter().all(Waiter::is_waiting));
    }
}

#[test]
fn one_write_can_answer_several_readers() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let readers = [25, 21, 23].map(|number| world.child(number, &maker, &[reading]));
    let reads = readers.each_ref().map(|one| one.begin_read(reading, 2));
    assert_eq!(maker.write(writing, b"abcdefgh"), Ok(8));
    // Nobody waits while there are bytes. How many each one gets is open.
    let mut arrived = Vec::new();
    for (reader, read) in readers.iter().zip(&reads) {
        let bytes = reader.bytes(read).unwrap();
        assert!((1..=2).contains(&bytes.len()));
        arrived.extend(bytes);
    }
    arrived.extend(maker.read_exactly(reading, 8 - arrived.len()));
    assert_eq!(arrived, b"abcdefgh");
}

#[test]
fn one_read_can_make_room_for_several_writers() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    maker.write_all(writing, &pattern(1, PIPE_SIZE));
    let writers = [25, 21, 23].map(|number| world.child(number, &maker, &[writing]));
    let texts = [b"aaaa", b"bbbb", b"cccc"];
    let mut writes = Vec::new();
    for (writer, text) in writers.iter().zip(texts) {
        writes.push(writer.begin_write(writing, text));
    }
    assert!(writes.iter().all(Waiter::is_waiting));
    maker.read_exactly(reading, PIPE_SIZE);
    let mut expected = Vec::new();
    for (write, text) in writes.iter().zip(texts) {
        let taken = write.count().unwrap();
        assert!((1..=4).contains(&taken));
        expected.extend(&text[..taken]);
    }
    assert_eq!(maker.read_exactly(reading, expected.len()), expected);
    assert!(maker.begin_read(reading, 1).is_waiting());
}

#[test]
fn the_writer_that_has_waited_longest_gets_room_first() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    maker.write_all(writing, &pattern(2, PIPE_SIZE));
    let writers = [25, 21, 23].map(|number| world.child(number, &maker, &[writing]));
    let writes = writers.each_ref().map(|one| one.begin_write(writing, b"x"));
    for index in 0..3 {
        maker.read_exactly(reading, 1);
        assert_eq!(writes[index].count(), Ok(1));
        assert!(writes[index + 1..].iter().all(Waiter::is_waiting));
    }
}

#[test]
fn thirty_programs_can_wait_and_the_next_one_gets_limit_reached() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let late = world.child(21, &maker, &[reading]);
    let crowd = crowd(&world, &maker, reading, MAX_WAITING);
    for _ in 0..3 {
        assert_eq!(late.read(reading, 1), Err(Error::LimitReached));
    }
    // One gets an answer, so another one can wait.
    maker.write_all(writing, b"a");
    assert_eq!(crowd[0].0.bytes(&crowd[0].1).unwrap(), b"a");
    let read = late.begin_read(reading, 1);
    assert!(read.is_waiting());
    assert_eq!(maker.read(reading, 1), Err(Error::LimitReached));
    // The refused requests have no place in the queue.
    for (reader, read) in &crowd[1..] {
        maker.write_all(writing, b"b");
        assert_eq!(reader.bytes(read).unwrap(), b"b");
    }
    assert!(read.is_waiting());
    maker.write_all(writing, b"c");
    assert_eq!(late.bytes(&read).unwrap(), b"c");
}

/// Readers and writers of several pipes share the 30 places.
#[test]
fn the_limit_counts_reads_and_writes_of_all_pipes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let mut waiters = Vec::new();
    for index in 0..15 {
        let (reading, writing) = maker.make().unwrap();
        let both = [0, 1].map(|end| {
            let number = 100 + 2 * index + end;
            world.child(number, &maker, &[reading, writing])
        });
        maker.close(reading).unwrap();
        maker.close(writing).unwrap();
        if index % 2 == 0 {
            both[0].write_all(writing, &pattern(3, PIPE_SIZE));
            waiters.extend(both.each_ref().map(|one| one.begin_write(writing, b"x")));
        } else {
            waiters.extend(both.each_ref().map(|one| one.begin_read(reading, 1)));
        }
    }
    assert_eq!(waiters.len(), 30);
    assert!(waiters.iter().all(Waiter::is_waiting));

    let (reading, writing) = maker.make().unwrap();
    assert_eq!(maker.read(reading, 1), Err(Error::LimitReached));
    // Requests that need not wait work as before.
    let all = pattern(4, PIPE_SIZE);
    maker.write_all(writing, &all);
    assert_eq!(maker.write(writing, b"x"), Err(Error::LimitReached));
    assert!(maker.read_exactly(reading, PIPE_SIZE) == all);
    maker.close(writing).unwrap();
    assert_eq!(maker.read(reading, 1), Ok(Vec::new()));
    assert!(waiters.iter().all(Waiter::is_waiting));
}

#[test]
fn a_write_without_a_reader_does_not_need_a_place() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, _writing) = maker.make().unwrap();
    let (other, into_other) = maker.make().unwrap();
    maker.write_all(into_other, &pattern(5, PIPE_SIZE));
    maker.close(other).unwrap();
    let crowd = crowd(&world, &maker, reading, MAX_WAITING);
    let result = maker.begin_write(into_other, b"x").count();
    assert!(is_own(&result, NO_READER), "{result:?}");
    assert!(crowd.iter().all(|(_, read)| read.is_waiting()));
}

/// From the page about the protocol: a server keeps one request for each program, and ends the
/// older one before it looks at the new one.
#[test]
fn a_second_request_ends_the_first_one() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let requests: [(u64, &[u64]); 8] = [
        (DESCRIBE, &[]),
        (BUFFER, &[]),
        (KIND, &[reading]),
        (READ, &[reading, 0]),
        (READ, &[999, 1]),
        (MAKE, &[1]),
        (0xe_0011, &[]),
        (0, &[]),
    ];
    for (label, words) in requests {
        let read = reader.begin_read(reading, 10);
        assert!(read.is_waiting());
        assert!(!reader.begin(label, words).is_waiting());
        assert_eq!(read.result(), Some(Err(Error::Gone)), "{label:#x}");
        // Nobody reads any more, so the byte stays in the pipe.
        writer.write_all(writing, b"x");
        assert_eq!(read.result(), Some(Err(Error::Gone)));
        assert_eq!(reader.read_exactly(reading, 1), b"x");
    }
}

#[test]
fn a_write_that_was_given_up_brings_no_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let all = pattern(6, PIPE_SIZE);
    writer.write_all(writing, &all);
    let write = writer.begin_write(writing, b"lost");
    assert!(write.is_waiting());
    writer.say_hello();
    assert_eq!(write.result(), Some(Err(Error::Gone)));
    assert!(reader.read_exactly(reading, PIPE_SIZE) == all);
    assert!(reader.begin_read(reading, 1).is_waiting());
}

#[test]
fn who_asks_again_waits_behind_the_others() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let given_up = first.begin_read(reading, 1);
    let of_second = second.begin_read(reading, 1);
    let of_first = first.begin_read(reading, 1);
    assert_eq!(given_up.result(), Some(Err(Error::Gone)));
    maker.write_all(writing, b"a");
    assert_eq!(second.bytes(&of_second).unwrap(), b"a");
    assert!(of_first.is_waiting());
    maker.write_all(writing, b"b");
    assert_eq!(first.bytes(&of_first).unwrap(), b"b");
}

/// The program gives up its own place, so there is one for its new request.
#[test]
fn one_of_thirty_can_ask_again() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, _writing) = maker.make().unwrap();
    let crowd = crowd(&world, &maker, reading, MAX_WAITING);
    let again = crowd[7].0.begin_read(reading, 1);
    assert!(again.is_waiting());
    assert_eq!(crowd[7].1.result(), Some(Err(Error::Gone)));
    assert_eq!(maker.read(reading, 1), Err(Error::LimitReached));
    crowd[9].0.say_hello();
    assert!(maker.begin_read(reading, 1).is_waiting());
}

/// The first request of a program ends the admission of a stranger. That was the last writer of
/// a pipe, so its reader gets the end, and its place is free for this same request.
#[test]
fn a_request_can_free_the_place_that_it_needs() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, _writing) = maker.make().unwrap();
    let late = world.child(21, &maker, &[reading]);
    let _crowd = crowd(&world, &maker, reading, MAX_WAITING - 1);
    let stranger = world.program(30, 1);
    let (other, into_other) = stranger.make().unwrap();
    stranger.let_in(into_other, 21).unwrap();
    stranger.close(into_other).unwrap();
    let of_stranger = stranger.begin_read(other, 1);
    assert!(of_stranger.is_waiting());
    let read = late.begin_read(reading, 1);
    assert!(read.is_waiting());
    assert_eq!(of_stranger.count(), Ok(0));
}
