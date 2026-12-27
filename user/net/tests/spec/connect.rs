//! How a connection opens, or does not.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use crate::judge::FIRST_PORT;
use crate::lan::{ALIVE, BY_HAND, FAR, FRIEND, Manner, OWN, STRANGER, text, to_net};
use crate::wire::{ACK, Frame, RST, SYN, Segment, TCP};
use crate::world::{GONE, LIMIT, REFUSED, Request, TIMED_OUT, World};

/// Returns the first segment of a connection that nobody answers.
fn syn(world: &World) -> Segment {
    let frames = world.take();
    let syn = frames.iter().filter_map(Frame::tcp).next();
    let syn = syn.expect("it sends nothing");
    assert_eq!(syn.flags, SYN);
    syn
}

/// Answers a segment of `net` with these flags and numbers.
fn answer(world: &World, from: Ipv4Addr, to: &Segment, flags: u8, seq: u32, ack: u32) {
    let segment = Segment {
        from: to.to,
        to: to.from,
        seq,
        ack,
        flags,
        window: 5_000,
        options: Vec::new(),
        data: Vec::new(),
    };
    world.give(&to_net(from, OWN, TCP, segment.bytes(from, OWN)));
}

#[test]
fn it_opens_when_the_other_side_answers() {
    let world = World::new();
    let program = world.program(20);
    for (host, port) in [(FRIEND, 1), (FAR, 65_535)] {
        let request = program.connect(host, port);
        world.pass(500);
        assert!(request.waits());
        let first = syn(&world);
        answer(
            &world,
            host,
            &first,
            SYN | ACK,
            0xffff_ffff,
            first.seq.wrapping_add(1),
        );
        let stream = request.one().unwrap();
        assert_eq!(program.flow(stream), (first.from, host, port));
        let last = world.take().pop().unwrap().tcp().unwrap();
        assert_eq!((last.flags, last.ack, last.data.len()), (ACK, 0, 0));
    }
}

#[test]
fn the_other_side_refuses() {
    let world = World::new();
    world.lan().closed.insert((FRIEND, 80));
    let program = world.program(20);
    for _ in 0..40 {
        // It does not count afterwards.
        let request = program.connect(FRIEND, 80);
        world.run();
        assert_eq!(request.now(), Err(REFUSED));
    }
}

#[test]
fn a_forged_refusal() {
    let world = World::new();
    let program = world.program(20);
    let request = program.connect(FRIEND, 80);
    world.run();
    let first = syn(&world);
    let right = first.seq.wrapping_add(1);
    // Whoever does not see the first number cannot refuse (RFC 9293, 3.10.7.3).
    for (flags, ack) in [
        (RST | ACK, first.seq),
        (RST | ACK, right.wrapping_add(1)),
        (RST | ACK, 0),
        (RST, right),
        (RST, 0),
    ] {
        answer(&world, FRIEND, &first, flags, 0, ack);
        assert!(request.waits(), "{flags} {ack}");
    }
    answer(&world, STRANGER, &first, RST | ACK, 0, right);
    assert!(request.waits(), "from another computer");
    world.take();
    // An answer to a SYN that nobody has sent.
    for ack in [first.seq, right.wrapping_add(1), 0] {
        answer(&world, FRIEND, &first, SYN | ACK, 900, ack);
        assert!(request.waits(), "{ack}");
        let resets = world.take();
        let resets: Vec<_> = resets.iter().filter_map(Frame::tcp).collect();
        assert!(
            resets
                .iter()
                .all(|one| one.has(RST) && one.seq == ack || one.flags == SYN)
        );
    }
    answer(&world, FRIEND, &first, SYN | ACK, 900, right);
    assert!(request.one().is_ok());
}

#[test]
fn nobody_answers() {
    for is_absent in [false, true] {
        let world = World::new();
        if is_absent {
            world.lan().absent.insert(FRIEND);
        }
        let program = world.program(20);
        let request = program.connect(FRIEND, 80);
        world.pass(29_990);
        assert!(request.waits());
        world.pass(20);
        assert_eq!(request.now(), Err(TIMED_OUT));
        let frames = world.take();
        let count = frames.iter().filter_map(Frame::tcp).count();
        if is_absent {
            assert_eq!(count, 0);
        } else {
            // Packets can be lost, so once is not enough. The judge has compared them.
            assert!((3..=40).contains(&count), "{count}");
        }
        world.pass(60_000);
        assert!(world.take().iter().all(|frame| frame.arp().is_some()));
    }
}

