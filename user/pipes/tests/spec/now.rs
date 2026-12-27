//! The four requests that do not wait, and who gets a signal when.
//!
//! `server/random.rs` compares long random sequences of them with a model.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use abi::SlotName;
use protocol::Error;
use runtime::stand_in::StandIn;

use crate::common::*;

/// So many bytes must be free before a pipe is ready for writing.
const WHOLE: usize = 4_096;

/// Counts the signals that come after this moment.
struct Signals<'w, 'a> {
    world: &'w World<'a>,
    notification: SlotName,
    seen: u64,
}

impl<'w, 'a> Signals<'w, 'a> {
    /// Lets the program listen.
    fn of(world: &'w World<'a>, program: &Program<'w, 'a>) -> Self {
        let notification = program.listen();
        Self {
            world,
            notification,
            seen: world.server.signals(notification),
        }
    }

    /// Returns how many there were since the last call.
    fn next(&mut self) -> u64 {
        let all = self.world.server.signals(self.notification);
        let new = all - self.seen;
        self.seen = all;
        new
    }
}

/// Fills a pipe so that so many bytes are free.
fn fill(writer: &Program<'_, '_>, writing: u64, free: usize) {
    writer.write_all(writing, &pattern(1, PIPE_SIZE - free));
}

/// The part of the example that is about pipes. Program 32 has called `listen`.
#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.new_program(20, 1);
    assert_eq!(shell.make(), Ok((1, 2)));
    let writer = world.child(31, &shell, &[2]);
    let reader = world.child(32, &shell, &[1]);
    let mut signals = Signals::of(&world, &reader);
    assert_eq!(reader.ready(1, 1), Ok((0, 0)));
    assert_eq!(signals.next(), 0);
    assert_eq!(writer.write_now(2, b"a.txt\n"), Ok(6));
    assert_eq!(signals.next(), 1);
    assert_eq!(reader.ready(1, 1), Ok((1, 0)));
    assert_eq!(reader.read_now(1, 65_536).unwrap(), b"a.txt\n");
    assert_eq!(signals.next(), 0);
}

/// The example of `docs/design/pipes.md`.
#[test]
fn the_example_of_the_design_page() {
    let root = StandIn::root();
    let world = World::new(&root);
    let shell = world.program(20, 1);
    assert_eq!(shell.make(), Ok((1, 2)));
    let writer = world.child(31, &shell, &[2]);
    let reader = world.child(32, &shell, &[1]);
    let mut of_writer = Signals::of(&world, &writer);
    let mut of_reader = Signals::of(&world, &reader);
    writer.write_all(2, &pattern(1, 65_000));
    let text = pattern(2, 600);
    assert_eq!(writer.write_now(2, &text), Err(Error::NotYet));
    assert_eq!(reader.read_now(1, 1_000).unwrap().len(), 1_000);
    assert_eq!(of_writer.next(), 0);
    assert_eq!(reader.read_now(1, 65_536).unwrap().len(), 64_000);
    assert_eq!(of_writer.next(), 1);
    assert_eq!(reader.ready(1, 1), Ok((0, 0)));
    assert_eq!(writer.write_now(2, &text), Ok(600));
    assert_eq!(of_reader.next(), 1);
    assert_eq!(writer.write_now(2, &text), Ok(600));
    let both = [&text[..], &text].concat();
    assert_eq!(reader.read_now(1, 65_536).unwrap(), both);
    assert_eq!((of_writer.next(), of_reader.next()), (0, 0));
}

#[test]
fn read_now_brings_what_is_there_and_never_waits() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    assert_eq!(reader.read_now(reading, 10), Err(Error::NotYet));
    writer.write_all(writing, b"abcdef");
    let mut all = reader.read_now(reading, 2).unwrap();
    assert!((1..=2).contains(&all.len()));
    while all.len() < 6 {
        all.extend(reader.read_now(reading, 65_536).unwrap());
    }
    assert_eq!(all, b"abcdef");
    assert_eq!(reader.read_now(reading, 10), Err(Error::NotYet));
    // The rest comes before the end, and the end each time.
    writer.write_all(writing, b"x");
    writer.close(writing).unwrap();
    assert_eq!(reader.read_now(reading, 10).unwrap(), b"x");
    for _ in 0..3 {
        assert_eq!(reader.read_now(reading, 10).unwrap(), b"");
    }
}

