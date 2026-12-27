//! The table of limits, with the last thing that works and the first one that does not.

use crate::judge::Flow;
use crate::lan::{ALIVE, BY_HAND, FAR, FRIEND, Peer, STRANGER, text};
use crate::listening::{begin, completes};
use crate::world::{
    ACCEPT, BUFFER, CARD_INFO, CONNECT, LIMIT, PING, Program, READ, REFUSED, Request, STATE, STOP,
    World, word,
};

/// Opens so many connections, and returns their streams.
fn open_many(program: &Program<'_>, count: u16) -> Vec<(u64, Flow)> {
    (0..count)
        .map(|port| program.open(FRIEND, 1_000 + port, ALIVE))
        .collect()
}

/// Asks for a connection that must fail because of the limits.
fn is_full(program: &Program<'_>) -> bool {
    let request = program.connect(FRIEND, 9);
    if request.answer() == Some(Err(LIMIT)) {
        program.world.judge().connects.pop();
        return true;
    }
    assert!(request.waits(), "{:?}", request.answer());
    // Another request ends it.
    program.ask(STATE, [0; 4]).unwrap();
    program.world.run();
    false
}

#[test]
fn thirty_two_clients() {
    let world = World::without_card();
    let programs: Vec<_> = (100..132).map(|number| world.program(number)).collect();
    for program in &programs {
        program.buffer();
    }
    let more = world.program(200);
    // "The driver of a card does not count", also if it comes last.
    world.start_driver(1_514);
    world.run();
    assert_eq!(programs[0].ask(STATE, [0; 4]).unwrap()[0], 3);
    for label in [BUFFER, 0x11_0000, 0x5_0000, STATE, CARD_INFO] {
        assert_eq!(more.ask(label, [0; 4]), Err(LIMIT), "{label:x}");
    }
    assert_eq!(more.connect(FRIEND, 80).now(), Err(LIMIT));
    // The others go on.
    for program in &programs {
        assert!(program.ask(STATE, [0; 4]).is_ok());
        assert_eq!(program.ask(0x11_0000, [0; 4]), Ok([17, 1, 0, 0]));
    }
    programs[7].end();
    more.buffer();
    assert_eq!(world.program(201).ask(STATE, [0; 4]), Err(LIMIT));
}

#[test]
fn sixteen_connections_of_one_program() {
    let world = World::new();
    let program = world.program(20);
    let mut all = open_many(&program, 15);
    // One that is not open yet counts too.
    let other = world.program(21);
    let waiting = other.connect(FAR, 9);
    assert!(!is_full(&program));
    all.push(program.open(FRIEND, 2_000, ALIVE));
    assert!(is_full(&program));
    assert!(!is_full(&world.program(22)));
    // The limit counts before the own address, which nobody knows without a network.
    let own = [word(crate::lan::OWN), 80, 0, 0];
    assert_eq!(program.ask(CONNECT, own), Err(LIMIT));
    // Closed by one side alone.
    let (stream, flow) = all[3];
    world.peer(flow).manner.ends_too = false;
    program.finish(stream).unwrap();
    assert!(is_full(&program));
    world.ends(flow);
    assert!(!is_full(&program), "both have ended it");
    // Closed by the other side first.
    let (stream, flow) = all[4];
    program.open(FRIEND, 2_001, ALIVE);
    assert!(is_full(&program));
    world.ends(flow);
    assert!(is_full(&program));
    program.close(stream).unwrap();
    assert!(!is_full(&program));
    assert!(waiting.waits());
}

#[test]
fn a_connection_whose_last_bytes_are_on_the_way() {
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    open_many(&program, 15);
    let (stream, flow) = program.open(FRIEND, 2_000, BY_HAND);
    program.write(stream, b"last").one().unwrap();
    program.close(stream).unwrap();
    assert!(is_full(&program));
    world.peer_sends(flow, |peer| peer.ack());
    assert!(is_full(&program), "the other side has not ended it");
    world.peer_sends(flow, Peer::fin);
    assert!(!is_full(&program));
}

