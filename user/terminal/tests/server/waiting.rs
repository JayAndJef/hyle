//! `read_now`, `write_now`, `ready` and both kinds of `listen`.
//!
//! "If the answer is that the stream is not ready, the server remembers the question, and signals
//! once as soon as the answer would be another one."
//!
//! # The model of the random test
//! It knows only one thing about each program: whether a question of it is remembered. Another
//! program that listens nowhere asks after each step whether the stream is ready. That changes
//! nothing, because "without `listen`, nothing is remembered". `random_input.rs` makes sure that this
//! answer is right.

use abi::SlotName;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::keyboard::Key;
use protocol::streams::{Answer, Direction, Request};
use protocol::terminal::{INPUT, MAX_WAITING, OUTPUT, Way};
use protocol::{Argument, Error, Message, TypedRequest};
use runtime::stand_in::StandIn;

use crate::common::{
    BACKSPACE, BUFFER, ENTER, INIT, PAGE_UP, Program, SHELL, UP, USUAL, World, ctrl, key, refused,
};

/// The part of the example on the page that is about the terminal.
#[test]
fn a_program_hears_when_it_can_read() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(32);
    let notification = tool.listen_to_streams(&world);
    // "The server signals once at the start, when it takes the capability."
    assert_eq!(world.server.signals(notification), 1);
    assert_eq!(tool.ready(INPUT, Direction::Read), Ok((0, false)));
    world.enter("hallo");
    assert_eq!(world.server.signals(notification), 1);
    world.enter("\n");
    assert_eq!(world.server.signals(notification), 2);
    assert_eq!(tool.ready(INPUT, Direction::Read), Ok((1, false)));
    // More text does not matter, because no question is left.
    world.enter("more\n");
    assert_eq!(world.server.signals(notification), 2);
    assert_eq!(tool.read_now(65_536).unwrap(), b"hallo\n");
    assert_eq!(tool.read_now(65_536).unwrap(), b"more\n");
    assert_eq!(tool.read_now(65_536), refused(Error::NotYet));
    world.enter("x\n");
    assert_eq!(world.server.signals(notification), 3);
}

/// Everything for which `read` would wait makes the question open, and everything that ends that
/// leads to one signal.
#[test]
fn whatever_makes_the_stream_ready_gives_one_signal() {
    type Change = fn(&World<'_>, &Program<'_, '_>);
    let changes: [(&str, u64, Change); 8] = [
        ("a line", USUAL, |world, _| world.enter("a\nb\nc\n")),
        ("the end", USUAL, |world, _| world.press([ctrl('d')])),
        ("a part of a line", USUAL, |world, _| {
            world.press([key('a'), ctrl('d')]);
        }),
        ("a key as bytes", 0, |world, _| world.press([UP, UP])),
        ("an answer", 0, |_, other| other.print("\u{1b}[6n\u{1b}[6n")),
        ("other ways of reading", USUAL, |world, other| {
            world.enter("a");
            other.set_mode(0);
        }),
        ("the end of keys", USUAL, |world, other| {
            other.set_way(Way::Keys).unwrap();
            world.enter("a\n");
            other.set_way(Way::Lines).unwrap();
        }),
        ("the end of the program with keys", USUAL, |world, other| {
            other.set_way(Way::Keys).unwrap();
            world.enter("a\n");
            world.end(other.number);
        }),
    ];
    for (name, mode, change) in changes {
        for asks in [false, true] {
            let root = StandIn::root();
            let world = World::new(&root, 40, 5);
            let (tool, other) = (world.tool(31), world.tool(32));
            other.set_mode(mode);
            let notification = tool.listen_to_streams(&world);
            // Asking again changes nothing, whichever request it is.
            for _ in 0..3 {
                assert!(!tool.can_read());
                assert_eq!(tool.read_now(9), refused(Error::NotYet));
            }
            if asks {
                assert_eq!(tool.ready(INPUT, Direction::Both), Ok((0, false)));
            }
            let before = world.server.signals(notification);
            change(&world, &other);
            assert_eq!(world.server.signals(notification), before + 1, "{name}");
            assert!(tool.can_read(), "{name}");
        }
    }
}

/// What changes nothing about the answer gives no signal, and the question stays.
#[test]
fn there_is_no_signal_without_a_reason() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (tool, other) = (world.tool(31), world.tool(32));
    let notification = tool.listen_to_streams(&world);
    assert!(!tool.can_read());
    let before = world.server.signals(notification);
    world.press([key('a'), BACKSPACE, UP, PAGE_UP, ctrl('c'), ctrl('\\')]);
    other.print("x");
    other.set_way(Way::Keys).unwrap();
    world.enter("one\n");
    // By keys, "`read` waits".
    assert!(!tool.can_read());
    other.all_keys();
    other.set_way(Way::Lines).unwrap();
    other.set_mode(0);
    other.set_mode(USUAL);
    other.forget().unwrap();
    assert_eq!(world.server.signals(notification), before);
    world.enter("x\n");
    assert_eq!(world.server.signals(notification), before + 1);
}

