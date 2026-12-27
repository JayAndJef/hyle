//! What goes over a connection, and how it ends.

use crate::judge::Flow;
use crate::lan::{ALIVE, BY_HAND, FRIEND, Manner, STRANGER, text};
use crate::wire::{ACK, Body, FIN, PSH, RST, SYN};
use crate::world::{
    LIMIT, NO_NETWORK, NOT_ALLOWED, NOT_FOUND, Program, READ, RESET, TIMED_OUT, WRITE, World, Wrong,
};

/// The other side answers by itself, but goes on after the end of `net`.
const OPEN_ENDED: Manner = Manner {
    ends_too: false,
    ..ALIVE
};

/// Opens a connection whose other side is the test.
pub fn by_hand(program: &Program<'_>) -> (u64, Flow) {
    program.buffer();
    let opened = program.open(FRIEND, 80, BY_HAND);
    program.world.take();
    opened
}

/// Fills all the room for bytes to send, and returns how many there were.
pub fn fill(program: &Program<'_>, stream: u64) -> usize {
    let bytes = text(9, 65_536);
    let mut all = 0;
    loop {
        let request = program.write(stream, &bytes[all % 60_000..]);
        program.world.run();
        match request.answer() {
            Some(count) => all += usize::try_from(count.unwrap()[0]).unwrap(),
            None => return all,
        }
        assert!(all < 1_000_000, "it takes everything");
    }
}

#[test]
fn a_read_brings_what_is_there() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let request = program.read(stream, 100);
    world.pass(1_000);
    assert!(request.waits());
    world.sends(flow, b"a");
    assert_eq!(program.bytes(&request).unwrap(), b"a");
    let bytes = text(1, 1_000);
    world.sends(flow, &bytes);
    let mut all = Vec::new();
    for most in [1, 2, 300, 65_536] {
        let read = program.read(stream, most);
        let part = program.bytes(&read).unwrap();
        assert!(!part.is_empty() && part.len() as u64 <= most);
        all.extend(part);
    }
    assert_eq!(all, bytes);
    assert!(program.has_nothing(stream));
}

#[test]
fn the_end_comes_after_the_last_byte() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.sends(flow, b"last");
    world.ends(flow);
    assert_eq!(program.get(stream).unwrap(), b"last");
    for _ in 0..3 {
        assert_eq!(program.get(stream).unwrap(), b"");
    }
    // The other direction goes on.
    let bytes = text(2, 60_000);
    program.put(stream, &bytes);
    assert_eq!(world.peer(flow).got, bytes);
    assert!(!world.peer(flow).has_end);
    program.finish(stream).unwrap();
    assert!(world.peer(flow).has_end);

    let (stream, flow) = program.opened();
    let request = program.read(stream, 5);
    world.ends(flow);
    assert_eq!(request.one(), Ok(0), "somebody waits already");
}

#[test]
fn finish() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    let bytes = text(3, 65_535);
    let request = program.write(stream, &bytes);
    assert_eq!(request.one(), Ok(65_535));
    assert_eq!(program.finish(stream), Ok([0; 4]));
    world.run();
    assert_eq!(world.peer(flow).got, bytes);
    assert!(world.peer(flow).has_end);
    for _ in 0..3 {
        assert_eq!(program.finish(stream), Ok([0; 4]));
        assert_eq!(program.write(stream, b"more").now(), Err(NOT_ALLOWED));
    }
    let back = text(4, 200_000);
    world.sends(flow, &back);
    assert_eq!(program.get_all(stream), back);
    world.ends(flow);
    assert_eq!(program.get(stream).unwrap(), b"");
    assert_eq!(program.write(stream, b"more").now(), Err(NOT_ALLOWED));
    assert_eq!(program.finish(stream), Ok([0; 4]));
}

#[test]
fn room_for_65_535_bytes_to_send() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    assert_eq!(fill(&program, stream), 65_535);
    let request = program.write(stream, b"0123456789");
    world.pass(100);
    assert!(request.waits());
    // Now there is room for 3 bytes.
    let got = world.peer(flow).got.len();
    assert!(got >= 536, "it sends something");
    world.peer_sends(flow, |peer| {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.ack = segment.ack.wrapping_sub(u32::try_from(got).unwrap()) + 3;
        peer.pack(&segment)
    });
    assert_eq!(request.one(), Ok(3));
    assert!(program.write(stream, b"3456789").waits());
}

