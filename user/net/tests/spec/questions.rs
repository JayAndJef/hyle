//! The four requests that do not wait, at a connection, and who gets a signal when.

use abi::SlotName;

use crate::judge::Flow;
use crate::lan::{ALIVE, Dice, FRIEND, Manner, Peer, text};
use crate::streams::{by_hand, fill};
use crate::wire::ACK;
use crate::world::{
    ADMIT, GONE, HEAR, LIMIT, NO_NETWORK, NOT_ALLOWED, NOT_FOUND, Program, READ_NOW, READY, RESET,
    TIMED_OUT, WRITE_NOW, World, Wrong, only, wrong,
};

/// "The operation has not finished", from the errors that every protocol has.
const NOT_YET: Wrong = (9, 0);

/// The room for bytes to send.
const ROOM: usize = 65_535;

/// The other side answers by itself, but goes on after the end of `net`.
const OPEN_ENDED: Manner = Manner {
    ends_too: false,
    ..ALIVE
};

/// Counts the signals that come after this moment.
struct Signals<'w> {
    world: &'w World,
    notification: SlotName,
    seen: u64,
}

impl<'w> Signals<'w> {
    /// Lets the program listen.
    fn of(program: &Program<'w>) -> Self {
        let world = program.world;
        let notification = world.net.notification();
        let answer = program.send(HEAR, [0; 4], Some(notification));
        assert_eq!(answer.now(), Ok([0; 4]));
        Self {
            world,
            notification,
            seen: world.net.signals(notification),
        }
    }

    /// Returns how many there were since the last call.
    fn next(&mut self) -> u64 {
        let all = self.world.net.signals(self.notification);
        let new = all - self.seen;
        self.seen = all;
        new
    }
}

/// Reads without waiting.
fn read_now(program: &Program<'_>, stream: u64, most: u64) -> Result<Vec<u8>, Wrong> {
    program.buffer();
    let request = program.begin(READ_NOW, [stream, most, 0, 0]);
    let bytes = program.bytes(&request);
    program.world.run();
    bytes
}

/// Writes without waiting, and returns how many bytes `net` has taken.
fn write_now(program: &Program<'_>, stream: u64, bytes: &[u8]) -> Result<usize, Wrong> {
    program.buffer().write(0, bytes).unwrap();
    let count = bytes.len() as u64;
    let answer = program.ask(WRITE_NOW, [stream, count, 0, 0]);
    program.world.run();
    let taken = usize::try_from(only(answer?)).unwrap();
    assert!((1..=bytes.len()).contains(&taken));
    Ok(taken)
}

/// Returns what is ready, and whether the other end is gone.
fn ready(program: &Program<'_>, stream: u64, direction: u64) -> (u64, u64) {
    let answer = program.ask(READY, [stream, direction, 0, 0]);
    let [ready, is_gone, 0, 0] = answer.unwrap() else {
        panic!("words that are not used");
    };
    (ready, is_gone)
}

/// Confirms all but so many of the bytes that have arrived at the other side.
fn confirm_all_but(world: &World, flow: Flow, rest: usize) {
    let rest = u32::try_from(rest).unwrap();
    world.peer_sends(flow, |peer| {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.seq = segment.seq.wrapping_add(u32::try_from(peer.sent).unwrap());
        segment.ack = segment.ack.wrapping_sub(rest);
        peer.pack(&segment)
    });
}

#[test]
fn a_new_connection() {
    let world = World::new();
    let program = world.program(20);
    // `ready` needs no buffer.
    let (stream, _) = program.opened();
    assert_eq!(ready(&program, stream, 1), (0, 0));
    assert_eq!(ready(&program, stream, 2), (2, 0));
    assert_eq!(ready(&program, stream, 3), (2, 0));
}

#[test]
fn bytes_arrive() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let mut signals = Signals::of(&program);
    assert_eq!(read_now(&program, stream, 10), Err(NOT_YET));
    assert_eq!(ready(&program, stream, 1), (0, 0));
    world.pass(1_000);
    assert_eq!(signals.next(), 0);
    world.sends(flow, b"abcde");
    assert_eq!(signals.next(), 1);
    assert_eq!(ready(&program, stream, 3), (3, 0));
    let mut all = read_now(&program, stream, 2).unwrap();
    assert!((1..=2).contains(&all.len()));
    all.extend(read_now(&program, stream, 65_536).unwrap());
    assert_eq!(all, b"abcde");
    // Nobody has asked, so there is no signal.
    world.sends(flow, b"f");
    assert_eq!(signals.next(), 0);
    assert_eq!(read_now(&program, stream, 9).unwrap(), b"f");
}