/// "Without `listen`, nothing is remembered."
#[test]
fn a_question_before_listen_is_not_remembered() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    assert!(!tool.can_read());
    let notification = tool.listen_to_streams(&world);
    let before = world.server.signals(notification);
    world.enter("a\n");
    assert_eq!(world.server.signals(notification), before);
}

/// "A question is forgotten when the server has signalled, when the program closes the stream, and
/// when it ends."
#[test]
fn a_question_ends_with_the_stream_and_the_program() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (a, b) = (world.tool(31), world.tool(32));
    let heard = [&a, &b].map(|tool| {
        let notification = tool.listen_to_streams(&world);
        assert!(!tool.can_read());
        (notification, world.server.signals(notification))
    });
    a.ask(Request::Close { stream: INPUT }).unwrap();
    world.end(32);
    world.enter("a\n");
    for (notification, before) in heard {
        assert_eq!(world.server.signals(notification), before);
    }
    // The server keeps nothing for a program that has ended.
    assert_eq!(heard.map(|(one, _)| world.server.held(one)), [1, 0]);
}

/// Each program has its own question, and all of them are signalled.
#[test]
fn everybody_who_has_asked_is_signalled() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tools: Vec<_> = (31..60).map(|tool| world.tool(tool)).collect();
    let heard: Vec<_> = tools
        .iter()
        .map(|tool| tool.listen_to_streams(&world))
        .collect();
    assert!(tools.iter().all(|tool| !tool.can_read()));
    world.enter("one\n");
    assert!(heard.iter().all(|one| world.server.signals(*one) == 2));
    // "A signal is no promise": only one of them gets it, and the others can ask again.
    assert_eq!(tools[3].read_now(100).unwrap(), b"one\n");
    assert!(tools.iter().all(|tool| !tool.can_read()));
    world.enter("two\n");
    assert!(heard.iter().all(|one| world.server.signals(*one) == 3));
}

/// "If others wait in `read` for the same stream, the bytes that come next are for them."
#[test]
fn those_who_wait_come_first() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (cat, tool) = (world.tool(31), world.tool(32));
    let notification = tool.listen_to_streams(&world);
    let reading = cat.read(2);
    assert!(!tool.can_read());
    world.enter("abc\n");
    assert_eq!(cat.text(&reading), "ab");
    // The rest is there for others.
    assert_eq!(world.server.signals(notification), 2);
    assert_eq!(tool.read_now(100).unwrap(), b"c\n");
}

/// "The answer is `NotYet`, and never `LimitReached` for this reason."
#[test]
fn read_now_needs_no_place_to_wait() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tools: Vec<_> = (0..MAX_WAITING as u64)
        .map(|index| world.tool(100 + index))
        .collect();
    let readings: Vec<_> = tools.iter().map(|tool| tool.read(9)).collect();
    let tool = world.tool(31);
    assert_eq!(tool.read_now(9), refused(Error::NotYet));
    assert!(
        tools
            .iter()
            .zip(&readings)
            .all(|(tool, one)| tool.result(one).is_none())
    );
}

/// "`write` takes everything", so the second stream is always ready. And "a direction for which the
/// stream is not made is never ready, and is not remembered".
#[test]
fn each_stream_has_one_direction() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    let notification = tool.listen_to_streams(&world);
    for (direction, ready) in [
        (Direction::Read, 0),
        (Direction::Write, 2),
        (Direction::Both, 2),
    ] {
        assert_eq!(tool.ready(OUTPUT, direction), Ok((ready, false)));
    }
    assert_eq!(tool.ready(INPUT, Direction::Write), Ok((0, false)));
    world.enter("a\n");
    assert_eq!(world.server.signals(notification), 1);
    assert_eq!(tool.ready(INPUT, Direction::Write), Ok((0, false)));
    assert_eq!(tool.ready(INPUT, Direction::Both), Ok((1, false)));
    // It never waits, whatever the length is.
    let text = vec![b'x'; usize::try_from(BUFFER).unwrap()];
    tool.buffer().write(0, &text).unwrap();
    let request = Request::WriteNow {
        stream: OUTPUT,
        count: BUFFER,
    };
    assert_eq!(tool.ask(request), Ok(Answer::WriteNow { count: BUFFER }));
    assert!(world.grid.shows("xxx"));
}