#[test]
fn a_connection_that_was_broken_off() {
    let world = World::new();
    let program = world.program(20);
    let all = open_many(&program, 16);
    assert!(is_full(&program));
    world.peer_sends(all[0].1, Peer::rst);
    assert!(!is_full(&program));
    // Here `net` breaks it off.
    program.open(FRIEND, 2_000, ALIVE);
    assert!(is_full(&program));
    world.sends(all[1].1, b"unread");
    program.close(all[1].0).unwrap();
    assert!(!is_full(&program));
}

#[test]
fn thirty_two_connections_together() {
    let world = World::new();
    let programs = [world.program(20), world.program(21)];
    let first = open_many(&programs[0], 16);
    open_many(&programs[1], 16);
    let third = world.program(22);
    assert!(is_full(&third));
    let listener = third.listen(80).unwrap();
    assert!(
        begin(&world, (STRANGER, 5), 80).is_none(),
        "from outside too"
    );
    programs[0].close(first[0].0).unwrap();
    let flow = world.call_in((STRANGER, 6), 80, ALIVE);
    assert_eq!(third.accepted(listener).1, flow);
    assert!(is_full(&third));
    // All that a program had goes with it.
    programs[1].end();
    world.run();
    open_many(&third, 15);
    assert!(is_full(&third));
}

#[test]
fn the_memory_of_old_connections_makes_room() {
    let world = World::new();
    let programs = [world.program(20), world.program(21)];
    // `net` ends each of them first, so it has to remember it for 10 seconds.
    for _ in 0..6 {
        for program in &programs {
            let all = open_many(program, 16);
            for (stream, flow) in all {
                program.close(stream).unwrap();
                assert!(world.peer(flow).is_end_confirmed);
            }
        }
    }
    assert!(world.now() < 5_000_000);
    let listener = programs[0].listen(80).unwrap();
    for program in &programs {
        open_many(program, 15);
    }
    world.call_in((STRANGER, 6), 80, ALIVE);
    programs[0].accepted(listener);
}

#[test]
fn sixteen_connections_from_outside() {
    let world = World::new();
    let programs: Vec<_> = (20..23).map(|number| world.program(number)).collect();
    let listeners: Vec<_> = (0..3)
        .map(|index| programs[index].listen(80 + index as u16).unwrap())
        .collect();
    let mut callers = 1_000..;
    let mut call = |to: u16| {
        let flow = world
            .lan()
            .connect(world.now(), (STRANGER, callers.next().unwrap()), to, ALIVE);
        world.run();
        let is_refused = world.peer(flow).was_reset;
        (!is_refused).then_some(flow)
    };
    // 10 for the first and 6 for the second.
    let mut flows = Vec::new();
    for (index, count) in [(0, 10), (1, 6)] {
        for _ in 0..count {
            flows.push(call(80 + index as u16).unwrap());
            programs[index].accepted(listeners[index]);
        }
    }
    for port in 80..83 {
        assert_eq!(call(port), None, "port {port}");
    }
    // Connections to others still open.
    let (stream, _) = programs[2].open(FRIEND, 80, ALIVE);
    assert!(programs[2].close(stream).is_ok());
    world.peer_sends(flows[0], Peer::rst);
    assert!(call(82).is_some());
    assert_eq!(call(82), None);
}

#[test]
fn a_program_with_sixteen_gets_no_more_from_outside() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let all = open_many(&program, 14);
    for port in [1, 2] {
        let peer = begin(&world, (STRANGER, port), 80).unwrap();
        assert!(completes(&world, &peer));
    }
    assert!(begin(&world, (STRANGER, 3), 80).is_none());
    // Those that wait for an `accept` count for this program too.
    assert!(is_full(&program));
    program.accepted(listener);
    assert!(begin(&world, (STRANGER, 3), 80).is_none());
    program.close(all[0].0).unwrap();
    assert!(begin(&world, (STRANGER, 3), 80).is_some());
}

