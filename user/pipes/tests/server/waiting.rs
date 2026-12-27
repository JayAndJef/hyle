//! Who waits, for how long, and in which order the answers come.

use pipes::REPLIES;
use protocol::Error;
use protocol::programs::MAX_OBJECTS;
use runtime::stand_in::StandIn;

use crate::common::*;

/// The most programs that can wait in `read` and `write` together.
const MOST: u64 = 30;

#[test]
fn a_reader_waits_until_there_are_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let request = reader.read(pipe.reading, 100);
    assert_eq!(count(&request), None);
    writer.put(pipe.writing, b"x");
    assert_eq!(reader.bytes(&request).unwrap(), b"x");
}

#[test]
fn a_writer_waits_until_there_is_room_for_one_byte() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let bytes = pattern(1, SIZE);
    writer.put(pipe.writing, &bytes);
    let request = writer.write(pipe.writing, b"xyz");
    assert_eq!(count(&request), None);
    assert_eq!(reader.get(pipe.reading, 1), bytes[..1]);
    // Only one of the three fits.
    assert_eq!(count(&request), Some(Ok(1)));
    let rest = reader.get(pipe.reading, SIZE);
    assert!(rest == [&bytes[1..], b"x"].concat());
}

/// One large `read` can let several writers go on, the first one first.
#[test]
fn writers_go_on_in_their_order() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 4);
    let reader = &pipe.readers[0];
    let bytes = pattern(1, SIZE);
    pipe.writers[3].put(pipe.writing, &bytes);
    let texts: [&[u8]; 4] = [b"one", b"two", b"three", b"four"];
    let writers = pipe.writers.iter().zip(texts);
    let requests: Vec<_> = writers
        .map(|(writer, text)| writer.write(pipe.writing, text))
        .collect();
    let answers = || requests.iter().map(count).collect::<Vec<_>>();
    assert_eq!(answers(), [None; 4]);
    assert_eq!(reader.get(pipe.reading, 5).len(), 5);
    // The second one has got room for two of its bytes.
    assert_eq!(answers(), [Some(Ok(3)), Some(Ok(2)), None, None]);
    assert_eq!(reader.get(pipe.reading, 9).len(), 9);
    assert_eq!(
        answers(),
        [Some(Ok(3)), Some(Ok(2)), Some(Ok(5)), Some(Ok(4))]
    );
    let rest = reader.get(pipe.reading, SIZE);
    assert_eq!(rest[rest.len() - 14..], *b"onetwthreefour");
}

/// A new `write` cannot get in front of one that waits.
#[test]
fn nobody_overtakes_a_waiting_writer() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 3);
    let [a, b, c] = &pipe.writers[..] else {
        panic!("there are three");
    };
    a.put(pipe.writing, &pattern(1, SIZE));
    let first = a.write(pipe.writing, &pattern(2, SIZE));
    let reader = &pipe.readers[0];
    assert_eq!(reader.get(pipe.reading, 100).len(), 100);
    assert_eq!(count(&first), Some(Ok(100)));
    let second = b.write(pipe.writing, b"b");
    let third = c.write(pipe.writing, b"c");
    assert_eq!(reader.get(pipe.reading, 1).len(), 1);
    assert_eq!((count(&second), count(&third)), (Some(Ok(1)), None));
}