/// "The answer is `NotYet`, and never `LimitReached` for this reason."
#[test]
fn thirty_that_wait_change_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let maker = world.program(40, 1);
    let (other, _writing) = maker.make().unwrap();
    let mut waiting = Vec::new();
    for number in 100..100 + MAX_WAITING {
        let one = world.child(number, &maker, &[other]);
        waiting.push(one.begin_read(other, 1));
    }
    assert!(waiting.iter().all(Waiter::is_waiting));
    assert_eq!(reader.read(reading, 1), Err(Error::LimitReached));
    let mut signals = Signals::of(&world, &reader);
    assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
    assert_eq!(writer.write_now(writing, b"a"), Ok(1));
    assert_eq!(signals.next(), 1);
    assert_eq!(reader.read_now(reading, 1).unwrap(), b"a");
    fill(&writer, writing, 0);
    assert_eq!(writer.write_now(writing, b"a"), Err(Error::NotYet));
    let long = pattern(2, PIPE_SIZE);
    assert_eq!(writer.write_now(writing, &long), Err(Error::NotYet));
    assert!(waiting.iter().all(Waiter::is_waiting));
}

/// "`write_now` with up to 4,096 bytes into a pipe takes all of them or none."
#[test]
fn a_short_text_goes_in_as_a_whole_or_not_at_all() {
    for free in [0, 1, 2, 100, 4_095, 4_096, 4_097, PIPE_SIZE] {
        for size in [1, 2, 99, 100, 101, 4_095, 4_096] {
            let root = StandIn::root();
            let world = World::new(&root);
            let (reader, writer, reading, writing) = world.pipe(20);
            fill(&writer, writing, free);
            let text = pattern(2, size);
            let result = writer.write_now(writing, &text);
            let mut expected = pattern(1, PIPE_SIZE - free);
            if size <= free {
                assert_eq!(result, Ok(size), "{size} bytes with {free} free");
                expected.extend(&text);
            } else {
                assert_eq!(result, Err(Error::NotYet), "{size} bytes with {free} free");
            }
            assert!(reader.read_exactly(reading, expected.len()) == expected);
            assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
        }
    }
}

/// "A longer text can be taken in part, as with `write`."
#[test]
fn a_long_text_can_go_in_in_part() {
    for free in [0, 1, 4_095, 4_096, 10_000, PIPE_SIZE] {
        for size in [4_097, 5_000, 65_536] {
            let root = StandIn::root();
            let world = World::new(&root);
            let (reader, writer, reading, writing) = world.pipe(20);
            fill(&writer, writing, free);
            let text = pattern(2, size);
            let result = writer.write_now(writing, &text);
            let mut expected = pattern(1, PIPE_SIZE - free);
            if free == 0 {
                assert_eq!(result, Err(Error::NotYet));
            } else {
                // How many it takes is open.
                let taken = result.unwrap();
                assert!(taken <= free);
                expected.extend(&text[..taken]);
            }
            assert!(reader.read_exactly(reading, expected.len()) == expected);
        }
    }
}

#[test]
fn a_text_never_lands_inside_of_one_that_waits() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [slow, quick] = [21, 22].map(|number| world.child(number, &maker, &[writing]));
    let mut signals = Signals::of(&world, &quick);
    fill(&maker, writing, 0);
    let long = pattern(5, 20_000);
    let write = slow.begin_write(writing, &long);
    assert!(write.is_waiting());
    assert_eq!(quick.write_now(writing, b"short"), Err(Error::NotYet));

    // The one that waits gets all the room, so there is none for the other one.
    maker.read_exactly(reading, 6_000);
    let taken = write.count().unwrap();
    assert!((1..=6_000).contains(&taken));
    if taken > 6_000 - 5 {
        assert_eq!(quick.write_now(writing, b"short"), Err(Error::NotYet));
    }
    if taken > 6_000 - WHOLE {
        assert_eq!(signals.next(), 0, "4,096 bytes are not free");
    }
    let rest = slow.begin_write(writing, &long[taken..taken + 10]);
    maker.read_exactly(reading, 5_000);
    assert!(!rest.is_waiting());
    assert_eq!(signals.next(), 1);
    assert_eq!(quick.write_now(writing, b"short"), Ok(5));
    let left = PIPE_SIZE - 11_000 + taken + 10 + 5;
    let all = maker.read_exactly(reading, left);
    let end = [&long[..taken + 10], b"short"].concat();
    assert!(all.ends_with(&end));
}

