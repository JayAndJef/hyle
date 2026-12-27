//! `ping`.

use std::net::Ipv4Addr;

use crate::lan::{FAR, FRIEND, OWN, STRANGER, to_net};
use crate::wire::{Body, Frame, ICMP, Icmp};
use crate::world::{LIMIT, NO_NETWORK, NOT_ALLOWED, PING, Request, TIMED_OUT, World, word, wrong};

/// Starts `net`. Nobody answers to `ping` by himself.
fn silent() -> World {
    World::with(|lan| lan.has_echo = false)
}

/// Returns the questions that `net` has sent since the last look.
fn questions(world: &World) -> Vec<(Ipv4Addr, Icmp)> {
    let frames = world.take();
    let questions = frames.iter().filter_map(|frame| {
        let icmp = frame.icmp().filter(|icmp| icmp.kind == 8)?;
        Some((frame.ip().unwrap().to, icmp))
    });
    questions.collect()
}

fn answer(from: Ipv4Addr, question: &Icmp) -> Frame {
    let icmp = Icmp {
        kind: 0,
        ..question.clone()
    };
    to_net(from, OWN, ICMP, icmp.bytes())
}

#[test]
fn how_long_an_answer_takes() {
    let world = silent();
    let program = world.program(20);
    for (to, bytes, time) in [(FRIEND, 0, 1), (FAR, 548, 37), (FRIEND, 100, 999)] {
        let request = program.ping(to, bytes, 1_000);
        world.run();
        let asked = questions(&world);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1.data.len(), usize::from(bytes));
        world.pass(time);
        assert!(request.waits());
        world.give(&answer(to, &asked[0].1));
        let took = request.one().unwrap();
        assert!((1_000 * time..1_000 * time + 10).contains(&took), "{took}");
    }
}

#[test]
fn the_question_for_the_card_does_not_count() {
    let world = silent();
    world.lan().absent.insert(FRIEND);
    let program = world.program(20);
    let request = program.ping(FRIEND, 56, 10_000);
    world.pass(1_500);
    assert_eq!(questions(&world), Vec::new());
    world.lan().absent.clear();
    let mut asked = Vec::new();
    while asked.is_empty() {
        world.pass(10);
        asked = questions(&world);
    }
    world.pass(5);
    world.give(&answer(FRIEND, &asked[0].1));
    let took = request.one().unwrap();
    assert!((5_000..15_100).contains(&took), "{took}");
}

#[test]
fn how_long_it_waits() {
    for time in [1, 100, 10_000] {
        for is_absent in [false, true] {
            let world = silent();
            if is_absent {
                world.lan().absent.insert(FRIEND);
            }
            let request = world.program(20).ping(FRIEND, 10, time);
            world.pass(time - 1);
            assert!(request.waits(), "too early for {time}");
            world.pass(3);
            assert_eq!(request.now(), Err(TIMED_OUT));
        }
    }
}

#[test]
fn errors_in_their_order() {
    let world = World::without_card();
    let stranger = world.limited(21, &["network-listen"]);
    let program = world.program(20);
    let to = word(FRIEND);
    let bad = [
        ([0, 549, 0, 0], wrong(1)),
        ([word(Ipv4Addr::LOCALHOST), 0, 1, 0], wrong(1)),
        ([1 << 32 | to, 0, 1, 0], wrong(1)),
        ([to, 549, 0, 0], wrong(2)),
        ([to, u64::MAX, 1, 0], wrong(2)),
        ([to, 548, 0, 0], wrong(3)),
        ([to, 548, 10_001, 0], wrong(3)),
        ([0, 549, 0, 1], wrong(0)),
    ];
    for (words, error) in bad {
        assert_eq!(program.ask(PING, words), Err(error), "{words:?}");
        assert_eq!(stranger.ask(PING, words), Err(error), "{words:?}");
    }
    let right = [to, 548, 10_000, 0];
    assert_eq!(stranger.ask(PING, right), Err(NOT_ALLOWED));
    assert_eq!(program.ask(PING, right), Err(NO_NETWORK));
    let world = World::new();
    let program = world.program(20);
    for address in [OWN, Ipv4Addr::new(10, 0, 2, 255)] {
        assert_eq!(program.ask(PING, [word(address), 0, 1, 0]), Err(wrong(1)));
    }
}