#[test]
fn room_for_65_535_bytes_that_arrive() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let bytes = text(5, 150_000);
    world.sends(flow, &bytes);
    // It takes all, and the judge checks that it never promises more.
    assert_eq!(world.peer(flow).confirmed, 65_535);
    world.pass(300_000);
    let sent = world.peer(flow).confirmed;
    assert_eq!(sent, 65_535, "nobody has read");
    let first = program.get(stream).unwrap();
    assert_eq!(first, bytes[..first.len()]);
    world.pass(20_000);
    let mut all = first;
    while all.len() < bytes.len() {
        let read = program.read(stream, 65_536);
        world.pass(20_000);
        all.extend(program.bytes(&read).unwrap());
    }
    assert_eq!(all, bytes);
}

#[test]
fn the_other_side_hears_of_new_room() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    let bytes = text(6, 65_535);
    for part in bytes.chunks(1_460) {
        world.peer_sends(flow, |peer| peer.data(part));
    }
    world.pass(1_000);
    let last = world.segments(flow).pop().unwrap();
    assert_eq!(last.window, 0);
    // One byte more has no room.
    world.peer_sends(flow, |peer| peer.pack(&peer.segment(65_535, ACK, b"?")));
    let answer = world.segments(flow).pop().expect("it must answer");
    assert_eq!((answer.ack, answer.window), (last.ack, 0));
    assert_eq!(program.get(stream).unwrap(), bytes);
    world.pass(1_000);
    let update = world.segments(flow).pop().expect("it says nothing");
    assert_eq!((update.ack, update.window), (last.ack, 65_535));
    assert!(program.has_nothing(stream), "the byte beyond is not there");
}

#[test]
fn nothing_beyond_the_window_counts() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    for (place, data) in [
        (65_535, &b"x"[..]),
        (70_000, b"far away"),
        ((1 << 31) - 5, b"very far"),
        (3_000_000_000, b"or before"),
    ] {
        world.peer_sends(flow, |peer| {
            peer.pack(&peer.segment(place, ACK | PSH, data))
        });
        let answer = world.segments(flow).pop().expect("it must answer");
        assert_eq!(answer.flags & !PSH, ACK);
        assert_eq!(answer.ack, world.peer(flow).first.wrapping_add(1));
    }
    assert!(program.has_nothing(stream));
    world.peer_sends(flow, |peer| peer.data(b"right"));
    assert_eq!(program.get(stream).unwrap(), b"right");
}

#[test]
fn pieces_in_any_order() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    let bytes = text(7, 5_000);
    let pieces = [
        (1_000, 2_000),
        (3_000, 3_001),
        (3_500, 4_900),
        (1_500, 2_500),
        (1_000, 2_000),
        (100, 900),
        (0, 100),
        (0, 950),
        (940, 1_100),
        (2_400, 3_700),
        (4_899, 5_000),
    ];
    let request = program.read(stream, 1);
    for (index, (start, end)) in pieces.into_iter().enumerate() {
        assert_eq!(request.waits(), index < 7, "after {index} pieces");
        world.peer_sends(flow, |peer| {
            peer.pack(&peer.segment(start, ACK, &bytes[start..end]))
        });
    }
    let mut all = program.bytes(&request).unwrap();
    all.extend(program.get_all(stream));
    assert_eq!(all, bytes);
    world.pass(600);
    let last = world.segments(flow).pop().unwrap();
    let ack = last.ack.wrapping_sub(world.peer(flow).first);
    assert_eq!(ack, 5_001);
}

#[test]
fn an_end_that_comes_too_early() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    world.peer_sends(flow, |peer| {
        peer.pack(&peer.segment(5, ACK | FIN, b"world"))
    });
    assert!(program.has_nothing(stream));
    world.peer_sends(flow, |peer| peer.pack(&peer.segment(0, ACK, b"hello")));
    assert_eq!(program.get(stream).unwrap(), b"helloworld");
    world.peer_sends(flow, |peer| peer.pack(&peer.segment(10, ACK | FIN, &[])));
    assert_eq!(program.get(stream).unwrap(), b"");
}

#[test]
fn nothing_comes_after_the_end() {
    // The bytes that count for nothing begin with the end, right behind it, and far behind it.
    for place in [2, 3, 10] {
        let world = World::new();
        let program = world.program(20);
        let (stream, flow) = by_hand(&program);
        world.peer_sends(flow, |peer| peer.data(b"ab"));
        assert_eq!(program.get(stream).unwrap(), b"ab");
        world.peer_sends(flow, crate::lan::Peer::fin);
        assert_eq!(program.get(stream).unwrap(), b"");
        // The judge also sees whether `net` confirms them (RFC 9293, 3.10.7.4, step 7).
        world.peer_sends(flow, |peer| peer.pack(&peer.segment(place, ACK, b"!!!")));
        assert_eq!(program.get(stream).unwrap(), b"", "place {place}");
    }
}