#[test]
fn four_wait_for_one_listener() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let other = program.listen(81).unwrap();
    let mut flows = Vec::new();
    for port in 1..5 {
        flows.push(world.call_in((STRANGER, port), 80, ALIVE));
    }
    assert!(begin(&world, (STRANGER, 5), 80).is_none());
    // Each listener has places of its own.
    let peer = begin(&world, (STRANGER, 5), 81).unwrap();
    assert!(completes(&world, &peer));
    // One that has ended still waits for somebody.
    world.sends(flows[0], b"bye");
    world.peer_sends(flows[0], Peer::rst);
    assert!(begin(&world, (STRANGER, 6), 80).is_none());
    assert_eq!(program.accepted(listener).1, flows[0]);
    assert!(begin(&world, (STRANGER, 6), 80).is_some());
    program.accepted(other);
}

#[test]
fn half_open_ones_make_room_at_a_listener() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    program.listen(81).unwrap();
    // The oldest of all belongs to the other listener, and does not count for this limit.
    let elsewhere = begin(&world, (STRANGER, 99), 81).unwrap();
    world.pass(10);
    let mut half: Vec<_> = (0..4)
        .map(|port| {
            world.pass(10);
            begin(&world, (STRANGER, 1 + port), 80).unwrap()
        })
        .collect();
    let fifth = begin(&world, (STRANGER, 5), 80).expect("the oldest makes room");
    assert!(
        !completes(&world, &half.remove(0)),
        "`net` has forgotten it"
    );
    for peer in half.iter().chain([&fifth, &elsewhere]) {
        assert!(completes(&world, peer), "{:?}", peer.flow());
    }
    // Now all are open, and nobody makes room.
    assert!(begin(&world, (STRANGER, 6), 80).is_none());
    program.accepted(listener);
    let sixth = begin(&world, (STRANGER, 6), 80).unwrap();
    let seventh = begin(&world, (STRANGER, 7), 80).unwrap();
    assert!(!completes(&world, &sixth));
    assert!(completes(&world, &seventh));
}

#[test]
fn half_open_ones_make_room_for_a_program() {
    let world = World::new();
    let [first, second] = [20, 21].map(|number| world.program(number));
    first.listen(80).unwrap();
    second.listen(81).unwrap();
    let elsewhere = begin(&world, (STRANGER, 99), 81).unwrap();
    world.pass(10);
    let all = open_many(&first, 15);
    let half = begin(&world, (STRANGER, 1), 80).unwrap();
    // The program has 16 now. The other half-open one does not count for it.
    let next = begin(&world, (STRANGER, 2), 80).unwrap();
    assert!(!completes(&world, &half));
    assert!(completes(&world, &next));
    assert!(begin(&world, (STRANGER, 3), 80).is_none());
    assert!(completes(&world, &elsewhere));
    drop(all);
}

#[test]
fn half_open_ones_make_room_for_connect() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    open_many(&program, 15);
    let half = begin(&world, (STRANGER, 1), 80).unwrap();
    // "If somebody wants to connect and a limit is reached": that is also a program.
    program.open(FRIEND, 2_000, ALIVE);
    assert!(!completes(&world, &half));
    assert!(is_full(&program));
}

#[test]
fn half_open_ones_make_room_among_all_from_outside() {
    let world = World::new();
    let programs = [world.program(20), world.program(21)];
    let ports = [80, 81, 82, 83];
    for (index, port) in ports.into_iter().enumerate() {
        programs[index / 2].listen(port).unwrap();
    }
    let mut half = Vec::new();
    for port in ports {
        for caller in 0..4 {
            world.pass(10);
            half.push(begin(&world, (STRANGER, port * 10 + caller), port).unwrap());
        }
    }
    // All places for connections from outside are taken now, but each new one gets one.
    for round in 0..40 {
        let port = ports[usize::from(round % 4)];
        let peer = begin(&world, (FAR, 5_000 + round), port).expect("nobody makes room");
        // Some of the first ones are still there, but not the oldest at this port.
        let mut peer = if round % 10 == 9 {
            assert!(completes(&world, &peer));
            peer
        } else {
            continue;
        };
        world.give(&peer.rst());
    }
    assert!(!completes(&world, &half[0]));
}