/// The end is ready too, and `read_now` takes it like `read`.
#[test]
fn read_now_returns_the_end_once() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    world.press([ctrl('d')]);
    assert!(tool.can_read());
    assert!(tool.can_read());
    assert_eq!(tool.read_now(9).unwrap(), b"");
    assert_eq!(tool.read_now(9), refused(Error::NotYet));
}

/// Whoever asks does not wait in `read` any more.
#[test]
fn a_question_ends_an_older_read() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    let reading = tool.read(9);
    assert!(!tool.can_read());
    assert_eq!(tool.result(&reading), Some(refused(Error::Gone)));
    world.enter("a\n");
    assert_eq!(tool.read_now(9).unwrap(), b"a\n");
}

/// "The words and errors are those of `read` and `write`, with one more at the end."
#[test]
fn requests_that_do_not_wait_refuse_in_order() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let ask = |program, label, words: [u64; 2]| {
        let message = Message {
            label,
            words: [words[0], words[1], 0, 0],
            capability: None,
        };
        world.server.message(program, message).unwrap()
    };
    let wrong = Error::InvalidArgument(Argument::Word2).encode();
    let (not_allowed, not_found) = (Error::NotAllowed.encode(), Error::NotFound.encode());
    world.tool(31).buffer();
    world.program(40).buffer();
    world.tool(32);
    for (label, right, other) in [(0x5_0016, INPUT, OUTPUT), (0x5_0017, OUTPUT, INPUT)] {
        // Without a buffer.
        for words in [[right, 1], [right, 0], [3, BUFFER + 1], [other, 1]] {
            assert_eq!(ask(32, label, words), not_allowed);
            assert_eq!(ask(41, label, words), not_allowed);
        }
        for program in [31, 40] {
            for stream in [right, other, 3] {
                for count in [0, BUFFER + 1, u64::MAX] {
                    assert_eq!(ask(program, label, [stream, count]), wrong);
                }
            }
        }
        assert_eq!(ask(31, label, [3, 1]), not_found);
        assert_eq!(ask(40, label, [right, 1]), not_found);
        assert_eq!(ask(40, label, [other, 1]), not_found);
        assert_eq!(ask(31, label, [other, 1]), not_allowed);
    }
    assert_eq!(ask(31, 0x5_0016, [INPUT, 1]), Error::NotYet.encode());
    // `ready` needs no buffer.
    for program in [31, 32, 40] {
        for direction in [0, 4, u64::MAX] {
            assert_eq!(ask(program, 0x5_0018, [3, direction]), wrong);
        }
    }
    assert_eq!(ask(31, 0x5_0018, [3, 1]), not_found);
    assert_eq!(ask(40, 0x5_0018, [INPUT, 1]), not_found);
    assert_eq!(ask(32, 0x5_0018, [INPUT, 1]).label, 0);
}

/// "No capability has arrived, or it cannot be signalled: `InvalidArgument` with 5." And the older
/// one stays.
#[test]
fn listen_of_streams_refuses_what_it_cannot_signal() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    let kept = tool.listen_to_streams(&world);
    let wrong = Error::InvalidArgument(Argument::Capability);
    let nothing = Message {
        capability: None,
        ..Request::Listen { notification: kept }.encode()
    };
    assert_eq!(world.server.message(31, nothing), Some(wrong.encode()));
    let other = world.server.capability();
    let request = Request::Listen {
        notification: other,
    };
    assert_eq!(tool.ask(request), refused(wrong));
    assert_eq!((world.server.held(other), world.server.held(kept)), (0, 1));
    assert!(!tool.can_read());
    let before = world.server.signals(kept);
    world.enter("a\n");
    assert_eq!(world.server.signals(kept), before + 1);
}