#[test]
fn an_answer_that_comes_too_late() {
    let world = World::new();
    let program = world.program(20);
    let request = program.connect(FRIEND, 80);
    world.run();
    let first = syn(&world);
    world.pass(30_100);
    assert_eq!(request.now(), Err(TIMED_OUT));
    world.take();
    answer(
        &world,
        FRIEND,
        &first,
        SYN | ACK,
        7,
        first.seq.wrapping_add(1),
    );
    let frames = world.take();
    assert!(frames.iter().filter_map(Frame::tcp).all(|one| one.has(RST)));
    // The page says that `net` refuses at every port where nobody listens.
    assert_eq!(frames.len(), 1);
}

#[test]
fn a_program_that_gives_up() {
    let world = World::new();
    let program = world.program(20);
    let mut last: Option<Request> = None;
    for round in 0..40 {
        let request = program.connect(FRIEND, 80);
        assert!(request.waits(), "round {round}: {:?}", request.answer());
        world.run();
        if let Some(last) = last.replace(request) {
            assert_eq!(last.now(), Err(GONE));
        }
    }
    let first = syn(&world);
    world.take();
    // Nobody has the stream, so the other side must hear that it is not wanted.
    answer(
        &world,
        FRIEND,
        &first,
        SYN | ACK,
        7,
        first.seq.wrapping_add(1),
    );
    let answers = world.take();
    assert_eq!(answers.len(), 1);
    assert!(answers[0].tcp().unwrap().has(RST));
}

#[test]
fn nobody_can_guess_the_next_number() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let before = world.draws.get();
    for round in 0..150 {
        let stream = if round % 2 == 0 {
            program.open(FRIEND, 80, ALIVE).0
        } else {
            world.call_in((STRANGER, 2_000 + round), 80, ALIVE);
            program.accepted(listener).0
        };
        assert!(program.close(stream).is_ok());
        world.pass(100);
    }
    assert!(world.draws.get() - before >= 150, "each time a new number");
    let judge = world.judge();
    let firsts = &judge.firsts;
    assert_eq!(firsts.len(), 150);
    assert_eq!(firsts.iter().collect::<BTreeSet<_>>().len(), 150);
    // Any two neighbours are far apart, and in both directions.
    let steps: Vec<_> = firsts
        .windows(2)
        .map(|two| two[1].wrapping_sub(two[0]).cast_signed())
        .collect();
    let near = steps.iter().filter(|step| step.unsigned_abs() < 1 << 25);
    assert!(near.count() < 10);
    let up = steps.iter().filter(|step| **step > 0).count();
    assert!((40..110).contains(&up), "{up} of 149 go up");
    // All bits change.
    for bit in 0..32 {
        let ones = firsts.iter().filter(|first| *first >> bit & 1 == 1).count();
        assert!((40..110).contains(&ones), "bit {bit}");
    }
    let ports = &judge.ports;
    let up = ports.windows(2).filter(|two| two[0] < two[1]).count();
    assert!((20..54).contains(&up), "{up} of 74 go up");
    let near = ports.windows(2).filter(|two| two[0].abs_diff(two[1]) < 16);
    assert!(near.count() < 6);
    assert!(ports.iter().min().unwrap() - FIRST_PORT < 2_000);
    assert!(*ports.iter().max().unwrap() > 63_000);
}

/// Two servers with the same numbers from `random` up to some point must not go on alike when
/// the numbers differ after it. Otherwise the later ones follow from the earlier ones.
#[test]
fn numbers_come_from_random_each_time() {
    let run = |seed: Option<u64>| {
        let world = World::new();
        let program = world.program(20);
        for _ in 0..5 {
            program.opened();
        }
        if let Some(seed) = seed {
            world.end_random();
            world.start_random(seed);
        }
        let listener = program.listen(80).unwrap();
        for port in 0..4 {
            program.opened();
            world.call_in((STRANGER, 5_000 + port), 80, ALIVE);
        }
        assert!(program.accept(listener).now().is_ok());
        let judge = world.judge();
        (judge.firsts.clone(), judge.ports.clone())
    };
    let (first, second, third) = (run(None), run(Some(8)), run(Some(9)));
    assert_eq!(second.0[..5], first.0[..5]);
    for index in 5..13 {
        assert_ne!(second.0[index], third.0[index], "first number {index}");
        assert_ne!(second.0[index], first.0[index], "first number {index}");
    }
    assert_ne!(second.1[5..], third.1[5..]);
    assert_ne!(second.1[5..], first.1[5..]);
}