/// "If others wait in `read` for the same stream, the bytes that come next are for them."
#[test]
fn whoever_waits_in_read_comes_first() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [slow, quick] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let mut signals = Signals::of(&world, &quick);
    // It asks first, and waits longer.
    assert_eq!(quick.read_now(reading, 9), Err(Error::NotYet));
    let read = slow.begin_read(reading, 9);
    maker.write_all(writing, b"slow");
    assert_eq!(slow.bytes(&read).unwrap(), b"slow");
    assert_eq!(signals.next(), 0, "nothing is there to read");
    assert_eq!(quick.read_now(reading, 9), Err(Error::NotYet));
    // There is more than the one that waits wants.
    let read = slow.begin_read(reading, 2);
    maker.write_all(writing, b"abcd");
    let first = slow.bytes(&read).unwrap();
    assert_eq!(signals.next(), 1);
    let rest = quick.read_now(reading, 9).unwrap();
    assert_eq!([first, rest].concat(), b"abcd");
}

#[test]
fn nobody_reads() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    fill(&writer, writing, 0);
    let mut signals = Signals::of(&world, &writer);
    assert_eq!(writer.write_now(writing, b"x"), Err(Error::NotYet));
    reader.close(reading).unwrap();
    assert_eq!(signals.next(), 1);
    for size in [1, WHOLE, PIPE_SIZE] {
        let result = writer.write_now(writing, &pattern(3, size));
        assert!(is_own(&result, NO_READER), "{result:?}");
    }
    // "It is ready for writing if `write_now` would fail."
    assert_eq!(writer.ready(writing, 2), Ok((2, 1)));
    assert_eq!(signals.next(), 0);
}

/// Each end, each question, and each state of the pipe.
#[test]
fn ready_says_what_is_ready_and_whether_the_other_end_is_gone() {
    let root = StandIn::root();
    let world = World::new(&root);
    // It needs no buffer.
    let program = world.new_program(20, 1);
    let helper = world.child(21, &program, &[]);
    for free in [PIPE_SIZE, PIPE_SIZE - 1, WHOLE + 1, WHOLE, WHOLE - 1, 1, 0] {
        for is_gone in [false, true] {
            let (reading, writing) = helper.make().unwrap();
            if free < PIPE_SIZE {
                fill(&helper, writing, free);
            }
            if is_gone {
                helper.close(writing).unwrap();
            }
            let can_read = u64::from(free < PIPE_SIZE || is_gone);
            for (direction, expected) in [(1, can_read), (2, 0), (3, can_read)] {
                let ready = helper.ready(reading, direction);
                assert_eq!(ready, Ok((expected, is_gone.into())), "{free} free");
            }
            if !is_gone {
                helper.close(writing).unwrap();
            }
            helper.close(reading).unwrap();

            let (reading, writing) = helper.make().unwrap();
            if free < PIPE_SIZE {
                fill(&helper, writing, free);
            }
            if is_gone {
                helper.close(reading).unwrap();
            }
            // "For a pipe, 4,096 bytes must be free."
            let can_write = if free >= WHOLE || is_gone { 2 } else { 0 };
            for (direction, expected) in [(1, 0), (2, can_write), (3, can_write)] {
                let ready = helper.ready(writing, direction);
                assert_eq!(ready, Ok((expected, is_gone.into())), "{free} free");
            }
            if !is_gone {
                helper.close(reading).unwrap();
            }
            helper.close(writing).unwrap();
        }
    }
    let (reading, writing) = program.make().unwrap();
    assert_eq!(program.ready(reading, 3), Ok((0, 0)));
    assert_eq!(program.ready(writing, 3), Ok((2, 0)));
}

