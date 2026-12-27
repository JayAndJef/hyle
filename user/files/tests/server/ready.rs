//! The requests of streams that do not wait: `read_now`, `write_now`, `ready` and `listen`.
//! "Files are always ready."

use protocol::{Error, Message};
use runtime::stand_in::StandIn;

use crate::common::*;

const BOTH: u64 = FOR_READING | FOR_WRITING;

/// "The words and errors are those of `read` and `write`." For files, `NotYet` never comes.
#[test]
fn reading_and_writing_now_are_the_same_as_later() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abcdef");
    let (stream, _) = init.open("/a", BOTH).unwrap();
    assert_eq!(init.ask(READ_NOW, &[stream, 4]), Ok([4, 0, 0, 0]));
    assert_eq!(init.get(4), b"abcd");
    // They share the position with the others.
    assert_eq!(init.read(stream, 1).unwrap(), b"e");
    init.put(b"XYZ");
    assert_eq!(init.ask(WRITE_NOW, &[stream, 3]), Ok([3, 0, 0, 0]));
    assert_eq!(init.contents("/a"), b"abcdeXYZ");
    // The end is the end, and no reason to wait.
    assert_eq!(init.ask(READ_NOW, &[stream, 4]), Ok([0; 4]));
    let (end, _) = init.open("/a", FOR_WRITING | AT_THE_END).unwrap();
    init.put(b"!");
    assert_eq!(init.ask(WRITE_NOW, &[end, 1]), Ok([1, 0, 0, 0]));
    assert_eq!(init.contents("/a"), b"abcdeXYZ!");
}

#[test]
fn errors_of_reading_and_writing_now_come_in_the_order_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    init.fill("/a", b"abc");
    let (reader, _) = init.open("/a", FOR_READING).unwrap();
    let (writer, _) = init.open("/a", FOR_WRITING).unwrap();
    let without = world.new_program(20, 1);
    for label in [READ_NOW, WRITE_NOW] {
        assert_eq!(without.ask(label, &[0, 0]), Err(Error::NotAllowed));
        for count in [0, 262_145, u64::MAX] {
            assert_eq!(init.ask(label, &[0, count]), Err(wrong(2)));
        }
        assert_eq!(init.ask(label, &[0, 1]), Err(Error::NotFound));
    }
    assert_eq!(init.ask(READ_NOW, &[writer, 1]), Err(Error::NotAllowed));
    assert_eq!(init.ask(WRITE_NOW, &[reader, 1]), Err(Error::NotAllowed));
}

/// "A direction for which the stream is not made is never ready."
#[test]
fn a_file_is_always_ready() {
    let root = StandIn::root();
    let world = World::new(&root, 2);
    let init = world.init();
    init.fill("/bin/a", b"abc");
    for how in [FOR_READING, FOR_WRITING, BOTH] {
        let (stream, _) = init.open("/bin/a", how).unwrap();
        // Also at the end, where `read` does not wait either.
        for position in [0, 3, 1_000] {
            init.move_to(stream, position).unwrap();
            for asked in 1..=3 {
                let expected = Ok([asked & how, 0, 0, 0]);
                assert_eq!(init.ask(READY, &[stream, asked]), expected);
            }
        }
    }
    // Without a buffer, and after the file is gone.
    let (stream, _) = init.open("/bin/a", BOTH).unwrap();
    init.let_in(stream, 20).unwrap();
    init.remove("/bin/a", FILE).unwrap();
    let other = world.new_program(20, 1);
    assert_eq!(other.ask(READY, &[stream, 3]), Ok([3, 0, 0, 0]));
    // The errors.
    for asked in [0, 4, 7, 1 << 32 | 1, u64::MAX] {
        assert_eq!(init.ask(READY, &[0, asked]), Err(wrong(2)));
        assert_eq!(init.ask(READY, &[stream, asked]), Err(wrong(2)));
    }
    assert_eq!(init.ask(READY, &[0, 1]), Err(Error::NotFound));
    assert_eq!(init.ask(READY, &[stream + 100, 3]), Err(Error::NotFound));
}

/// "No capability has arrived, or it cannot be signalled: `InvalidArgument` with 5."
#[test]
fn listen_wants_a_notification() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    assert_eq!(init.ask(LISTEN, &[]), Err(wrong(5)));
    let listen = |number, capability| {
        let message = Message {
            label: LISTEN,
            words: [0; 4],
            capability: Some(capability),
        };
        let answer = world.server.message(number, message).unwrap();
        if answer.label == 0 {
            assert_eq!((answer.words, answer.capability), ([0; 4], None));
            Ok(())
        } else {
            Err(Error::decode(&answer).unwrap())
        }
    };
    let other = world.server.capability();
    assert_eq!(listen(1, other), Err(wrong(5)));
    let notification = world.server.notification();
    assert_eq!(listen(1, notification), Ok(()));
    // The rules for signals say that the server signals once at the start.
    assert_eq!(world.server.signals(notification), 1);
    // A program that has neither a buffer nor an admission can do it too, and again.
    world.new_program(20, 1);
    let second = world.server.notification();
    assert_eq!(listen(20, second), Ok(()));
    assert_eq!(listen(20, second), Ok(()));
    assert!(world.server.signals(second) >= 1);
    // The server keeps none that is refused.
    assert_eq!(world.server.held(other), 0);

    // Files are always ready, so nothing has to be remembered, and no signal comes.
    let before = world.server.signals(notification);
    init.fill("/a", b"abc");
    let (stream, _) = init.open("/a", FOR_READING).unwrap();
    init.read_all(stream);
    assert_eq!(init.ask(READY, &[stream, 3]), Ok([1, 0, 0, 0]));
    init.fill("/a", b"more");
    assert_eq!(world.server.signals(notification), before);
    world.end(20);
    assert_eq!(init.contents("/a"), b"more");
}

/// "The server has no room for another client, or 192 others listen already: `LimitReached`."
#[test]
fn many_programs_can_listen() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    let init = world.init();
    let mut refused = 0;
    for number in 100..400 {
        world.new_program(number, 1);
        let message = Message {
            label: LISTEN,
            words: [0; 4],
            capability: Some(world.server.notification()),
        };
        let answer = world.server.message(number, message).unwrap();
        if answer.label == 0 {
            continue;
        }
        assert_eq!(Error::decode(&answer), Some(Error::LimitReached));
        assert!(number >= 292, "{number}");
        refused += 1;
    }
    // The page gives the reason that "each one needs a slot in the server". It leaves open whether
    // that counts here, where every file is always ready, and nobody has to be signalled. Nor does
    // it say whether a program that only listens needs one of the 256 places.
    assert!([0, 45, 108].contains(&refused), "{refused}");
    init.fill("/a", b"abc");
    assert_eq!(init.contents("/a"), b"abc");
}