#[test]
fn the_end_of_what_comes() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let mut signals = Signals::of(&program);
    assert_eq!(ready(&program, stream, 1), (0, 0));
    world.ends(flow);
    assert_eq!(signals.next(), 1);
    for _ in 0..3 {
        // "If the other computer has only said that nothing more comes, it is not" gone.
        assert_eq!(ready(&program, stream, 3), (3, 0));
        assert_eq!(read_now(&program, stream, 5).unwrap(), b"");
    }
    assert_eq!(write_now(&program, stream, b"more"), Ok(4));
    assert_eq!(world.peer(flow).got, b"more");
    // "The other end is gone if nothing comes and nothing can be sent any more."
    program.finish(stream).unwrap();
    assert_eq!(ready(&program, stream, 3), (3, 1));
    assert_eq!(read_now(&program, stream, 5).unwrap(), b"");
    assert_eq!(write_now(&program, stream, b"x"), Err(NOT_ALLOWED));
    assert_eq!(signals.next(), 0);
}

#[test]
fn after_finish() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    let mut signals = Signals::of(&program);
    program.finish(stream).unwrap();
    // "A connection is ready for writing after `finish`", because `write` would not wait.
    assert_eq!(ready(&program, stream, 3), (2, 0));
    assert_eq!(write_now(&program, stream, b"x"), Err(NOT_ALLOWED));
    assert_eq!(read_now(&program, stream, 5), Err(NOT_YET));
    world.sends(flow, b"back");
    assert_eq!(signals.next(), 1);
    assert_eq!(read_now(&program, stream, 5).unwrap(), b"back");
    assert_eq!(ready(&program, stream, 3), (2, 0));
    world.ends(flow);
    assert_eq!(signals.next(), 1);
    assert_eq!(ready(&program, stream, 3), (3, 1));
}

#[test]
fn finish_answers_a_question_about_writing() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = by_hand(&program);
    world.set_creator(30, 20);
    program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
    let child = world.program(30);
    let mut signals = Signals::of(&child);
    fill(&program, stream);
    assert_eq!(write_now(&child, stream, b"x"), Err(NOT_YET));
    program.finish(stream).unwrap();
    assert_eq!(signals.next(), 1);
    assert_eq!(ready(&child, stream, 2), (2, 0));
    assert_eq!(write_now(&child, stream, b"x"), Err(NOT_ALLOWED));
}

/// A connection is ready as soon as there is room for one byte, unlike a pipe.
#[test]
fn room_for_one_byte() {
    let world = World::new();
    let program = world.program(20);
    for length in [0, 1, 4_096, 65_536] {
        let (stream, flow) = by_hand(&program);
        let mut signals = Signals::of(&program);
        assert_eq!(fill(&program, stream), ROOM);
        if length == 0 {
            assert_eq!(ready(&program, stream, 2), (0, 0));
        } else {
            let result = write_now(&program, stream, &text(1, length));
            assert_eq!(result, Err(NOT_YET));
        }
        world.pass(100);
        assert_eq!(signals.next(), 0);
        let got = world.peer(flow).got.len();
        confirm_all_but(&world, flow, got - 1);
        assert_eq!(signals.next(), 1);
        assert_eq!(ready(&program, stream, 3), (2, 0));
        assert_eq!(write_now(&program, stream, b"xyz"), Ok(1));
        assert_eq!(write_now(&program, stream, b"yz"), Err(NOT_YET));
        assert_eq!(signals.next(), 0);
        world.peer_sends(flow, Peer::rst);
        assert_eq!(signals.next(), 1);
        program.close(stream).unwrap();
    }
}

#[test]
fn write_now_takes_what_fits() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = by_hand(&program);
    let bytes = text(2, 65_536);
    let mut all = 0;
    loop {
        match write_now(&program, stream, &bytes) {
            Ok(count) => all += count,
            Err(error) => {
                assert_eq!(error, NOT_YET);
                break;
            }
        }
    }
    assert_eq!(all, ROOM);
}