#[test]
fn an_admission_is_an_other_end() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let mut signals = Signals::of(&world, &maker);
    maker.let_in(writing, 21).unwrap();
    assert_eq!(maker.ready(reading, 1), Ok((0, 0)));
    maker.close(writing).unwrap();
    assert_eq!(maker.ready(reading, 1), Ok((0, 0)));
    assert_eq!(signals.next(), 0);
    maker.take_back(21).unwrap();
    assert_eq!(signals.next(), 1);
    assert_eq!(maker.ready(reading, 1), Ok((1, 1)));
}

#[test]
fn the_errors_of_ready() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.new_program(20, 1);
    let (reading, _) = program.make().unwrap();
    for direction in [0, 4, 1 << 32 | 1, u64::MAX] {
        for stream in [reading, 999] {
            let result = program.ask(READY, &[stream, direction]);
            assert_eq!(result, Err(wrong(2)), "{direction:#x}");
            // A word that is not used counts first.
            let result = program.ask(READY, &[stream, direction, 0, 1]);
            assert_eq!(result, Err(wrong(0)));
        }
    }
    for direction in 1..4 {
        assert_eq!(program.ready(999, direction), Err(Error::NotFound));
    }
}

/// "The server signals once at the start, when it takes the capability."
#[test]
fn listen_signals_once_at_the_start() {
    let root = StandIn::root();
    let world = World::new(&root);
    // One that the server does not know, and one that it does.
    for program in [world.new_program(20, 1), world.program(21, 1)] {
        for _ in 0..2 {
            let notification = program.listen();
            assert_eq!(world.server.signals(notification), 1);
            assert_eq!(world.server.held(notification), 1);
        }
    }
}

#[test]
fn listen_needs_a_notification() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut signals = Signals::of(&world, &reader);
    let other = world.server.capability();
    let revoked = world.server.notification();
    world.server.revoke(revoked);
    for program in [&reader, &writer, &world.new_program(30, 1)] {
        for capability in [None, Some(other)] {
            assert_eq!(program.listen_at(capability), Err(wrong(5)));
        }
    }
    assert_eq!(world.server.held(other), 0);
    // "An older Notification then stays."
    assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
    assert_eq!(reader.listen_at(Some(other)), Err(wrong(5)));
    writer.write_all(writing, b"x");
    assert_eq!(signals.next(), 1);
}

/// Makes programs from 100 on into clients until the server has no room for another one. None of
/// them has a pipe or a buffer. Returns the number of the first one that has found no room.
fn fill_with_clients(world: &World<'_>) -> u64 {
    for number in 100..10_000 {
        let program = world.new_program(number, 1);
        match program.make() {
            Ok((reading, writing)) => {
                program.close(reading).unwrap();
                program.close(writing).unwrap();
            }
            Err(error) => {
                assert_eq!(error, Error::LimitReached);
                return number;
            }
        }
    }
    panic!("the server has room for everybody");
}

/// "The server has no room for another client [...]: `LimitReached`."
#[test]
fn listen_without_a_place() {
    let root = StandIn::root();
    let world = World::new(&root);
    let late = world.new_program(fill_with_clients(&world), 1);
    let notification = world.server.notification();
    let result = late.listen_at(Some(notification));
    assert_eq!(result, Err(Error::LimitReached));
    assert_eq!(world.server.held(notification), 0);
    // A wrong capability counts first.
    let other = world.server.capability();
    assert_eq!(late.listen_at(Some(other)), Err(wrong(5)));
    assert_eq!(late.listen_at(None), Err(wrong(5)));
    world.end(100);
    assert_eq!(late.listen_at(Some(notification)), Ok([0; 4]));
}

