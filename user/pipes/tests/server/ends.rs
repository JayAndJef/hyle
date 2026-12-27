//! Everything that can happen to one end of a pipe, and who hears of it at the other one.
//!
//! An end has no user any more when the last one closes it or ends, when its last admission is
//! taken back or does not count, or when one of the two programs of that admission ends. Each of
//! these is tried with a reader and with a writer that waits, and also without anybody who waits.

use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

/// A way in which the last user of a stream goes.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// The program that has made the pipe closes it.
    Closed,
    /// A program that was admitted closes it.
    ClosedByTool,
    /// A program that was admitted ends.
    Ended,
    /// The program that was admitted has never asked anything, and the creator calls
    /// `take_back`.
    TakenBack,
    /// The program that was admitted ends without ever having asked anything.
    NeverAsked,
    /// The program that was admitted has ended before, so the admission never counts.
    EndedBefore,
    /// The program that was admitted has never asked anything, and its creator ends.
    CreatorEnded,
    /// The admission is from a program that is not the creator. So it is gone with the first
    /// request.
    NotFromCreator,
    /// The same, and the first request fails.
    NotFromCreatorAndWrong,
    /// The program that was admitted uses 64 streams already.
    NoRoom,
}

const WAYS: [Way; 10] = [
    Way::Closed,
    Way::ClosedByTool,
    Way::Ended,
    Way::TakenBack,
    Way::NeverAsked,
    Way::EndedBefore,
    Way::CreatorEnded,
    Way::NotFromCreator,
    Way::NotFromCreatorAndWrong,
    Way::NoRoom,
];

/// Lets the last user of `last` go. The program `maker` has made the pipe, and is its only user
/// but for the one at the other end. `look` is called when only the last step is missing.
fn let_go(world: &World<'_>, maker: &Program<'_, '_>, last: u64, way: Way, look: impl FnOnce()) {
    let close = || maker.close(last).unwrap();
    match way {
        Way::Closed => {
            look();
            close();
        }
        Way::ClosedByTool | Way::Ended => {
            let tool = world.tool(maker, 50, &[last]);
            assert!(tool.uses(last));
            close();
            look();
            if matches!(way, Way::Ended) {
                world.end(50);
            } else {
                tool.close(last).unwrap();
            }
        }
        Way::TakenBack => {
            world.tool(maker, 50, &[last]);
            close();
            look();
            maker.take_back(50);
        }
        Way::NeverAsked => {
            world.tool(maker, 50, &[last]);
            close();
            look();
            world.end(50);
            // "That is not needed, but does no harm."
            maker.take_back(50);
        }
        Way::EndedBefore => {
            world.program_of(maker.number, 50);
            world.end(50);
            assert_eq!(maker.let_in(last, 50), Ok(()));
            look();
            close();
        }
        Way::CreatorEnded => {
            world.tool(maker, 50, &[last]);
            close();
            look();
            world.end(maker.number);
        }
        Way::NotFromCreator | Way::NotFromCreatorAndWrong => {
            let stranger = world.program_of(60, 50);
            maker.let_in(last, 50).unwrap();
            close();
            look();
            if matches!(way, Way::NotFromCreator) {
                assert_eq!(stranger.ask(0xe_0000, &[]), Ok([14, 1, 0, 0]));
            } else {
                assert_eq!(stranger.close(last), Err(Error::NotFound));
            }
        }
        Way::NoRoom => {
            let tool = world.program_of(maker.number, 50);
            for _ in 0..32 {
                tool.make().unwrap();
            }
            maker.let_in(last, 50).unwrap();
            close();
            look();
            assert!(!tool.uses(last));
        }
    }
}

#[test]
fn a_waiting_reader_hears_of_the_end() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let readers = [31, 32].map(|tool| world.tool(&shell, tool, &[reading]));
        let requests = readers.each_ref().map(|reader| reader.read(reading, 100));
        shell.close(reading).unwrap();
        let answers = || requests.each_ref().map(count);
        let look = || assert_eq!(answers(), [None; 2], "{way:?}");
        let_go(&world, &shell, writing, way, look);
        assert_eq!(answers(), [Some(Ok(0)); 2], "{way:?}");
        assert_eq!(readers[0].get(reading, 100), b"", "{way:?}");
    }
}

#[test]
fn a_waiting_writer_hears_that_nobody_reads() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let writers = [31, 32].map(|tool| world.tool(&shell, tool, &[writing]));
        shell.put(writing, &pattern(1, SIZE));
        let requests = writers.each_ref().map(|writer| writer.write(writing, b"x"));
        shell.close(writing).unwrap();
        let answers = || requests.each_ref().map(count);
        let look = || assert_eq!(answers(), [None; 2], "{way:?}");
        let_go(&world, &shell, reading, way, look);
        let no_reader = Some(Err(own(NO_READER)));
        assert_eq!(answers(), [no_reader; 2], "{way:?}");
        assert_eq!(count(&writers[0].write(writing, b"x")), no_reader);
    }
}

/// The bytes that are left come first.
#[test]
fn a_reader_gets_the_rest_before_the_end() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let reader = world.tool(&shell, 31, &[reading]);
        assert!(reader.uses(reading));
        shell.put(writing, b"abcde");
        shell.close(reading).unwrap();
        let_go(&world, &shell, writing, way, || {});
        assert_eq!(reader.get(reading, 3), b"abc", "{way:?}");
        assert_eq!(reader.get(reading, 3), b"de", "{way:?}");
        assert_eq!(reader.get(reading, 3), b"", "{way:?}");
        assert_eq!(reader.get(reading, 3), b"", "{way:?}");
    }
}