#[test]
fn it_confirms_soon() {
    let world = World::new();
    let program = world.program(20);
    let (_, flow) = by_hand(&program);
    for _ in 0..5 {
        world.peer_sends(flow, |peer| peer.data(b"x"));
        // RFC 9293, 3.8.6.3: after less than half a second.
        world.pass(499);
        let last = world.segments(flow).pop().expect("no answer");
        let peer = world.peer(flow);
        let next = peer.first.wrapping_add(1);
        assert_eq!(
            last.ack,
            next.wrapping_add(u32::try_from(peer.sent).unwrap())
        );
    }
}

#[test]
fn segments_that_count_for_nothing() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"0123456789");
    let mut wrong = Vec::new();
    {
        let peer = world.peer(flow);
        // Without an ACK.
        wrong.push(peer.pack(&peer.segment(0, PSH, b"forged")));
        // It confirms what nobody has sent.
        let mut segment = peer.segment(0, ACK, b"forged");
        segment.ack = segment.ack.wrapping_add(1);
        wrong.push(peer.pack(&segment));
        segment.ack = segment.ack.wrapping_add(100_000);
        wrong.push(peer.pack(&segment));
        // Another port, and another computer.
        let mut segment = peer.segment(0, ACK, b"forged");
        segment.from += 1;
        wrong.push(peer.pack(&segment));
        let mut other = peer.clone();
        other.at = STRANGER;
        wrong.push(other.pack(&other.segment(0, ACK, b"forged")));
    }
    for frame in &wrong {
        world.give(frame);
        assert!(program.has_nothing(stream), "{frame:?}");
    }
    let right = {
        let mut peer = world.peer(flow);
        peer.data(b"true").bytes()
    };
    for place in 14..58 {
        let mut damaged = right.clone();
        damaged[place] ^= 1 << (place % 8);
        world.give_bytes(&damaged);
        assert!(program.has_nothing(stream), "byte {place}");
    }
    world.give_bytes(&right);
    assert_eq!(program.get(stream).unwrap(), b"true");
}

#[test]
fn a_forged_reset() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    world.peer_sends(flow, |peer| peer.data(b"12345"));
    program.buffer();
    for place in [70_600, 1 << 30, 3_000_000_000, 4] {
        for flags in [RST, RST | ACK] {
            world.peer_sends(flow, |peer| peer.pack(&peer.segment(place, flags, &[])));
            assert!(program.ask(WRITE, [stream, 1, 0, 0]).is_ok(), "{place}");
        }
    }
    // A SYN breaks nothing off either (RFC 9293, 3.10.7.4).
    for place in [5, 100, 1 << 30] {
        world.peer_sends(flow, |peer| peer.pack(&peer.segment(place, SYN, &[])));
        assert!(program.ask(WRITE, [stream, 1, 0, 0]).is_ok());
    }
    assert_eq!(program.get(stream).unwrap(), b"12345");
    world.peer_sends(flow, |peer| peer.pack(&peer.segment(5, RST, &[])));
    assert_eq!(program.get(stream), Err(RESET));
}

/// Checks what a program gets after an error.
fn after(program: &Program<'_>, stream: u64, before: &[u8], error: Wrong) {
    assert_eq!(program.write(stream, b"x").now(), Err(error));
    let mut all = Vec::new();
    while all.len() < before.len() {
        // Small pieces, so that the error could come in between.
        all.extend(program.bytes(&program.read(stream, 1_000)).unwrap());
        assert_eq!(program.write(stream, b"x").now(), Err(error));
    }
    assert_eq!(all, before);
    for _ in 0..3 {
        assert_eq!(program.get(stream), Err(error));
        assert_eq!(program.write(stream, b"x").now(), Err(error));
    }
    // It is still a stream.
    assert_eq!(program.ask(0x5_0015, [stream, 0, 0, 0]), Ok([4, 3, 0, 0]));
    program.flow(stream);
    assert_eq!(program.finish(stream), Ok([0; 4]));
    assert_eq!(program.write(stream, b"x").now(), Err(NOT_ALLOWED));
    assert_eq!(program.get(stream), Err(error));
    assert_eq!(program.close(stream), Ok([0; 4]));
    assert_eq!(program.get(stream), Err(NOT_FOUND));
}

