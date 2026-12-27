//! Connections from outside.

use std::net::Ipv4Addr;

use crate::lan::{ALIVE, BY_HAND, FAR, FRIEND, OWN, Peer, STRANGER, text, to_net};
use crate::wire::{ACK, FIN, Frame, PSH, RST, SYN, TCP};
use crate::world::{NOT_FOUND, RESET, STOP, World, wrong};

/// Sends only the first segment of a connection. Returns the other side if `net` takes it, and
/// `None` if it refuses.
pub fn begin(world: &World, from: (Ipv4Addr, u16), to: u16) -> Option<Peer> {
    let mut peer = Peer::new(from.0, from.1, to, BY_HAND, 0xffff_fffe);
    peer.to = world.lan().offer.place.own;
    world.take();
    let mut answers = Vec::new();
    for _ in 0..4 {
        world.give(&peer.syn());
        answers = world.segments(peer.flow());
        if !answers.is_empty() {
            break;
        }
        // `net` has to ask for the card first, and packets can get lost. So everybody asks again.
        world.pass(500);
    }
    assert_eq!(answers.len(), 1, "one answer: {answers:?}");
    if answers[0].has(RST) {
        return None;
    }
    assert_eq!(answers[0].flags, SYN | ACK);
    peer.meets(&answers[0]);
    Some(peer)
}

/// Sends the third segment. Returns whether the connection is open now.
pub fn completes(world: &World, peer: &Peer) -> bool {
    world.take();
    world.give(&peer.ack());
    !world.segments(peer.flow()).iter().any(|one| one.has(RST))
}

#[test]
fn it_waits_for_somebody() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let request = program.accept(listener);
    world.pass(1_000_000);
    assert!(request.waits());
    let flow = world.call_in((FAR, 4_000), 80, ALIVE);
    let [stream, address, port, 0] = request.now().unwrap() else {
        panic!("a word that is not used");
    };
    assert_eq!((address, port), (u64::from(u32::from(FAR)), 4_000));
    assert_eq!(program.flow(stream), flow);
    let bytes = text(1, 40_000);
    program.put(stream, &bytes);
    assert_eq!(world.peer(flow).got, bytes);
    world.sends(flow, &bytes);
    assert_eq!(program.get_all(stream), bytes);
    assert!(program.accept(listener).waits());
}

#[test]
fn the_oldest_comes_first() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    // The ports and addresses are in another order than the times.
    let callers = [(STRANGER, 900), (FAR, 80), (FRIEND, 65_535), (STRANGER, 1)];
    let flows: Vec<_> = callers
        .iter()
        .enumerate()
        .map(|(index, caller)| {
            let flow = world.call_in(*caller, 80, ALIVE);
            world.sends(flow, &[u8::try_from(index).unwrap()]);
            world.pass(10);
            flow
        })
        .collect();
    // One has ended, and one was broken off.
    world.ends(flows[1]);
    world.peer_sends(flows[2], Peer::rst);
    for (index, flow) in (0..).zip(&flows) {
        let (stream, found) = program.accepted(listener);
        assert_eq!(found, *flow);
        assert_eq!(program.get(stream), Ok(vec![index]));
        match index {
            1 => assert_eq!(program.get(stream), Ok(Vec::new())),
            2 => assert_eq!(program.get(stream), Err(RESET)),
            _ => assert!(program.has_nothing(stream)),
        }
    }
    assert!(program.accept(listener).waits());
}

#[test]
fn bytes_before_somebody_takes_it() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let flow = world.call_in((FAR, 4_000), 80, ALIVE);
    let bytes = text(2, 90_000);
    world.sends(flow, &bytes);
    assert_eq!(world.peer(flow).confirmed, 65_535);
    let (stream, _) = program.accepted(listener);
    let mut all = Vec::new();
    while all.len() < bytes.len() {
        let read = program.read(stream, 65_536);
        world.pass(10_000);
        all.extend(program.bytes(&read).unwrap());
    }
    assert_eq!(all, bytes);
}

#[test]
fn a_half_open_one_is_nobody() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let mut peer = begin(&world, (STRANGER, 5), 80).unwrap();
    let request = program.accept(listener);
    assert!(request.waits());
    // The same question again brings the same answer, if any. The judge checks it.
    world.give(&peer.syn_again());
    assert!(world.segments(peer.flow()).len() <= 1);
    // An answer to something that `net` has not sent (RFC 9293, 3.10.7.4).
    for change in [1, u32::MAX, 5, 1 << 30] {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.ack = segment.ack.wrapping_add(change);
        world.give(&peer.pack(&segment));
        assert!(request.waits(), "{change}");
        world.take();
    }
    // The third segment can carry bytes already.
    let third = peer.data(b"hello");
    world.give(&third);
    let [stream, ..] = request.now().unwrap();
    assert_eq!(program.get(stream).unwrap(), b"hello");
}