#[test]
fn thirty_programs_can_wait() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(MOST + 1, 2);
    // Half of them wait at another pipe, to write.
    let shell = world.shell();
    let full = shell.make().unwrap();
    shell.put(full.1, &pattern(1, SIZE));
    let (last, others) = pipe.readers.split_last().unwrap();
    let mut requests = Vec::new();
    for (index, reader) in others.iter().enumerate() {
        requests.push(if index % 2 == 0 {
            reader.read(pipe.reading, 1)
        } else {
            shell.let_in(full.1, reader.number).unwrap();
            reader.write(full.1, b"x")
        });
        assert_eq!(count(&requests[index]), None);
    }

    let refused = Some(Err(Error::LimitReached));
    assert_eq!(count(&last.read(pipe.reading, 1)), refused);
    let writer = &pipe.writers[0];
    shell.let_in(full.1, writer.number).unwrap();
    assert_eq!(count(&writer.write(full.1, b"x")), refused);
    // Other mistakes count before that.
    assert_eq!(last.ask(READ, &[pipe.reading, 0]), Err(wrong(2)));
    assert_eq!(last.ask(READ, &[99, 1]), Err(Error::NotFound));

    // Whatever need not wait still works, also reading, writing and the end of a pipe.
    writer.put(pipe.writing, b"1");
    assert_eq!(count(&requests[0]), Some(Ok(1)));
    requests[0] = others[0].read(pipe.reading, 1);
    assert_eq!(count(&requests[0]), None);
    let (reading, writing) = last.make().unwrap();
    last.put(writing, b"abc");
    assert_eq!(last.get(reading, 2), b"ab");
    last.close(writing).unwrap();
    assert_eq!(last.get(reading, 2), b"c");
    assert_eq!(last.get(reading, 2), b"");
    let (reading, writing) = last.make().unwrap();
    last.close(reading).unwrap();
    assert_eq!(count(&last.write(writing, b"x")), Some(Err(own(NO_READER))));

    // The answers come in the order in which the programs began to wait.
    pipe.writers[1].put(pipe.writing, b"23");
    let answers: Vec<_> = (0..8).map(|index| count(&requests[index])).collect();
    let one = Some(Ok(1));
    // The first one has begun again, so it is the last one by now.
    assert_eq!(answers, [None, None, one, None, one, None, None, None]);
    // Two places are free now.
    let waiting = last.read(pipe.reading, 1);
    assert_eq!(count(&waiting), None);
}

/// The admission of a program can be what others wait for. If it does not count, they go on, and
/// then there is a place for the program itself.
#[test]
fn a_place_becomes_free_before_a_request_needs_it() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (shell, creator) = (world.shell(), world.program(21));
    let (reading, writing) = shell.make().unwrap();
    let tools: Vec<_> = (100..100 + MOST)
        .map(|tool| world.tool(&shell, tool, &[reading]))
        .collect();
    let requests: Vec<_> = tools.iter().map(|tool| tool.read(reading, 1)).collect();
    let (other, _) = creator.make().unwrap();
    let late = world.program_of(creator.number, 50);
    late.buffer();
    // The shell is not its creator.
    shell.let_in(writing, late.number).unwrap();
    creator.let_in(other, late.number).unwrap();
    shell.close(writing).unwrap();
    assert!(requests.iter().all(|request| count(request).is_none()));

    assert_eq!(count(&late.read(other, 1)), None);
    let is_end = |request| count(request) == Some(Ok(0));
    assert!(requests.iter().all(is_end));
}

/// A program has one Thread. So with its next request, nobody waits for the first one any more.
#[test]
fn a_program_that_asks_something_new_waits_no_more() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(2, 1);
    let [a, b] = &pipe.readers[..] else {
        panic!("there are two");
    };
    let first = a.read(pipe.reading, 100);
    let second = b.read(pipe.reading, 100);
    // Also with a request that fails.
    assert_eq!(a.ask(0, &[]), Err(Error::UnknownOperation));
    assert_eq!(count(&first), Some(Err(Error::Gone)));
    pipe.writers[0].put(pipe.writing, b"x");
    assert_eq!(b.bytes(&second).unwrap(), b"x");
    // With a new `read`, it stands at the end of the row.
    let first = a.read(pipe.reading, 100);
    let second = b.read(pipe.reading, 100);
    let again = a.read(pipe.reading, 100);
    assert_eq!(count(&first), Some(Err(Error::Gone)));
    pipe.writers[0].put(pipe.writing, b"y");
    assert_eq!((count(&second), count(&again)), (Some(Ok(1)), None));
}

/// The bytes of a `write` that was given up never get into the pipe.
#[test]
fn a_write_that_was_given_up_writes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    let bytes = pattern(1, SIZE);
    writer.put(pipe.writing, &bytes);
    let request = writer.write(pipe.writing, b"lost");
    assert!(writer.uses(pipe.writing));
    assert_eq!(count(&request), Some(Err(Error::Gone)));
    assert!(reader.get(pipe.reading, SIZE) == bytes);
    writer.put(pipe.writing, b"x");
    assert_eq!(reader.get(pipe.reading, SIZE), b"x");
}