/// "192 others listen already: `LimitReached`."
#[test]
fn a_hundred_and_ninety_two_programs_can_listen() {
    let root = StandIn::root();
    let world = World::new(&root);
    assert_eq!(fill_with_clients(&world), 100 + 256);
    let listen = |number| {
        let notification = world.server.notification();
        let result = world.new_program(number, 1).listen_at(Some(notification));
        // One for the start, or one before it refuses.
        assert_eq!(world.server.signals(notification), 1, "{number}");
        let is_kept = usize::from(result.is_ok());
        assert_eq!(world.server.held(notification), is_kept, "{number}");
        result
    };
    for number in 100..292 {
        assert_eq!(listen(number), Ok([0; 4]), "{number}");
    }
    assert_eq!(listen(292), Err(Error::LimitReached));
    // A wrong capability counts first.
    let late = world.new_program(292, 1);
    assert_eq!(late.listen_at(None), Err(wrong(5)));
    let other = world.server.capability();
    assert_eq!(late.listen_at(Some(other)), Err(wrong(5)));
    // Whoever listens already can do it again.
    assert_eq!(listen(100), Ok([0; 4]));
    assert_eq!(listen(292), Err(Error::LimitReached));
    world.end(150);
    assert_eq!(listen(292), Ok([0; 4]));
    assert_eq!(listen(293), Err(Error::LimitReached));
}

/// "Without `listen`, nothing is remembered."
#[test]
fn a_question_from_before_listen_does_not_count() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
    assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
    let mut signals = Signals::of(&world, &reader);
    writer.write_all(writing, b"x");
    assert_eq!(signals.next(), 0);
}

#[test]
fn a_question_brings_one_signal() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut signals = Signals::of(&world, &reader);
    // Nobody has asked.
    writer.write_all(writing, b"a");
    assert_eq!(signals.next(), 0);
    assert_eq!(reader.read_now(reading, 1).unwrap(), b"a");
    // "Asking again changes nothing."
    for _ in 0..3 {
        assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
        assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
        assert_eq!(reader.ready(reading, 3), Ok((0, 0)));
    }
    writer.write_all(writing, b"b");
    assert_eq!(signals.next(), 1);
    // "A question is forgotten when the server has signalled."
    writer.write_all(writing, b"c");
    assert_eq!(reader.ready(reading, 1), Ok((1, 0)));
    reader.read_exactly(reading, 2);
    writer.write_all(writing, b"d");
    writer.close(writing).unwrap();
    assert_eq!(signals.next(), 0);
}

/// "Somebody else can have read the bytes before the program asks."
#[test]
fn a_signal_is_no_promise() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let reader = world.child(21, &maker, &[reading]);
    let mut signals = Signals::of(&world, &reader);
    assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
    for _ in 0..3 {
        maker.write_all(writing, b"x");
        assert_eq!(signals.next(), 1);
        maker.read_exactly(reading, 1);
        // The question is remembered again.
        assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
        assert_eq!(signals.next(), 0);
    }
}

/// "Each question about writing that a pipe remembers waits for that": 4,096 free bytes.
#[test]
fn room_for_less_than_4_096_bytes_is_no_signal() {
    let questions: [(&str, usize); 4] = [("ready", 0), ("one", 1), ("few", 100), ("long", 60_000)];
    for (name, size) in questions {
        let root = StandIn::root();
        let world = World::new(&root);
        let (reader, writer, reading, writing) = world.pipe(20);
        let mut signals = Signals::of(&world, &writer);
        fill(&writer, writing, 0);
        if size == 0 {
            assert_eq!(writer.ready(writing, 2), Ok((0, 0)));
        } else {
            let result = writer.write_now(writing, &pattern(2, size));
            assert_eq!(result, Err(Error::NotYet), "{name}");
        }
        for count in [1, 1_000, 3_094] {
            reader.read_exactly(reading, count);
            assert_eq!(signals.next(), 0, "{name}");
        }
        // One byte is missing until now.
        reader.read_exactly(reading, 1);
        assert_eq!(signals.next(), 1, "{name}");
        assert_eq!(writer.ready(writing, 2), Ok((2, 0)));
        reader.read_exactly(reading, 10_000);
        assert_eq!(signals.next(), 0, "{name}");
    }
}