/// Both questions wait, and one packet answers them.
fn breaks(cut: impl FnOnce(&World, Flow), error: Wrong) {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    fill(&program, stream);
    let mut signals = Signals::of(&program);
    assert_eq!(ready(&program, stream, 3), (0, 0));
    cut(&world, flow);
    // "If one event answers several of them, that is one signal."
    assert_eq!(signals.next(), 1, "{error:?}");
    for _ in 0..3 {
        assert_eq!(ready(&program, stream, 3), (3, 1), "{error:?}");
        assert_eq!(read_now(&program, stream, 5), Err(error));
        assert_eq!(write_now(&program, stream, b"x"), Err(error));
    }
    assert_eq!(signals.next(), 0);
    program.finish(stream).unwrap();
    assert_eq!(write_now(&program, stream, b"x"), Err(NOT_ALLOWED));
    assert_eq!(ready(&program, stream, 3), (3, 1));
}

#[test]
fn an_error_answers_every_question() {
    breaks(|world, flow| world.peer_sends(flow, Peer::rst), RESET);
    breaks(|world, _| world.pass(61_000), TIMED_OUT);
    breaks(|world, _| world.card_gone(), NO_NETWORK);
    let without_cable = |world: &World, _| {
        world.cable(false);
        world.pass(5_100);
    };
    breaks(without_cable, NO_NETWORK);
}

/// "`read` first returns what had arrived before it."
#[test]
fn bytes_from_before_an_error() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.sends(flow, b"early");
    world.peer_sends(flow, Peer::rst);
    assert_eq!(ready(&program, stream, 3), (3, 1));
    assert_eq!(write_now(&program, stream, b"x"), Err(RESET));
    let mut all = Vec::new();
    while all.len() < 5 {
        all.extend(read_now(&program, stream, 3).unwrap());
    }
    assert_eq!(all, b"early");
    assert_eq!(read_now(&program, stream, 3), Err(RESET));
    // The end was there before the error.
    let (stream, flow) = program.opened();
    world.ends(flow);
    world.peer_sends(flow, Peer::rst);
    assert_eq!(read_now(&program, stream, 3).unwrap(), b"");
    assert_eq!(write_now(&program, stream, b"x"), Err(RESET));
    assert_eq!(ready(&program, stream, 3), (3, 1));
}

#[test]
fn a_cable_that_comes_back_soon() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let mut signals = Signals::of(&program);
    assert_eq!(ready(&program, stream, 1), (0, 0));
    world.cable(false);
    world.pass(4_000);
    assert_eq!(ready(&program, stream, 3), (2, 0));
    world.cable(true);
    assert_eq!(signals.next(), 0, "nothing has happened");
    world.sends(flow, b"x");
    assert_eq!(signals.next(), 1);
}

/// "If others wait in `read` for the same stream, the bytes that come next are for them."
#[test]
fn whoever_waits_in_read_comes_first() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.set_creator(30, 20);
    program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
    let child = world.program(30);
    let mut signals = Signals::of(&program);
    assert_eq!(read_now(&program, stream, 9), Err(NOT_YET));
    let request = child.read(stream, 9);
    world.sends(flow, b"child");
    assert_eq!(child.bytes(&request).unwrap(), b"child");
    assert_eq!(signals.next(), 0);
    assert_eq!(read_now(&program, stream, 9), Err(NOT_YET));
    let request = child.read(stream, 2);
    world.sends(flow, b"abcd");
    let first = child.bytes(&request).unwrap();
    assert_eq!(signals.next(), 1);
    let rest = read_now(&program, stream, 9).unwrap();
    assert_eq!([first, rest].concat(), b"abcd");
}

/// "The answer is `NotYet`, and never `LimitReached` for this reason."
#[test]
fn thirty_that_wait_change_nothing() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let waiting: Vec<_> = (100..130)
        .map(|number| {
            world.set_creator(number, 20);
            program.ask(ADMIT, [stream, number, 0, 0]).unwrap();
            world.program(number).read(stream, 1)
        })
        .collect();
    assert!(waiting.iter().all(crate::world::Request::waits));
    assert_eq!(program.read(stream, 1).now(), Err(LIMIT));
    let mut signals = Signals::of(&program);
    assert_eq!(read_now(&program, stream, 1), Err(NOT_YET));
    world.sends(flow, &text(1, 31));
    assert!(waiting.iter().all(|one| one.one() == Ok(1)));
    assert_eq!(signals.next(), 1);
    assert_eq!(read_now(&program, stream, 5).unwrap(), text(1, 31)[30..]);
}