#[test]
fn the_other_side_breaks_it_off() {
    let world = World::new();
    let program = world.program(20);
    let bytes = text(8, 3_500);
    let (stream, flow) = program.opened();
    world.sends(flow, &bytes);
    world.peer_sends(flow, crate::lan::Peer::rst);
    after(&program, stream, &bytes, RESET);
    // Nothing had arrived.
    let (stream, flow) = program.opened();
    world.peer_sends(flow, crate::lan::Peer::rst);
    after(&program, stream, b"", RESET);
    // Somebody waits already.
    let (stream, flow) = program.opened();
    let request = program.read(stream, 10);
    world.peer_sends(flow, crate::lan::Peer::rst);
    assert_eq!(request.now(), Err(RESET));
    let (stream, flow) = by_hand(&program);
    fill(&program, stream);
    let request = program.write(stream, b"x");
    world.peer_sends(flow, crate::lan::Peer::rst);
    assert_eq!(request.now(), Err(RESET));
}

#[test]
fn an_error_after_the_end() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.sends(flow, b"all");
    world.ends(flow);
    world.peer_sends(flow, crate::lan::Peer::rst);
    assert_eq!(program.write(stream, b"x").now(), Err(RESET));
    assert_eq!(program.get(stream).unwrap(), b"all");
    for _ in 0..3 {
        assert_eq!(program.get(stream).unwrap(), b"");
        assert_eq!(program.write(stream, b"x").now(), Err(RESET));
    }
}

#[test]
fn close_sends_everything() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let bytes = text(10, 65_535);
    assert_eq!(program.write(stream, &bytes).one(), Ok(65_535));
    assert_eq!(program.close(stream), Ok([0; 4]));
    assert_eq!(program.ask(READ, [stream, 1, 0, 0]), Err(NOT_FOUND));
    world.run();
    let peer = world.peer(flow);
    assert_eq!(peer.got, bytes);
    assert!(peer.has_end && !peer.was_reset);
}

#[test]
fn a_program_that_ends_sends_everything() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let bytes = text(11, 50_000);
    assert_eq!(program.write(stream, &bytes).one(), Ok(50_000));
    program.end();
    world.run();
    let peer = world.peer(flow);
    assert_eq!(peer.got, bytes);
    assert!(peer.has_end && !peer.was_reset);
}

#[test]
fn close_with_bytes_that_nobody_has_read() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    world.sends(flow, b"unread");
    program.close(stream).unwrap();
    assert!(world.peer(flow).was_reset);
    // Some of them were read.
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    world.sends(flow, b"unread");
    program.bytes(&program.read(stream, 5)).unwrap();
    program.close(stream).unwrap();
    assert!(world.peer(flow).was_reset);
    // All were, but more come.
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    world.sends(flow, b"read");
    assert_eq!(program.get(stream).unwrap(), b"read");
    program.close(stream).unwrap();
    assert!(!world.peer(flow).was_reset && world.peer(flow).has_end);
    world.sends(flow, b"more");
    assert!(world.peer(flow).was_reset);
    // The end alone is no byte.
    let (stream, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    world.ends(flow);
    program.close(stream).unwrap();
    world.pass(1_000);
    let peer = world.peer(flow);
    assert!(!peer.was_reset && peer.has_end && peer.is_end_confirmed);
}

#[test]
fn a_program_that_ends_with_unread_bytes() {
    let world = World::new();
    let program = world.program(20);
    let (_, flow) = program.open(FRIEND, 80, OPEN_ENDED);
    world.sends(flow, b"unread");
    program.end();
    world.run();
    assert!(world.peer(flow).was_reset);
}

#[test]
fn nothing_gets_lost_when_packets_do() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    let bytes = text(12, 30_000);
    assert_eq!(program.write(stream, &bytes).one(), Ok(30_000));
    // Every second part gets lost at the first time.
    let mut is_lost = false;
    loop {
        world.run();
        let first = world.segments(flow);
        if first.is_empty() {
            break;
        }
        if is_lost {
            let mut again = Vec::new();
            for _ in 0..50 {
                world.pass(100);
                again.extend(world.segments(flow));
            }
            // The judge compares the bytes.
            assert!(!again.is_empty(), "it does not send again");
            assert_eq!(again[0].seq, first[0].seq);
        }
        is_lost = !is_lost;
        world.peer_sends(flow, |peer| peer.ack());
    }
    assert_eq!(world.peer(flow).got, bytes);
}