#[test]
fn a_refusal_names_what_it_refuses() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    let peer = begin(&world, (STRANGER, 5), 80).unwrap();
    // RFC 9293, 3.10.7.4: the number of the refusal is the one that was confirmed wrongly.
    for change in [u32::MAX, 1 << 31] {
        let mut segment = peer.segment(0, ACK, &[]);
        segment.ack = segment.ack.wrapping_add(change);
        world.give(&peer.pack(&segment));
        let answers = world.segments(peer.flow());
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].seq, segment.ack, "after {change}");
    }
}

#[test]
fn a_lost_answer_comes_again() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    let peer = begin(&world, (STRANGER, 5), 80).unwrap();
    world.pass(4_900);
    let again = world.segments(peer.flow());
    assert!(!again.is_empty());
    assert!(again.iter().all(|one| one.flags == SYN | ACK));
    assert!(completes(&world, &peer));
}

#[test]
fn somebody_who_breaks_it_off_at_once() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    for port in 1..30 {
        let mut peer = begin(&world, (STRANGER, port), 80).expect("it still counts");
        world.give(&peer.rst());
    }
    assert!(program.accept(listener).waits());
    let peer = begin(&world, (STRANGER, 80), 80).unwrap();
    assert!(completes(&world, &peer));
}

#[test]
fn segments_that_begin_nothing() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    world.give(&crate::lan::echo(STRANGER, OWN, [0; 4], b""));
    let peer = Peer::new(STRANGER, 5, 80, BY_HAND, 100);
    // `strangers` has a test of its own for refusals of segments without an ACK.
    for flags in [
        ACK,
        FIN | ACK,
        RST,
        RST | ACK,
        SYN | ACK,
        SYN | RST,
        PSH | ACK,
        0x3f,
    ] {
        let mut segment = peer.segment(0, flags, &[]);
        segment.ack = 7;
        world.give(&peer.pack(&segment));
        let answers = world.segments(peer.flow());
        // The judge checks the numbers of a refusal.
        assert!(answers.iter().all(|one| one.has(RST)), "{flags:x}");
        assert!(answers.len() <= 1);
        // RFC 9293, 3.10.7.2: whatever has an ACK and no RST gets a refusal.
        if flags & (ACK | RST) == ACK {
            assert_eq!(answers.len(), 1, "{flags:x}");
        }
        if flags & RST != 0 {
            assert_eq!(answers.len(), 0, "{flags:x}");
        }
    }
    assert!(program.accept(listener).waits());
}

#[test]
fn impossible_callers() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let senders = [
        OWN,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(10, 0, 2, 255),
    ];
    for sender in senders {
        for port in [80, 5] {
            let peer = Peer::new(sender, port, 80, BY_HAND, 100);
            let mut frame = peer.syn();
            frame.from = [2, 0, 0, 0, 0, 9];
            world.give(&frame);
            world.pass(100);
            // The judge fails on any packet to such an address.
            assert_eq!(world.take(), Vec::new(), "{sender}");
        }
    }
    // Port 0 is no port.
    let peer = Peer::new(STRANGER, 5, 80, BY_HAND, 100);
    let mut segment = peer.segment(0, SYN, &[]);
    segment.from = 0;
    world.give(&to_net(STRANGER, OWN, TCP, segment.bytes(STRANGER, OWN)));
    assert!(program.accept(listener).waits());
    let peer = begin(&world, (STRANGER, 5), 80).unwrap();
    assert!(completes(&world, &peer));
}

#[test]
fn stop_listening() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let taken = world.call_in((STRANGER, 1), 80, ALIVE);
    let (stream, _) = program.accepted(listener);
    let open = world.call_in((STRANGER, 2), 80, ALIVE);
    let half = begin(&world, (STRANGER, 3), 80).unwrap();
    assert_eq!(program.ask(STOP, [listener, 0, 0, 0]), Ok([0; 4]));
    world.run();
    assert!(world.peer(open).was_reset);
    assert!(!completes(&world, &half));
    assert!(!world.peer(taken).was_reset);
    program.put(stream, b"still there");
    assert_eq!(world.peer(taken).got, b"still there");
    assert!(begin(&world, (STRANGER, 4), 80).is_none());
    assert_eq!(program.accept(listener).now(), Err(NOT_FOUND));
    // The port is free at once.
    let other = world.program(21);
    let listener = other.listen(80).unwrap();
    world.call_in((STRANGER, 5), 80, ALIVE);
    other.accepted(listener);
}