#[test]
fn thirty_programs_wait() {
    let world = World::new();
    // 32 connections of two programs. The other programs get one each, and the second owner keeps
    // one. The first owner is the 31st program.
    let owners = [world.program(20), world.program(21)];
    let spare = owners[0].open(FRIEND, 999, ALIVE);
    let mut programs = vec![(world.program(21), 0, spare.1)];
    for (owner, count) in owners.iter().zip([15, 14]) {
        for (stream, flow) in open_many(owner, count) {
            let child = world.program(100 + programs.len() as u64);
            world.set_creator(child.number, owner.number);
            let words = [stream, child.number, 0, 0];
            owner.ask(crate::world::ADMIT, words).unwrap();
            child.buffer();
            programs.push((child, stream, flow));
        }
    }
    let kept = owners[1].open(FRIEND, 998, ALIVE);
    (programs[0].1, programs[0].2) = kept;
    assert_eq!(programs.len(), 30);
    let requests: Vec<_> = programs[..29]
        .iter()
        .map(|(child, stream, _)| child.read(*stream, 10))
        .collect();
    assert!(requests.iter().all(Request::waits));
    let (last, stream, flow) = &programs[29];
    let thirtieth = last.read(*stream, 10);
    assert!(thirtieth.waits());
    // The 31st must not wait, whatever it asks.
    let owner = &owners[0];
    let own = owner.listen(80).unwrap();
    owner.buffer();
    assert_eq!(owner.ask(ACCEPT, [own, 0, 0, 0]), Err(LIMIT));
    assert_eq!(owner.connect(FRIEND, 1_000).now(), Err(LIMIT));
    world.judge().connects.clear();
    assert_eq!(owner.ask(PING, [word(FRIEND), 1, 100, 0]), Err(LIMIT));
    assert_eq!(owner.look_up("example.org").now(), Err(LIMIT));
    let (stream, own_flow) = spare;
    assert_eq!(owner.ask(READ, [stream, 1, 0, 0]), Err(LIMIT));
    // What needs no waiting works.
    assert!(owner.ask(STATE, [0; 4]).is_ok());
    assert_eq!(owner.write(stream, b"hello").one(), Ok(5));
    world.sends(own_flow, b"there");
    assert_eq!(owner.get(stream).unwrap(), b"there");
    // Each of the others still gets the right answer.
    world.sends(*flow, b"thirty");
    assert_eq!(last.bytes(&thirtieth).unwrap(), b"thirty");
    assert!(owner.read(stream, 1).waits(), "there is a place again");
    for (index, (request, (child, _, flow))) in (0..).zip(requests.iter().zip(&programs)) {
        assert!(request.waits());
        world.sends(*flow, &[index]);
        assert_eq!(child.bytes(request).unwrap(), [index]);
    }
}

/// Opens a connection over which 65,535 bytes come that nobody reads, and ends it.
fn full_and_ended(program: &Program<'_>, port: u16, by_reset: bool) -> u64 {
    ended_with(program, port, 65_535, by_reset)
}

/// Does the same with another number of bytes.
fn ended_with(program: &Program<'_>, port: u16, count: usize, by_reset: bool) -> u64 {
    let world = program.world;
    let (stream, flow) = program.open(FRIEND, port, ALIVE);
    world.sends(flow, &text(port.into(), count));
    assert_eq!(world.peer(flow).confirmed, count);
    if by_reset {
        world.peer_sends(flow, Peer::rst);
    } else {
        world.ends(flow);
        program.finish(stream).unwrap();
    }
    stream
}