#[test]
fn it_waits_longer_each_time() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    program.put(stream, b"nobody answers");
    world.pass(59_000);
    let log = world.take_timed();
    let times: Vec<_> = log
        .iter()
        .filter(|(_, frame)| frame.tcp().is_some_and(|one| one.from == flow.0))
        .map(|(at, _)| *at)
        .collect();
    let steps: Vec<_> = times.windows(2).map(|two| two[1] - two[0]).collect();
    assert!(steps.len() >= 3, "{steps:?}");
    // RFC 6298, 5.5: twice as long, up to a limit of 60 seconds or more.
    for two in steps.windows(2) {
        assert!(two[1] >= two[0] * 19 / 10, "{steps:?}");
    }
}

#[test]
fn a_closed_window() {
    let world = World::new();
    let program = world.program(20);
    let narrow = Manner {
        room: 1_000,
        reads: false,
        ..ALIVE
    };
    let (stream, flow) = program.open(FRIEND, 80, narrow);
    let bytes = text(13, 10_000);
    assert_eq!(program.write(stream, &bytes).one(), Ok(10_000));
    // The judge checks that no more than a single byte goes beyond the window. The other side
    // answers, so nothing ends after 60 seconds.
    world.pass(600_000);
    assert_eq!(world.peer(flow).got, bytes[..1_000]);
    for step in 2..=10 {
        world.peer(flow).read();
        // The message about the new room gets lost.
        world.pass(120_000);
        assert_eq!(world.peer(flow).got, bytes[..1_000 * step], "step {step}");
    }
    assert_eq!(program.write(stream, b"x").one(), Ok(1));
}

#[test]
fn two_readers() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.set_creator(30, 20);
    program
        .ask(crate::world::ADMIT, [stream, 30, 0, 0])
        .unwrap();
    let child = world.program(30);
    let first = child.read(stream, 3);
    let second = program.read(stream, 3);
    assert!(first.waits() && second.waits());
    world.sends(flow, b"abcdefgh");
    let one = child.bytes(&first).unwrap();
    let two = program.bytes(&second).unwrap();
    assert_eq!([one, two].concat(), b"abcdef");
    assert_eq!(program.get(stream).unwrap(), b"gh");
    let requests = [child.read(stream, 3), program.read(stream, 3)];
    world.ends(flow);
    assert!(requests.iter().all(|one| one.one() == Ok(0)));
}

#[test]
fn a_new_request_ends_the_old_one() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let old = program.read(stream, 3);
    let new = program.read(stream, 3);
    assert_eq!(old.now(), Err(crate::world::GONE));
    world.sends(flow, b"abc");
    assert_eq!(program.bytes(&new).unwrap(), b"abc");
    let old = program.read(stream, 3);
    // Also if it fails.
    assert!(program.ask(0x11_0063, [0; 4]).is_err());
    assert_eq!(old.now(), Err(crate::world::GONE));
    world.sends(flow, b"def");
    assert_eq!(program.get(stream).unwrap(), b"def", "nothing is lost");
}

#[test]
fn sixty_four_streams() {
    let world = World::new();
    let program = world.program(20);
    // The connections have ended, so they do not count, but the program keeps the streams.
    for round in 0..64 {
        let (stream, flow) = program.open(FRIEND, 100 + round, ALIVE);
        world.ends(flow);
        program.finish(stream).unwrap();
    }
    assert_eq!(program.connect(FRIEND, 99).now(), Err(LIMIT));
}

#[test]
fn a_silent_side() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    world.peer_sends(flow, |peer| peer.data(b"early"));
    program.put(stream, b"hello?");
    world.pass(59_900);
    let read = program.ask(READ, [stream, 2, 0, 0]);
    assert_eq!(read, Ok([2, 0, 0, 0]));
    world.pass(200);
    after(&program, stream, b"rly", TIMED_OUT);
}