#[test]
fn errors_in_the_order_of_the_pages() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    for label in [READ_NOW, WRITE_NOW] {
        // There is no buffer yet.
        assert_eq!(program.ask(label, [stream, 0, 0, 0]), Err(NOT_ALLOWED));
        assert_eq!(program.ask(label, [999, 1, 0, 0]), Err(NOT_ALLOWED));
    }
    program.buffer();
    for label in [READ_NOW, WRITE_NOW] {
        for count in [0, 65_537, u64::MAX] {
            assert_eq!(program.ask(label, [999, count, 0, 0]), Err(wrong(2)));
        }
        assert_eq!(program.ask(label, [999, 1, 0, 0]), Err(NOT_FOUND));
    }
    for direction in [0, 4, u64::MAX] {
        assert_eq!(program.ask(READY, [999, direction, 0, 0]), Err(wrong(2)));
    }
    assert_eq!(program.ask(READY, [999, 3, 0, 0]), Err(NOT_FOUND));
    let other = world.program(21);
    assert_eq!(other.ask(READY, [stream, 3, 0, 0]), Err(NOT_FOUND));
}

/// "The server signals once at the start, when it takes the capability."
#[test]
fn listen_signals_once_at_the_start() {
    let world = World::new();
    let program = world.program(20);
    for _ in 0..3 {
        let notification = world.net.notification();
        let answer = program.send(HEAR, [0; 4], Some(notification));
        assert_eq!(answer.now(), Ok([0; 4]));
        assert_eq!(world.net.signals(notification), 1);
        assert_eq!(world.net.held(notification), 1);
    }
}

#[test]
fn listen_needs_a_notification() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let mut signals = Signals::of(&program);
    assert_eq!(ready(&program, stream, 1), (0, 0));
    let other = world.net.capability();
    for number in [20, 21] {
        let program = world.program(number);
        for capability in [None, Some(other)] {
            let answer = program.send(HEAR, [0; 4], capability);
            assert_eq!(answer.now(), Err(wrong(5)));
        }
    }
    assert_eq!(world.net.held(other), 0);
    // "An older Notification then stays."
    world.sends(flow, b"x");
    assert_eq!(signals.next(), 1);
}

/// "`net` serves 32 programs", and each of them can listen.
#[test]
fn every_client_can_listen() {
    let world = World::new();
    let mut signals: Vec<_> = (100..132)
        .map(|number| Signals::of(&world.program(number)))
        .collect();
    let more = world.net.notification();
    let answer = world.program(200).send(HEAR, [0; 4], Some(more));
    assert_eq!(answer.now(), Err(LIMIT));
    assert_eq!(world.net.held(more), 0);
    // All of them hear of their own connection.
    let programs: Vec<_> = (100..132).map(|number| world.program(number)).collect();
    let opened: Vec<_> = programs.iter().map(Program::opened).collect();
    for (program, (stream, _)) in programs.iter().zip(&opened) {
        assert_eq!(ready(program, *stream, 1), (0, 0));
    }
    for (index, (_, flow)) in opened.iter().enumerate() {
        world.sends(*flow, b"x");
        let new: Vec<_> = signals.iter_mut().map(Signals::next).collect();
        let expected: Vec<_> = (0..32).map(|one| u64::from(one == index)).collect();
        assert_eq!(new, expected);
    }
    // A place becomes free, and with it the slot.
    programs[3].end();
    assert_eq!(world.net.held(signals[3].notification), 0);
    let answer = world.program(200).send(HEAR, [0; 4], Some(more));
    assert_eq!(answer.now(), Ok([0; 4]));
}

#[test]
fn closing_ends_a_question() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    let (other, other_flow) = program.open(FRIEND, 81, ALIVE);
    let mut signals = Signals::of(&program);
    assert_eq!(ready(&program, stream, 1), (0, 0));
    assert_eq!(ready(&program, other, 1), (0, 0));
    program.close(stream).unwrap();
    world.ends(flow);
    world.pass(1_000);
    assert_eq!(signals.next(), 0);
    world.sends(other_flow, b"x");
    assert_eq!(signals.next(), 1);
}