#[test]
fn eight_at_once() {
    let world = silent();
    let hosts: Vec<_> = (100..108)
        .map(|last| Ipv4Addr::new(10, 0, 2, last))
        .collect();
    let programs: Vec<_> = (20..28).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .zip(&hosts)
        .map(|(program, host)| program.ping(*host, 32, 5_000))
        .collect();
    let ninth = world.program(28);
    let words = [word(FRIEND), 32, 1_000, 0];
    assert_eq!(ninth.ask(PING, words), Err(LIMIT));
    assert_eq!(ninth.ask(PING, [word(FRIEND), 32, 0, 0]), Err(wrong(3)));
    world.run();
    let asked = questions(&world);
    assert_eq!(asked.len(), 8);
    // The answers come from the last to the first, and each belongs to one program.
    for (index, (to, question)) in asked.iter().enumerate().rev() {
        assert_eq!(*to, hosts[index]);
        assert!(requests[index].waits());
        world.pass(1);
        world.give(&answer(*to, question));
        assert!(requests[index].one().is_ok());
        assert!(requests[..index].iter().all(Request::waits));
    }
    assert!(ninth.ping(FRIEND, 32, 1_000).waits());
}

#[test]
fn eight_programs_ask_the_same_computer() {
    let world = silent();
    let programs: Vec<_> = (20..28).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .map(|program| {
            let request = program.ping(FRIEND, 32, 5_000);
            world.pass(1);
            request
        })
        .collect();
    let asked = questions(&world);
    for (index, (_, question)) in asked.iter().enumerate().rev() {
        world.give(&answer(FRIEND, question));
        let answered: Vec<_> = requests.iter().map(|one| !one.waits()).collect();
        let right: Vec<_> = (0..8).map(|other| other >= index).collect();
        assert_eq!(answered, right);
    }
}

#[test]
fn answers_that_do_not_count() {
    let world = silent();
    let program = world.program(20);
    let request = program.ping(FRIEND, 40, 5_000);
    world.run();
    let (_, question) = questions(&world).remove(0);
    let mut lies = Vec::new();
    for place in [0, 20, 39] {
        let mut lie = question.clone();
        lie.data[place] ^= 1;
        lies.push(lie);
    }
    for place in 0..4 {
        let mut lie = question.clone();
        lie.rest[place] ^= 1;
        lies.push(lie);
    }
    let mut lie = question.clone();
    lie.data.pop();
    lies.push(lie);
    let mut lie = question.clone();
    lie.data.push(0);
    lies.push(lie);
    for lie in &lies {
        world.give(&answer(FRIEND, lie));
        assert!(request.waits(), "{lie:?}");
    }
    world.give(&answer(STRANGER, &question));
    assert!(request.waits(), "from another computer");
    let mut damaged = answer(FRIEND, &question).bytes();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x10;
    world.give_bytes(&damaged);
    assert!(request.waits(), "with a wrong checksum");
    // Everybody can forge that it cannot arrive.
    for (kind, code) in [(3, 0), (3, 1), (3, 2), (3, 3), (11, 0), (5, 1), (4, 0)] {
        let sent = to_net(OWN, FRIEND, ICMP, question.bytes());
        let error = Icmp {
            kind,
            code,
            rest: [0; 4],
            data: sent.ip().unwrap().bytes(),
        };
        world.give(&to_net(FRIEND, OWN, ICMP, error.bytes()));
        assert!(request.waits(), "ICMP {kind} {code}");
    }
    world.pass(20);
    world.give(&answer(FRIEND, &question));
    assert!(request.one().is_ok());
    // A second one is for nobody.
    world.give(&answer(FRIEND, &question));
    let next = program.ping(FRIEND, 40, 5_000);
    world.give(&answer(FRIEND, &question));
    assert!(next.waits());
}

#[test]
fn a_program_that_ends() {
    let world = silent();
    let program = world.program(20);
    let request = program.ping(FRIEND, 40, 5_000);
    world.run();
    let (_, question) = questions(&world).remove(0);
    program.end();
    world.give(&answer(FRIEND, &question));
    assert!(request.waits(), "nobody waits any more");
    world.pass(6_000);
    let programs: Vec<_> = (30..38).map(|number| world.program(number)).collect();
    let requests: Vec<_> = programs
        .iter()
        .map(|one| one.ping(FRIEND, 1, 100))
        .collect();
    assert!(requests.iter().all(Request::waits));
}

#[test]
fn a_fragment_is_no_answer() {
    let world = silent();
    let program = world.program(20);
    let request = program.ping(FRIEND, 64, 10_000);
    world.run();
    let asked = questions(&world);
    for fragment in [0x2000, 0x2008, 8] {
        let mut frame = answer(FRIEND, &asked[0].1);
        let Body::Ip(ip) = &mut frame.body else {
            panic!("not IP");
        };
        ip.fragment = fragment;
        world.give(&frame);
        assert!(request.waits(), "{fragment:x}");
    }
    world.give(&answer(FRIEND, &asked[0].1));
    assert!(request.one().is_ok());
}