/// "If the client sends another capability with the same request, that one replaces the first."
#[test]
fn a_new_notification_for_streams_replaces_the_old_one() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let tool = world.tool(31);
    let old = tool.listen_to_streams(&world);
    assert!(!tool.can_read());
    let new = tool.listen_to_streams(&world);
    assert_eq!((world.server.held(old), world.server.held(new)), (0, 1));
    assert!(!tool.can_read());
    world.enter("a\n");
    assert_eq!(world.server.signals(old), 1);
    assert_eq!(world.server.signals(new), 2);
}

/// "The client can take the Notification back at any time. `signal` then fails. The server deletes
/// what it has kept for this, and goes on."
#[test]
fn a_notification_for_streams_can_be_taken_back() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (tool, other) = (world.tool(31), world.tool(32));
    let (gone, kept) = (
        tool.listen_to_streams(&world),
        other.listen_to_streams(&world),
    );
    assert!(!tool.can_read() && !other.can_read());
    world.server.revoke(gone);
    world.enter("a\n");
    assert_eq!(world.server.signals(kept), 2);
    assert_eq!(tool.read_now(9).unwrap(), b"a\n");
    let new = tool.listen_to_streams(&world);
    assert!(!tool.can_read());
    world.enter("b\n");
    assert_eq!(world.server.signals(new), 2);
}

/// "It has nothing to do with a `listen` of the server's own protocol, such as that of a terminal."
#[test]
fn both_kinds_of_listen_are_apart() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    let own = shell.listen(&world);
    let streams = shell.listen_to_streams(&world);
    let counts = || [own, streams].map(|one| world.server.signals(one));
    assert_eq!((world.server.held(own), world.server.held(streams)), (1, 1));
    assert!(!shell.can_read());
    let [own_before, streams_before] = counts();
    world.enter("a\n");
    assert_eq!(counts(), [own_before, streams_before + 1]);
    assert_eq!(shell.read_now(9).unwrap(), b"a\n");
    assert!(!shell.can_read());
    world.press([ctrl('c')]);
    assert_eq!(counts(), [own_before + 1, streams_before + 1]);
    shell.set_way(Way::Keys).unwrap();
    world.enter("b\n");
    let [own_after, streams_after] = counts();
    assert!(own_after > own_before + 1);
    assert_eq!(streams_after, streams_before + 1);
}

/// What happens in the random test.
#[derive(Clone, Debug)]
enum Step {
    Press(Vec<Key>),
    /// A program that listens asks with `ready`, for reading or for both directions.
    Ready(usize, bool),
    /// It asks with `read_now`.
    ReadNow(usize, u64),
    /// It sends another Notification.
    Listen(usize),
    /// One of two others waits in `read`.
    Read(usize, u64),
    /// A program chooses a mode.
    SetMode(usize, u64),
    /// A program asks for keys, or gives them back.
    SetWay(usize, Way),
    /// The program with the keys fetches some.
    NextKeys(usize),
    Forget(usize),
    /// A program prints questions to the terminal.
    Print(usize),
    /// A program that listens closes the stream, and is admitted again.
    Close(usize),
    /// `init` names the same controller again.
    Control,
}

/// How many programs listen. The first one is the controller.
const LISTENERS: usize = 4;

/// One program that listens.
struct Listener<'w, 'r> {
    program: Program<'w, 'r>,
    notification: SlotName,
    /// If a question is remembered, how many signals there were when it was asked.
    question: Option<u64>,
    /// How many signals there were at the last look.
    seen: u64,
}

impl Listener<'_, '_> {
    /// It has asked, and this is whether the stream was ready.
    fn has_asked(&mut self, is_ready: bool) {
        if is_ready {
            assert_eq!(self.question, None, "no signal, but the stream is ready");
        } else if self.question.is_none() {
            self.question = Some(self.seen);
        }
    }
}