#[test]
fn a_confirmation_never_has_an_old_number() {
    // Both sides send the same again, because each confirmation has got lost. If the one of `net`
    // had a number that the other side has confirmed already, that side would drop it, and send its
    // bytes for ever (RFC 9293, 3.10.7.4: only a segment inside of the window counts).
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    let (stream, flow) = program.open(FRIEND, 80, ALIVE);
    for _ in 0..3 {
        program.put(stream, &text(2, 40_000));
    }
    world.peer(flow).manner = BY_HAND;
    let bytes = world.peer(flow).clone().data(b"abc");
    world.give(&bytes);
    program.put(stream, &text(3, 20_000));
    // The last bytes may wait until the others are confirmed.
    let sent = world.segments(flow);
    let last = sent.iter().rfind(|one| !one.data.is_empty()).unwrap();
    let next = last.seq + u32::try_from(last.data.len()).unwrap();
    // It goes back to the first byte that nobody has confirmed.
    world.pass(2_000);
    let Body::Ip(ip) = &bytes.body else {
        panic!("not IP");
    };
    let mut again = ip.tcp().unwrap();
    assert!(next > again.ack + 10_000);
    again.ack = next;
    world.take();
    let frame = world.peer(flow).pack(&again);
    world.give(&frame);
    let segments = world.segments(flow);
    let answer = segments.iter().find(|one| one.data.is_empty());
    assert_eq!(answer.expect("no confirmation").seq, next);
}

#[test]
fn the_end_needs_room_too() {
    // The end takes a number like a byte, and the window counts numbers (RFC 9293, 3.3.1 and 3.4).
    // A computer that takes only what fits cuts the end off (3.10.7.4), and gets it once more a
    // second later.
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    let small = Manner {
        room: 500,
        ..BY_HAND
    };
    let (stream, flow) = program.open(FRIEND, 80, small);
    program.put(stream, &text(1, 1_000));
    program.finish(stream).unwrap();
    // The first 500 bytes have arrived, so there is room for the other 500, and for nothing else.
    let mut peer = world.peer(flow).clone();
    peer.got = text(1, 500);
    world.take();
    // The judge looks at the window.
    world.give(&peer.ack());
    let sent = world.segments(flow);
    assert_eq!(sent.iter().map(|one| one.data.len()).sum::<usize>(), 500);
    assert!(sent.iter().all(|one| !one.has(FIN)));
    peer.got = text(1, 1_000);
    world.give(&peer.ack());
    assert!(world.segments(flow).iter().any(|one| one.has(FIN)));
}

#[test]
fn a_write_that_waits_ends_with_the_connection() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    world.set_creator(30, 20);
    program
        .ask(crate::world::ADMIT, [stream, 30, 0, 0])
        .unwrap();
    let child = world.program(30);
    child.buffer();
    fill(&program, stream);
    // Another program ends it.
    let write = child.write(stream, b"x");
    assert!(write.waits());
    program.finish(stream).unwrap();
    assert_eq!(write.now(), Err(NOT_ALLOWED));
    let read = child.read(stream, 10);
    assert!(read.waits(), "the other direction goes on");
    world.sends(flow, b"back");
    assert_eq!(child.bytes(&read).unwrap(), b"back");
    // The network goes away.
    let (stream, _) = by_hand(&program);
    fill(&program, stream);
    let write = program.write(stream, b"x");
    assert!(write.waits());
    world.card_gone();
    assert_eq!(write.now(), Err(NO_NETWORK));
}

#[test]
fn bytes_with_an_old_confirmation_count() {
    // Packets can pass each other. "If the ACK is a duplicate (SEG.ACK =< SND.UNA), it can be
    // ignored", and then the bytes of the segment follow (RFC 9293, 3.10.7.4).
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = by_hand(&program);
    let slow = world.peer(flow).data(b"slow");
    program.put(stream, b"question");
    let mut peer = world.peer(flow).clone();
    peer.got = b"question".to_vec();
    world.give(&peer.ack());
    world.give(&slow);
    let read = program.read(stream, 10);
    assert!(!read.waits(), "it drops the bytes");
    assert_eq!(program.bytes(&read).unwrap(), b"slow");
}

#[test]
fn bytes_sent_again_early_need_room_too() {
    // Three equal confirmations ask for the segment that got lost (RFC 5681, 3.2). It must still
    // end before the end of the window (RFC 9293, 3.3.1), also if there are more bytes by now.
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    let small = Manner {
        room: 500,
        ..BY_HAND
    };
    let (stream, flow) = program.open(FRIEND, 80, small);
    let mut peer = world.peer(flow).clone();
    program.put(stream, &text(1, 1_000));
    peer.got.clear();
    world.take();
    // The judge looks at the window.
    for _ in 0..4 {
        world.give(&peer.ack());
    }
    let sent = world.segments(flow);
    assert!(sent.iter().any(|one| one.data == text(1, 500)));
}