/// There is room for a few bytes already, so only the text that was refused is a question.
#[test]
fn a_text_that_did_not_fit_waits_for_4_096_bytes() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut signals = Signals::of(&world, &writer);
    fill(&writer, writing, 50);
    assert_eq!(writer.write_now(writing, &[1; 51]), Err(Error::NotYet));
    reader.read_exactly(reading, 1);
    assert_eq!(signals.next(), 0);
    // It would fit now, and does.
    assert_eq!(writer.write_now(writing, &[1; 51]), Ok(51));
    assert_eq!(signals.next(), 0);
    reader.read_exactly(reading, 4_095);
    assert_eq!(signals.next(), 0);
    reader.read_exactly(reading, 1);
    assert_eq!(signals.next(), 1);
}

#[test]
fn a_direction_for_which_the_stream_is_not_made_is_not_remembered() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut of_reader = Signals::of(&world, &reader);
    let mut of_writer = Signals::of(&world, &writer);
    assert_eq!(reader.ready(reading, 2), Ok((0, 0)));
    fill(&writer, writing, 0);
    assert_eq!(writer.ready(writing, 1), Ok((0, 0)));
    assert_eq!(writer.read_now(writing, 1), Err(Error::NotAllowed));
    assert_eq!(reader.write_now(reading, b"x"), Err(Error::NotAllowed));
    reader.read_exactly(reading, PIPE_SIZE);
    writer.write_all(writing, b"x");
    reader.close(reading).unwrap();
    assert_eq!((of_reader.next(), of_writer.next()), (0, 0));
}

#[test]
fn closing_a_stream_ends_its_question() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let (other, into_other) = maker.make().unwrap();
    let reader = world.child(21, &maker, &[reading, other]);
    let mut signals = Signals::of(&world, &reader);
    assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
    assert_eq!(reader.ready(other, 1), Ok((0, 0)));
    reader.close(reading).unwrap();
    maker.write_all(writing, b"x");
    assert_eq!(signals.next(), 0);
    maker.read_exactly(reading, 1);
    // Also if it gets the same stream again.
    maker.let_in(reading, 21).unwrap();
    assert!(reader.uses(reading));
    maker.write_all(writing, b"x");
    assert_eq!(signals.next(), 0);
    // The question about the other stream is still there.
    maker.write_all(into_other, b"x");
    assert_eq!(signals.next(), 1);
}

#[test]
fn a_program_that_has_ended_hears_nothing() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let mut of_first = Signals::of(&world, &first);
    let mut of_second = Signals::of(&world, &second);
    for reader in [&first, &second] {
        assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
    }
    world.end(21);
    assert_eq!(world.server.held(of_first.notification), 0);
    maker.write_all(writing, b"x");
    assert_eq!((of_first.next(), of_second.next()), (0, 1));
}

/// "The client can take the Notification back at any time. The server goes on."
#[test]
fn a_notification_that_was_taken_back() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let [first, second] = [21, 22].map(|number| world.child(number, &maker, &[reading]));
    let lost = first.listen();
    let mut of_second = Signals::of(&world, &second);
    for reader in [&first, &second] {
        assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
    }
    world.server.revoke(lost);
    maker.write_all(writing, b"x");
    assert_eq!(of_second.next(), 1);
    maker.read_exactly(reading, 1);
    assert_eq!(first.read_now(reading, 1), Err(Error::NotYet));
    maker.write_all(writing, b"x");
    maker.read_exactly(reading, 1);
    // It can listen again, and everything works as before.
    let mut of_first = Signals::of(&world, &first);
    assert_eq!(first.read_now(reading, 1), Err(Error::NotYet));
    maker.write_all(writing, b"x");
    assert_eq!((of_first.next(), of_second.next()), (1, 0));
}

/// "If the client sends another capability with the same request, that one replaces the first."
#[test]
fn a_second_notification_replaces_the_first() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut old = Signals::of(&world, &reader);
    assert_eq!(reader.ready(reading, 1), Ok((0, 0)));
    let mut new = Signals::of(&world, &reader);
    assert_eq!(world.server.held(old.notification), 0);
    // Only a signal for it, `close` and the end of the program end a question.
    writer.write_all(writing, b"x");
    assert_eq!((old.next(), new.next()), (0, 1));
}