fn step() -> impl Strategy<Value = Step> {
    let keys = select(vec![
        key('a'),
        key('é'),
        ENTER,
        ENTER,
        BACKSPACE,
        UP,
        ctrl('c'),
        ctrl('d'),
        ctrl('u'),
        ctrl('\\'),
        ctrl('j'),
        PAGE_UP,
    ]);
    let who = 0..LISTENERS;
    let way = select(vec![Way::Keys, Way::Lines, Way::Lines]);
    let mode = prop_oneof![Just(USUAL), Just(0_u64), 0_u64..16];
    prop_oneof![
        12 => vec(keys, 1..4).prop_map(Step::Press),
        10 => (who.clone(), any::<bool>()).prop_map(|(index, both)| Step::Ready(index, both)),
        10 => (who.clone(), 1_u64..6).prop_map(|(index, most)| Step::ReadNow(index, most)),
        1 => who.clone().prop_map(Step::Listen),
        2 => (0_usize..2, 1_u64..6).prop_map(|(index, most)| Step::Read(index, most)),
        3 => (who.clone(), mode).prop_map(|(index, mode)| Step::SetMode(index, mode)),
        3 => (who.clone(), way).prop_map(|(index, way)| Step::SetWay(index, way)),
        1 => (1_usize..5).prop_map(Step::NextKeys),
        1 => who.clone().prop_map(Step::Forget),
        2 => who.clone().prop_map(Step::Print),
        1 => (1..LISTENERS).prop_map(Step::Close),
        1 => Just(Step::Control),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_024))]

    /// Nobody waits for ever, and nobody is signalled twice for one question.
    #[test]
    fn no_signal_is_missed_and_none_comes_twice(steps in vec(step(), 1..60)) {
        let root = StandIn::root();
        let world = World::new(&root, 20, 4);
        let observer = world.tool(50);
        let readers = [world.tool(51), world.tool(52)];
        let mut listeners: Vec<_> = (0..LISTENERS as u64)
            .map(|index| {
                let program = if index == 0 { world.shell() } else { world.tool(30 + index) };
                // So that this is no request of its own later.
                program.buffer();
                let notification = program.listen_to_streams(&world);
                let seen = world.server.signals(notification);
                Listener { program, notification, question: None, seen }
            })
            .collect();
        for step in steps {
            match step {
                Step::Press(keys) => world.press(keys),
                Step::Ready(index, both) => {
                    let direction = if both { Direction::Both } else { Direction::Read };
                    let (ready, _) = listeners[index].program.ready(INPUT, direction).unwrap();
                    listeners[index].has_asked(ready == 1);
                }
                Step::ReadNow(index, most) => {
                    let result = listeners[index].program.read_now(most);
                    if result.is_err() {
                        prop_assert_eq!(&result, &refused(Error::NotYet));
                    }
                    listeners[index].has_asked(result.is_ok());
                }
                Step::Listen(index) => {
                    let listener = &mut listeners[index];
                    listener.notification = listener.program.listen_to_streams(&world);
                    listener.seen = world.server.signals(listener.notification);
                    prop_assert_eq!(listener.seen, 1);
                    // "Questions that are open stay if a program calls it again."
                    listener.question = listener.question.map(|_| listener.seen);
                }
                Step::Read(index, most) => drop(readers[index].read(most)),
                Step::SetMode(index, mode) => listeners[index].program.set_mode(mode),
                Step::SetWay(index, way) => {
                    let _ = listeners[index].program.set_way(way);
                }
                Step::NextKeys(count) => {
                    for listener in &listeners {
                        for _ in 0..count {
                            let _ = listener.program.next_key();
                        }
                    }
                }
                Step::Forget(index) => listeners[index].program.forget().unwrap(),
                Step::Print(index) => listeners[index].program.print("\u{1b}[6nx\u{1b}[5n"),
                Step::Close(index) => {
                    let listener = &mut listeners[index];
                    listener.program.ask(Request::Close { stream: INPUT }).unwrap();
                    // A question ends with the use of the stream.
                    listener.question = None;
                    world.tool(listener.program.number);
                }
                Step::Control => {
                    prop_assert_eq!(world.control(INIT, SHELL), Ok(()));
                    // The page does not say whether it still is a user in between. So it asks again.
                    let listener = &mut listeners[0];
                    listener.question = None;
                    listener.seen = world.server.signals(listener.notification);
                    let is_ready = listener.program.can_read();
                    listener.has_asked(is_ready);
                }
            }
            let is_ready = observer.can_read();
            for listener in &mut listeners {
                let number = listener.program.number;
                let count = world.server.signals(listener.notification);
                match listener.question {
                    None => prop_assert_eq!(count, listener.seen, "{} has not asked", number),
                    Some(before) if count > before => {
                        prop_assert_eq!(count, before + 1, "{} was signalled twice", number);
                        listener.question = None;
                    }
                    Some(_) => prop_assert!(!is_ready, "{} was not signalled", number),
                }
                listener.seen = count;
            }
        }
    }
}
