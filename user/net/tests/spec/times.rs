//! All time limits, with a moment before and after each.

use crate::judge::Flow;
use crate::lan::{ALIVE, BY_HAND, FRIEND, Manner, Peer, STRANGER, text};
use crate::wire::{ACK, FIN, Frame, RST, SYN};
use crate::world::{LIMIT, Program, TIMED_OUT, World};

const HOUR: u64 = 3_600_000;

const OPEN_ENDED: Manner = Manner {
    ends_too: false,
    ..ALIVE
};

fn by_hand(program: &Program<'_>) -> (u64, Flow) {
    program.buffer();
    let opened = program.open(FRIEND, 80, BY_HAND);
    program.world.take();
    opened
}

/// Returns whether `net` still knows a connection: it does not refuse a segment for it.
fn knows(world: &World, flow: Flow) -> bool {
    world.take();
    world.peer_sends(flow, |peer| {
        let mut segment = peer.segment(0, ACK, b"x");
        segment.seq = segment.seq.wrapping_sub(1);
        peer.pack(&segment)
    });
    let answers = world.segments(flow);
    assert_eq!(answers.len(), 1, "one answer");
    !answers[0].has(RST)
}

#[test]
fn nobody_sends_anything() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let request = program.read(stream, 10);
    world.take();
    world.pass(20 * HOUR);
    assert_eq!(world.segments(flow), Vec::new(), "nobody has asked for it");
    assert!(request.waits());
    world.sends(flow, b"at last");
    assert_eq!(program.bytes(&request).unwrap(), b"at last");
    program.put(stream, b"yes");
    assert_eq!(world.peer(flow).got, b"yes");
    // One direction has ended, and the other computer has confirmed it.
    let (stream, flow) = program.open(FRIEND, 81, OPEN_ENDED);
    program.finish(stream).unwrap();
    world.pass(20 * HOUR);
    world.sends(flow, b"at last");
    assert_eq!(program.get(stream).unwrap(), b"at last");
}

#[test]
fn bytes_that_nobody_confirms() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = by_hand(&program);
    // It counts from when the bytes wait.
    world.pass(HOUR);
    program.put(stream, b"?");
    let request = program.read(stream, 10);
    world.pass(59_990);
    assert!(request.waits());
    world.pass(20);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn an_end_that_nobody_confirms() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = by_hand(&program);
    world.pass(HOUR);
    program.finish(stream).unwrap();
    let request = program.read(stream, 10);
    world.pass(59_990);
    assert!(request.waits());
    world.pass(20);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn everything_that_comes_starts_the_time_again() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"?");
    let old = world.peer(flow).segment(0, ACK, &[]);
    let old = {
        let mut old = old;
        old.ack = old.ack.wrapping_sub(1);
        old
    };
    for _ in 0..10 {
        world.pass(50_000);
        // It answers, but does not confirm the byte.
        world.peer_sends(flow, |peer| peer.pack(&old));
    }
    let request = program.read(stream, 10);
    world.pass(59_990);
    assert!(request.waits());
    world.pass(20);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn a_silent_side_with_a_closed_window() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"0123456789");
    world.peer_sends(flow, |peer| {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.window = 0;
        peer.pack(&segment)
    });
    program.put(stream, b"more");
    let request = program.read(stream, 10);
    world.pass(59_990);
    assert!(request.waits());
    world.pass(20);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn a_half_open_connection() {
    for wait in [4_900, 5_100] {
        let world = World::new();
        let program = world.program(20);
        let listener = program.listen(80).unwrap();
        let mut peer = Peer::new(STRANGER, 999, 80, BY_HAND, 5);
        world.give(&peer.syn());
        let answer = world.take().iter().find_map(Frame::tcp).unwrap();
        assert_eq!(answer.flags, SYN | ACK);
        peer.meets(&answer);
        world.pass(wait);
        world.take();
        world.give(&peer.ack());
        let request = program.accept(listener);
        assert_eq!(request.waits(), wait > 5_000, "after {wait} ms");
        if wait > 5_000 {
            let answers = world.take();
            assert_eq!(answers.len(), 1);
            assert!(answers[0].tcp().unwrap().has(RST));
        }
    }
}

#[test]
fn the_last_bytes_of_a_connection_that_nobody_uses() {
    for room in [0, 500] {
        let world = World::new();
        let program = world.program(20);
        let manner = Manner {
            room: room + 1,
            reads: false,
            ..OPEN_ENDED
        };
        let (stream, flow) = program.open(FRIEND, 80, manner);
        program.write(stream, &text(1, 5_000)).one().unwrap();
        program.close(stream).unwrap();
        // The other side answers all the time, but takes nothing.
        world.pass(59_900);
        assert!(!world.peer(flow).was_reset, "60 seconds are not over");
        world.pass(200);
        assert!(world.peer(flow).was_reset, "it breaks the connection off");
    }
}

#[test]
fn the_end_of_a_connection_that_nobody_uses() {
    // The other side has all bytes, and confirms the end, but never ends itself.
    let world = World::new();
    let program = world.program(20);
    for port in 0..16 {
        let (stream, flow) = program.open(FRIEND, 100 + port, OPEN_ENDED);
        program.close(stream).unwrap();
        assert!(world.peer(flow).is_open());
    }
    assert_eq!(program.connect(FRIEND, 99).now(), Err(LIMIT));
    world.judge().connects.clear();
    world.pass(60_100);
    program.open(FRIEND, 99, ALIVE);
}

#[test]
fn a_silent_side_of_a_connection_that_nobody_uses() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"last words");
    world.pass(30_000);
    world.peer_sends(flow, |peer| {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.ack = segment.ack.wrapping_sub(10);
        peer.pack(&segment)
    });
    program.close(stream).unwrap();
    world.pass(59_800);
    assert!(knows(&world, flow));
    world.pass(400);
    assert!(!knows(&world, flow));
}

#[test]
fn the_memory_of_a_connection() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.close(stream).unwrap();
    // The other side confirms the end and ends too. Its last packet comes again, because the
    // answer of `net` can be lost.
    world.peer_sends(flow, |peer| peer.ack());
    let last = world.peer(flow).segment(0, ACK | FIN, &[]);
    let again = || {
        world.take();
        let frame = world.peer(flow).pack(&last);
        world.give(&frame);
        let answers = world.segments(flow);
        assert_eq!(answers.len(), 1);
        answers[0].clone()
    };
    let first = again();
    assert_eq!(first.flags, ACK);
    assert_eq!(first.ack, world.peer(flow).first.wrapping_add(2));
    world.pass(9_900);
    assert_eq!(again().flags, ACK);
    // The page counts 10 seconds. RFC 9293 begins again with such a packet.
    world.pass(10_100);
    assert!(again().has(RST));
}

#[test]
fn a_clock_that_signals_for_nothing() {
    let world = World::new();
    let program = world.program(20);
    let request = program.connect(STRANGER, 80);
    for _ in 0..299 {
        world.pass(100);
        world.net.signal(net::ALARM);
        world.net.signal(1);
        assert!(request.waits());
    }
    world.pass(200);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn damaged_segments_do_not_count_as_a_sign_of_life() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"?");
    let request = program.read(stream, 10);
    for _ in 0..5 {
        world.pass(10_000);
        let mut bytes = world.peer(flow).clone().data(b"damaged").bytes();
        *bytes.last_mut().unwrap() ^= 1;
        world.give_bytes(&bytes);
    }
    world.pass(9_900);
    assert!(request.waits());
    world.pass(200);
    assert_eq!(request.now(), Err(TIMED_OUT));
}