#[test]
fn one_notification_is_enough_for_many_questions() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let program = world.child(21, &maker, &[]);
    let mut signals = Signals::of(&world, &program);
    let pipes: [_; 6] = std::array::from_fn(|index| {
        let (reading, writing) = maker.make().unwrap();
        // It reads from the first three, and writes to the others.
        let (own, other) = if index < 3 {
            (reading, writing)
        } else {
            fill(&maker, writing, 0);
            (writing, reading)
        };
        maker.let_in(own, 21).unwrap();
        assert_eq!(program.ready(own, 3), Ok((0, 0)));
        maker.close(own).unwrap();
        (own, other)
    });
    // Each one alone.
    maker.write_all(pipes[1].1, b"x");
    assert_eq!(signals.next(), 1);
    maker.read_exactly(pipes[4].1, WHOLE);
    assert_eq!(signals.next(), 1);
    // The other four together. "If one event answers several of them, that is one signal."
    world.end(20);
    assert_eq!(signals.next(), 1);
    for (index, (own, _)) in pipes.into_iter().enumerate() {
        let direction = if index < 3 { 1 } else { 2 };
        assert_eq!(program.ready(own, 3), Ok((direction, 1)));
    }
    assert_eq!(signals.next(), 0);
}

/// All that have asked hear of it, although only one can have the byte.
#[test]
fn everybody_who_has_asked_gets_a_signal() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    let readers: Vec<_> = (100..140)
        .map(|number| world.child(number, &maker, &[reading]))
        .collect();
    let mut signals: Vec<_> = readers
        .iter()
        .map(|reader| Signals::of(&world, reader))
        .collect();
    for reader in &readers {
        assert_eq!(reader.read_now(reading, 5), Err(Error::NotYet));
    }
    maker.write_all(writing, b"x");
    assert!(signals.iter_mut().all(|one| one.next() == 1));
}

/// A program that uses both ends answers its own question.
#[test]
fn a_program_can_answer_its_own_question() {
    let root = StandIn::root();
    let world = World::new(&root);
    let program = world.program(20, 1);
    let (reading, writing) = program.make().unwrap();
    let mut signals = Signals::of(&world, &program);
    assert_eq!(program.ready(reading, 1), Ok((0, 0)));
    assert_eq!(program.write_now(writing, b"x"), Ok(1));
    assert_eq!(signals.next(), 1);
    fill(&program, writing, 1);
    assert_eq!(program.ready(writing, 2), Ok((0, 0)));
    assert!(!program.read_now(reading, PIPE_SIZE).unwrap().is_empty());
    assert_eq!(signals.next(), 1);
}

/// The protocol says it for every message: the older request ends with `Gone`.
#[test]
fn a_request_that_does_not_wait_ends_one_that_does() {
    let root = StandIn::root();
    let world = World::new(&root);
    let (reader, writer, reading, writing) = world.pipe(20);
    let mut signals = Signals::of(&world, &reader);
    let read = reader.begin_read(reading, 1);
    assert_eq!(reader.read_now(reading, 1), Err(Error::NotYet));
    assert_eq!(read.result(), Some(Err(Error::Gone)));
    writer.write_all(writing, b"x");
    assert_eq!(signals.next(), 1);
    assert_eq!(reader.read_now(reading, 1).unwrap(), b"x");
}

/// The first request of a program can be `listen`.
#[test]
fn listen_makes_a_program_a_user() {
    let root = StandIn::root();
    let world = World::new(&root);
    let maker = world.program(20, 1);
    let (reading, writing) = maker.make().unwrap();
    maker.let_in(reading, 21).unwrap();
    let child = world.new_program(21, 20);
    let mut signals = Signals::of(&world, &child);
    maker.take_back(21).unwrap();
    assert_eq!(child.ready(reading, 1), Ok((0, 0)));
    maker.write_all(writing, b"x");
    assert_eq!(signals.next(), 1);
}