/// "`signal` then fails. The server deletes what it has kept for this, and goes on."
#[test]
fn a_notification_that_was_taken_back() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let lost = Signals::of(&program).notification;
    assert_eq!(ready(&program, stream, 1), (0, 0));
    world.net.revoke(lost);
    world.sends(flow, b"x");
    assert_eq!(read_now(&program, stream, 5).unwrap(), b"x");
    assert_eq!(read_now(&program, stream, 5), Err(NOT_YET));
    let mut signals = Signals::of(&program);
    assert_eq!(read_now(&program, stream, 5), Err(NOT_YET));
    world.sends(flow, b"y");
    assert_eq!(signals.next(), 1);
}

#[test]
fn a_question_ends_a_request_that_waits() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    let read = program.read(stream, 1);
    assert_eq!(ready(&program, stream, 1), (0, 0));
    assert_eq!(read.now(), Err(GONE));
}

/// Program 30 listens and asks. Program 20 uses the same connection, does not listen, and asks
/// `ready` after each step. So it shows when an answer has changed, and then 30 must have heard
/// of it. The step can come from either program, from the other computer, or from the card.
#[test]
fn no_signal_is_missed_and_none_comes_twice() {
    let mut counts = [0; 4];
    for seed in 0..150 {
        let world = World::new();
        let mut dice = Dice::new(seed);
        let program = world.program(20);
        let (stream, flow) = by_hand(&program);
        world.set_creator(30, 20);
        program.ask(ADMIT, [stream, 30, 0, 0]).unwrap();
        let child = world.program(30);
        let mut signals = Signals::of(&child);
        // Whether the server remembers a question: about reading, and about writing.
        let mut asked = [false; 2];
        // How many bytes nobody has read yet, and whether the other side goes on.
        let (mut unread, mut is_alive, mut has_end) = (0, true, false);
        let mut steps = Vec::new();
        for _ in 0..60 {
            let step = dice.below(100);
            let length = [1, 3, 500, 1_460][dice.below(4)];
            steps.push((step, length));
            match step {
                0..12 if is_alive && !has_end && unread + length < 60_000 => {
                    unread += length;
                    world.peer_sends(flow, |peer| peer.data(&text(seed, length)));
                }
                12..30 if is_alive => world.peer_sends(flow, |peer| peer.ack()),
                30 if is_alive && !has_end => {
                    has_end = true;
                    world.peer_sends(flow, Peer::fin);
                }
                31 if is_alive => {
                    is_alive = false;
                    world.peer_sends(flow, Peer::rst);
                }
                32 if is_alive && dice.percent(30) => {
                    is_alive = false;
                    world.card_gone();
                }
                33 => {
                    program.finish(stream).unwrap();
                }
                34..45 => {
                    let result = read_now(&program, stream, 65_536);
                    unread -= result.map_or(0, |bytes| bytes.len());
                }
                45..60 => while write_now(&program, stream, &text(3, 65_536)).is_ok() {},
                60..75 => match read_now(&child, stream, length as u64) {
                    Ok(bytes) => unread -= bytes.len(),
                    Err(error) => asked[0] |= error == NOT_YET,
                },
                75..87 => {
                    let result = write_now(&child, stream, &text(4, length));
                    asked[1] |= result == Err(NOT_YET);
                }
                87.. => {
                    let direction = 1 + dice.below(3) as u64;
                    let (is_ready, _) = ready(&child, stream, direction);
                    let open = direction & !is_ready;
                    asked[0] |= open & 1 != 0;
                    asked[1] |= open & 2 != 0;
                }
                _ => continue,
            }
            let (is_ready, _) = ready(&program, stream, 3);
            let answered = [asked[0] && is_ready & 1 != 0, asked[1] && is_ready & 2 != 0];
            let is_answered = answered.contains(&true);
            // "If one event answers several of them, that is one signal."
            assert_eq!(
                signals.next(),
                u64::from(is_answered),
                "{answered:?}, seed {seed}, after {steps:?}"
            );
            for (index, is_answered) in answered.into_iter().enumerate() {
                if is_answered {
                    asked[index] = false;
                    counts[index] += 1;
                }
            }
            if is_answered && !is_alive {
                counts[2] += 1;
            }
            if has_end && answered[0] {
                counts[3] += 1;
            }
        }
    }
    let least = [100, 40, 10, 10];
    let is_frequent = counts
        .iter()
        .zip(least)
        .all(|(count, least)| *count >= least);
    assert!(is_frequent, "too few signals to say anything: {counts:?}");
}