#[test]
fn bytes_that_nobody_reads_after_the_end() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let mut streams = Vec::new();
    for index in 0..16 {
        assert!(!is_full(&program), "{index} times 65,535 bytes");
        streams.push(full_and_ended(&program, 3_000 + index, index % 2 == 0));
    }
    // That is 1,048,560 bytes.
    assert!(is_full(&program));
    assert!(begin(&world, (STRANGER, 1), 80).is_none());
    // Others are not affected.
    let other = world.program(21);
    assert!(!is_full(&other));
    // It reads them, and all are still there.
    assert_eq!(program.get_all(streams[1]).len(), 65_535);
    assert!(!is_full(&program));
    let peer = begin(&world, (STRANGER, 2), 80).unwrap();
    assert!(completes(&world, &peer));
    program.accepted(listener);
    streams.push(full_and_ended(&program, 4_000, false));
    assert!(is_full(&program));
    program.close(streams[5]).unwrap();
    assert!(!is_full(&program));
}

#[test]
fn only_what_is_unread_at_this_moment_counts() {
    let world = World::new();
    let program = world.program(20);
    for index in 0..15 {
        full_and_ended(&program, 3_000 + index, index % 2 == 0);
    }
    let last = ended_with(&program, 4_000, 65_534, false);
    // One byte is missing, so there can be one more connection, however much comes over it.
    assert!(!is_full(&program));
    let small = ended_with(&program, 4_001, 10, true);
    assert!(is_full(&program));
    assert_eq!(program.read(small, 9).one(), Ok(9));
    assert!(is_full(&program), "1,048,560 bytes");
    assert_eq!(program.read(last, 1).one(), Ok(1));
    assert!(!is_full(&program), "1,048,559 bytes");
}

#[test]
fn bytes_of_all_programs_that_nobody_reads() {
    let world = World::new();
    let programs = [world.program(20), world.program(21)];
    let third = world.program(22);
    third.listen(80).unwrap();
    for (index, program) in programs.iter().enumerate() {
        for port in 0..16 {
            assert!(!is_full(&third));
            full_and_ended(program, 3_000 + 100 * index as u16 + port, port % 2 == 0);
        }
    }
    // That is 2,097,120 bytes.
    assert!(is_full(&third));
    assert!(begin(&world, (STRANGER, 1), 80).is_none());
    programs[0].end();
    world.run();
    assert!(!is_full(&third));
    assert!(begin(&world, (STRANGER, 1), 80).is_some());
}

#[test]
fn accept_with_sixty_four_streams() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let mut streams = Vec::new();
    for port in 0..64 {
        let (stream, flow) = program.open(FRIEND, 100 + port, ALIVE);
        world.peer_sends(flow, Peer::rst);
        streams.push(stream);
    }
    // One more connection is allowed, but not one more stream.
    let flow = world.call_in((STRANGER, 5), 80, ALIVE);
    assert_eq!(program.accept(listener).now(), Err(LIMIT));
    assert_eq!(program.accept(listener + 1_000).now(), Err((3, 0)));
    program.close(streams[9]).unwrap();
    assert_eq!(program.accepted(listener).1, flow);
}

#[test]
fn a_refusal_does_not_stop_anything() {
    let world = World::new();
    world.lan().closed.insert((FRIEND, 9));
    let program = world.program(20);
    let all = open_many(&program, 15);
    for _ in 0..30 {
        let request = program.connect(FRIEND, 9);
        world.run();
        assert_eq!(request.now(), Err(REFUSED));
    }
    for (stream, flow) in all {
        program.put(stream, b"ok");
        assert_eq!(world.peer(flow).got, b"ok");
    }
    let listener = program.listen(80).unwrap();
    assert!(program.ask(STOP, [listener, 0, 0, 0]).is_ok());
}