#[test]
fn nobody_can_write_without_a_reader() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let writer = world.tool(&shell, 31, &[writing]);
        writer.put(writing, b"abc");
        shell.close(writing).unwrap();
        let_go(&world, &shell, reading, way, || {});
        let request = writer.write(writing, b"x");
        assert_eq!(count(&request), Some(Err(own(NO_READER))), "{way:?}");
        // Errors in the request itself count first.
        assert_eq!(writer.ask(WRITE, &[writing, 0]), Err(wrong(2)));
    }
}

#[test]
fn an_end_lasts_as_long_as_one_user_is_left() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(1, 3);
    let request = pipe.readers[0].read(pipe.reading, 100);
    pipe.writers[0].close(pipe.writing).unwrap();
    world.end(132);
    assert_eq!(count(&request), None);
    pipe.writers[2].put(pipe.writing, b"x");
    assert_eq!(count(&request), Some(Ok(1)));
    let request = pipe.readers[0].read(pipe.reading, 100);
    world.end(133);
    assert_eq!(count(&request), Some(Ok(0)));
}

/// A program that uses both ends can only wait for itself. It is not told that this is hopeless,
/// because its number can also be used by others.
#[test]
fn a_program_with_both_ends_waits_for_itself() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let request = shell.read(reading, 100);
    assert_eq!(count(&request), None);
    // With its next request, it waits no more.
    assert_eq!(shell.close(reading), Ok(()));
    assert_eq!(count(&request), Some(Err(Error::Gone)));
    assert_eq!(
        count(&shell.write(writing, b"x")),
        Some(Err(own(NO_READER)))
    );
}

/// The program that waits at one end was the last user of the other one.
#[test]
fn the_end_of_a_program_with_both_ends_is_heard_at_both() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let (reading, writing) = shell.make().unwrap();
    let both = world.tool(&shell, 31, &[reading, writing]);
    let reader = world.tool(&shell, 32, &[reading]);
    shell.close(reading).unwrap();
    shell.close(writing).unwrap();
    let (first, second) = (both.read(reading, 9), reader.read(reading, 9));
    assert_eq!((count(&first), count(&second)), (None, None));
    world.end(31);
    assert_eq!((count(&first), count(&second)), (None, Some(Ok(0))));
}

/// One program ends, and with it several pipes at once.
#[test]
fn all_pipes_hear_of_the_end() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.shell();
    let pipes: Vec<_> = (0..15).map(|_| shell.make().unwrap()).collect();
    let mut requests = Vec::new();
    for (index, (reading, writing)) in pipes.iter().copied().enumerate() {
        let tool = 31 + index as u64;
        requests.push(if index % 2 == 0 {
            world.tool(&shell, tool, &[reading]).read(reading, 1)
        } else {
            shell.put(writing, &pattern(1, SIZE));
            world.tool(&shell, tool, &[writing]).write(writing, b"x")
        });
        assert_eq!(count(&requests[index]), None);
    }
    world.end(SHELL);
    for (index, request) in requests.iter().enumerate() {
        let expected = [Ok(0), Err(own(NO_READER))][index % 2];
        assert_eq!(count(request), Some(expected));
    }
}

/// Several programs end before the server hears of the first one.
#[test]
fn both_ends_can_go_at_the_same_time() {
    let root = StandIn::root();
    let world = World::new(&root);
    let pipe = world.pipe(2, 1);
    let requests = [0, 1].map(|index| pipe.readers[index].read(pipe.reading, 9));
    for program in [131, 31, SHELL] {
        world.end_silently(program);
    }
    world.tell();
    assert_eq!(requests.each_ref().map(count), [None, Some(Ok(0))]);
    world.end(32);
    assert_eq!(world.used(), 0);
}

/// Whoever has asked whether there is something to read hears of the end, however the last writer
/// goes.
#[test]
fn a_question_is_answered_by_the_end() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let reader = world.tool(&shell, 31, &[reading]);
        let notification = reader.listen();
        let before = world.server.signals(notification);
        assert_eq!(reader.ask(READY, &[reading, 3]), Ok([0; 4]));
        let signals = || world.server.signals(notification) - before;
        let look = || assert_eq!(signals(), 0, "{way:?}");
        let_go(&world, &shell, writing, way, look);
        assert_eq!(signals(), 1, "{way:?}");
        assert_eq!(reader.ask(READY, &[reading, 3]), Ok([1, 1, 0, 0]));
        reader.buffer();
        assert_eq!(reader.ask(READ_NOW, &[reading, 9]), Ok([0; 4]), "{way:?}");
        assert_eq!(signals(), 1, "nothing is left to say");
    }
}

/// The same for somebody who has asked for room.
#[test]
fn a_question_is_answered_when_nobody_reads() {
    for way in WAYS {
        let root = StandIn::root();
        let world = World::new(&root);
        let shell = world.shell();
        let (reading, writing) = shell.make().unwrap();
        let writer = world.tool(&shell, 31, &[writing]);
        let notification = writer.listen();
        writer.put(writing, &pattern(1, SIZE));
        let not_yet = Err(Error::NotYet);
        assert_eq!(writer.ask(WRITE_NOW, &[writing, 5]), not_yet);
        let before = world.server.signals(notification);
        let signals = || world.server.signals(notification) - before;
        let look = || assert_eq!(signals(), 0, "{way:?}");
        let_go(&world, &shell, reading, way, look);
        assert_eq!(signals(), 1, "{way:?}");
        assert_eq!(writer.ask(READY, &[writing, 2]), Ok([2, 1, 0, 0]));
        let no_reader = Err(own(NO_READER));
        assert_eq!(writer.ask(WRITE_NOW, &[writing, 5]), no_reader, "{way:?}");
        assert_eq!(signals(), 1, "nothing is left to say");
    }
}