/// A place in the list is free again after each way in which waiting can stop.
#[test]
fn no_place_gets_lost() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(MOST, 1);
    for round in 0..100 {
        let requests: Vec<_> = pipe
            .readers
            .iter()
            .map(|reader| reader.read(pipe.reading, 1))
            .collect();
        assert!(requests.iter().all(|request| count(request).is_none()));
        if round % 2 == 0 {
            let bytes = pattern(round, MOST);
            pipe.writers[0].put(pipe.writing, &bytes);
            for (request, byte) in requests.iter().zip(bytes) {
                assert_eq!(count(request), Some(Ok(1)), "{byte}");
            }
        }
    }
    // Programs that end while they wait. New ones take their places.
    let shell = world.shell();
    for round in 0..5 {
        let (reading, writing) = shell.make().unwrap();
        let tools = 1_000 * (round + 1)..;
        let tools: Vec<_> = tools
            .take(MOST as usize / 2)
            .map(|tool| world.tool(&shell, tool, &[reading]))
            .collect();
        for reader in &pipe.readers {
            // Gives up what is left of the first part.
            reader.uses(pipe.reading);
        }
        let requests: Vec<_> = tools.iter().map(|tool| tool.read(reading, 1)).collect();
        assert!(requests.iter().all(|request| count(request).is_none()));
        for tool in &tools {
            world.end(tool.number);
        }
        shell.close(reading).unwrap();
        shell.close(writing).unwrap();
    }
    let requests = pipe.readers.iter();
    let requests: Vec<_> = requests
        .map(|reader| reader.read(pipe.reading, 1))
        .collect();
    assert!(requests.iter().all(|request| count(request).is_none()));
}

/// A program that has ended gets nothing, also if the server has not heard of it yet.
#[test]
fn bytes_for_a_program_that_has_ended_stay_for_the_next_one() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(2, 1);
    let _lost = pipe.readers[0].read(pipe.reading, 100);
    let request = pipe.readers[1].read(pipe.reading, 100);
    world.end_silently(31);
    pipe.writers[0].put(pipe.writing, b"abc");
    assert_eq!(pipe.readers[1].bytes(&request).unwrap(), b"abc");
    world.tell();
    pipe.writers[0].put(pipe.writing, b"def");
    assert_eq!(pipe.readers[1].get(pipe.reading, 9), b"def");
}

/// The page leaves open whether they are written. But a writer that has no answer must not
/// have written a part that nobody knows of.
#[test]
fn bytes_of_a_waiting_writer_that_has_ended_are_not_written() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 2);
    let [a, b] = &pipe.writers[..] else {
        panic!("there are two");
    };
    let bytes = pattern(1, SIZE);
    a.put(pipe.writing, &bytes);
    let _lost = a.write(pipe.writing, b"lost");
    let request = b.write(pipe.writing, b"b");
    world.end_silently(a.number);
    let reader = &pipe.readers[0];
    assert!(reader.get(pipe.reading, SIZE) == bytes);
    assert_eq!(count(&request), Some(Ok(1)));
    assert_eq!(reader.get(pipe.reading, SIZE), b"b");
}

/// `send` needs no answer. So nobody would get the bytes.
#[test]
fn a_request_without_a_caller_does_no_harm() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 1);
    let (reader, writer) = (&pipe.readers[0], &pipe.writers[0]);
    reader.buffer();
    let words = [pipe.reading, 10, 0, 0];
    writer.put(pipe.writing, b"abc");
    let request = Raw {
        label: READ,
        words,
        capability: None,
    };
    reader.client.send(&request);
    assert_eq!(reader.get(pipe.reading, 10), b"abc");
    for _ in 0..100 {
        reader.client.send(&request);
    }
    writer.put(pipe.writing, b"def");
    assert_eq!(reader.get(pipe.reading, 10), b"def");
}

#[test]
fn the_root_program_lets_the_server_have_all_its_objects() {
    // Its Notification is one more. No stand-in would notice this, only the real root program.
    let objects = u64::try_from(REPLIES).unwrap() + 1;
    assert!(objects <= MAX_OBJECTS, "{objects}");
}