#[test]
fn what_the_other_side_can_take() {
    for most in [
        None,
        Some(48),
        Some(100),
        Some(536),
        Some(1_460),
        Some(9_000),
        Some(65_535),
    ] {
        for scale in [None, Some(0), Some(3), Some(14)] {
            let world = World::new();
            let program = world.program(20);
            let manner = Manner {
                most,
                scale,
                room: 200_000,
                ..ALIVE
            };
            let (stream, flow) = program.open(FRIEND, 80, manner);
            let bytes = text(1, 3_000);
            program.put(stream, &bytes);
            assert_eq!(world.peer(flow).got, bytes, "{most:?} {scale:?}");
            let back = text(2, 100_000);
            world.sends(flow, &back);
            assert_eq!(program.get_all(stream), back);
        }
    }
}

#[test]
fn a_computer_that_takes_nothing() {
    // RFC 9293 names no smallest size. `run` notices if `net` sends without end.
    let world = World::new();
    world.lan().servers.insert(
        (FRIEND, 80),
        Manner {
            most: Some(0),
            ..BY_HAND
        },
    );
    let program = world.program(20);
    let request = program.connect(FRIEND, 80);
    world.run();
    // The judge would take a single byte for too much.
    if let Some(Ok([stream, ..])) = request.answer() {
        let other = world.program(21);
        assert!(other.opened().0 > 0);
        assert!(program.close(stream).is_ok());
    }
}

#[test]
fn options_that_make_no_sense() {
    let options: [&[u8]; 8] = [
        &[2, 0, 0, 0],
        &[2, 1, 0, 0],
        &[2, 5, 1, 1],
        &[2, 40, 1, 1],
        &[3, 3, 200, 0],
        &[1, 1, 1, 2],
        &[99, 0, 99, 0],
        &[0, 2, 4, 0],
    ];
    for options in options {
        let world = World::new();
        let program = world.program(20);
        let request = program.connect(FRIEND, 80);
        world.run();
        let first = syn(&world);
        let mut segment = Segment {
            from: 80,
            to: first.from,
            seq: 5,
            ack: first.seq.wrapping_add(1),
            flags: SYN | ACK,
            window: 1_000,
            options: options.to_vec(),
            data: Vec::new(),
        };
        // It may drop this one, but not the right one.
        world.give(&to_net(FRIEND, OWN, TCP, segment.bytes(FRIEND, OWN)));
        segment.options.clear();
        world.give(&to_net(FRIEND, OWN, TCP, segment.bytes(FRIEND, OWN)));
        assert!(request.one().is_ok(), "{options:?}");
    }
}

#[test]
fn thirty_two_with_ports_of_their_own() {
    let world = World::new();
    let programs = [world.program(20), world.program(21)];
    for program in &programs {
        for port in 0..16 {
            program.open(FRIEND, 100 + port, ALIVE);
        }
        assert_eq!(program.connect(FRIEND, 99).now(), Err(LIMIT));
    }
    let ports: BTreeSet<_> = world.judge().ports.iter().copied().collect();
    assert_eq!(ports.len(), 32);
}

#[test]
fn a_computer_that_takes_very_small_packets() {
    for (most, right) in [(1, 48), (47, 48), (48, 48), (49, 49)] {
        let world = World::new();
        let program = world.program(20);
        let manner = Manner {
            most: Some(most),
            ..ALIVE
        };
        let (stream, flow) = program.open(FRIEND, 80, manner);
        world.take();
        let bytes = text(1, 1_000);
        program.put(stream, &bytes);
        assert_eq!(world.peer(flow).got, bytes);
        let sent = world.segments(flow);
        let largest = sent.iter().map(|one| one.data.len()).max();
        assert_eq!(largest, Some(right), "it takes {most}");
    }
}