#[test]
fn a_program_that_ends() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    let open = world.call_in((STRANGER, 2), 80, ALIVE);
    program.end();
    world.run();
    assert!(world.peer(open).was_reset);
    assert!(begin(&world, (STRANGER, 4), 80).is_none());
}

#[test]
fn a_new_request_while_it_waits() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let request = program.accept(listener);
    assert_eq!(program.ask(STOP, [listener, 0, 0, 0]), Ok([0; 4]));
    assert_eq!(request.now(), Err(crate::world::GONE));
    let listener = program.listen(80).unwrap();
    let request = program.accept(listener);
    program.ask(0x11_0000, [0; 4]).unwrap();
    assert_eq!(request.now(), Err(crate::world::GONE));
    // Nobody has taken this one.
    let flow = world.call_in((STRANGER, 2), 80, ALIVE);
    assert_eq!(program.accepted(listener).1, flow);
}

#[test]
fn a_listener_outlasts_the_network() {
    let world = World::without_card();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    world.start_driver(1_514);
    world.run();
    let flow = world.call_in((STRANGER, 2), 80, ALIVE);
    assert_eq!(program.accepted(listener).1, flow);
    let untaken = world.call_in((STRANGER, 3), 80, ALIVE);
    world.sends(untaken, b"early");
    let words = [crate::world::mac_word(crate::lan::CARD), 1, 1_514, 0];
    let driver = world.program(crate::world::DRIVER);
    world.card_gone();
    world.lan().offer.place.own = Ipv4Addr::new(10, 0, 2, 50);
    assert_eq!(driver.ask(crate::world::ARRIVED, words).unwrap()[0], 1);
    world.pass(1_000);
    assert_eq!(world.state()[0], 3);
    // The connection that waited has ended, and still counts as one that somebody can take.
    let request = program.accept(listener);
    let was_there = !request.waits();
    if was_there {
        let [stream, ..] = request.now().unwrap();
        assert_eq!(program.get(stream).unwrap(), b"early");
        assert_eq!(program.get(stream), Err(crate::world::NO_NETWORK));
    }
    world.lan().peers.clear();
    let flow = world.call_in((STRANGER, 4), 80, ALIVE);
    assert_eq!(world.lan().offer.place.own, Ipv4Addr::new(10, 0, 2, 50));
    world.sends(flow, b"new");
    let stream = if was_there {
        program.accepted(listener).0
    } else {
        request.now().unwrap()[0]
    };
    assert_eq!(program.get(stream).unwrap(), b"new");
}

#[test]
fn the_same_caller_again() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    for round in 0..40_u8 {
        // The same address and port each time, while `net` still remembers the last one.
        let flow = world.call_in((STRANGER, 7), 80, ALIVE);
        let (stream, _) = program.accepted(listener);
        world.sends(flow, &[round]);
        assert_eq!(program.get(stream).unwrap(), [round]);
        world.ends(flow);
        assert_eq!(program.get(stream).unwrap(), b"");
        program.close(stream).unwrap();
        assert!(world.peer(flow).has_end);
        world.pass(10);
    }
}

#[test]
fn a_port_with_a_strange_number() {
    let world = World::new();
    let program = world.program(20);
    assert_eq!(program.ask(crate::world::LISTEN, [0; 4]), Err(wrong(1)));
    for port in [1, 68, 49_152, 65_535] {
        let listener = program.listen(port).unwrap();
        world.call_in((STRANGER, 9), port, ALIVE);
        let (stream, _) = program.accepted(listener);
        program.close(stream).unwrap();
        program.ask(STOP, [listener, 0, 0, 0]).unwrap();
    }
}

#[test]
fn a_syn_to_everybody() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let everybody = Ipv4Addr::new(10, 0, 2, 255);
    for to in [everybody, Ipv4Addr::BROADCAST, Ipv4Addr::new(224, 0, 0, 1)] {
        for port in [80, 81] {
            let mut peer = Peer::new(STRANGER, 5, port, BY_HAND, 100);
            peer.to = to;
            let mut frame = peer.syn();
            frame.to = crate::wire::EVERYBODY;
            world.give(&frame);
            frame.to = crate::lan::CARD;
            world.give(&frame);
        }
    }
    // The address is right, but Ethernet carries it to all.
    let mut frame = Peer::new(STRANGER, 5, 80, BY_HAND, 100).syn();
    frame.to = crate::wire::EVERYBODY;
    world.give(&frame);
    world.pass(1_000);
    let answers = world.take();
    let answers: Vec<_> = answers.iter().filter(|one| one.ip().is_some()).collect();
    assert_eq!(answers, Vec::<&Frame>::new());
    assert!(program.accept(listener).waits());
}
