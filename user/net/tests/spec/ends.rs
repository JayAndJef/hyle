//! What happens when the cable, the driver, `clock` or `random` is gone, and comes back.

use std::net::Ipv4Addr;

use crate::lan::{ALIVE, BY_HAND, CARD, FRIEND, Offer, STRANGER, text};
use crate::listening::{begin, completes};
use crate::wire::Frame;
use crate::world::{
    ARRIVED, DRIVER, GONE, NO_NETWORK, NOT_ALLOWED, Program, Request, STATE, TIMED_OUT, World,
    mac_word, ready, wrong,
};

/// Everything that can wait for the network, by programs of their own.
fn waiting<'w>(world: &'w World) -> Vec<(Program<'w>, Request)> {
    let programs = [30, 31, 32, 33].map(|number| world.program(number));
    let silent = Ipv4Addr::new(10, 0, 2, 77);
    world.lan().has_echo = false;
    let mut all = Vec::new();
    for (index, program) in programs.into_iter().enumerate() {
        let request = match index {
            0 => program.connect(silent, 80),
            1 => program.ping(silent, 10, 10_000),
            2 => program.look_up("example.org"),
            _ => {
                let (stream, _) = program.open(FRIEND, 700, BY_HAND);
                program.read(stream, 10)
            }
        };
        assert!(request.waits());
        all.push((program, request));
    }
    world.run();
    all
}

#[test]
fn the_cable_is_out_for_a_moment() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let listener = program.listen(80).unwrap();
    let all = waiting(&world);
    let asked = world.lan().dhcp.len();
    for _ in 0..4 {
        world.cable(false);
        assert_eq!(world.state(), ready(&Offer::new()));
        // The judge fails if the driver gets a packet now.
        assert_eq!(program.write(stream, b"on the way").one(), Ok(10));
        world.pass(4_990);
        assert_eq!(world.state(), ready(&Offer::new()));
        assert!(all[3].1.waits());
        world.cable(true);
        world.pass(100);
    }
    world.pass(20_000);
    assert_eq!(world.peer(flow).got, b"on the way".repeat(4));
    assert_eq!(world.lan().dhcp.len(), asked, "it needs no other address");
    let flow = world.call_in((STRANGER, 5), 80, ALIVE);
    assert_eq!(program.accepted(listener).1, flow);
}

#[test]
fn requests_while_the_cable_is_out() {
    let world = World::new();
    world.lan().servers.insert((FRIEND, 80), ALIVE);
    world.lan().names = Some(Box::new(|_, question| {
        vec![crate::wire::Reply::new(question, &[FRIEND])]
    }));
    let [first, second, third] = [20, 21, 22].map(|number| world.program(number));
    world.cable(false);
    let connect = first.connect(FRIEND, 80);
    let ping = second.ping(FRIEND, 10, 10_000);
    let name = third.look_up("example.org");
    world.pass(3_000);
    assert!(connect.waits() && ping.waits() && name.waits());
    world.cable(true);
    world.pass(6_000);
    assert!(connect.one().is_ok());
    assert!(ping.one().is_ok());
    assert_eq!(third.found(&name), Ok(vec![FRIEND]));
}

#[test]
fn the_cable_stays_out() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    world.sends(flow, b"before");
    let listener = program.listen(80).unwrap();
    let accept = {
        let (_, other) = (0, world.program(21));
        let at = other.listen(81).unwrap();
        other.accept(at)
    };
    let all = waiting(&world);
    world.cable(false);
    world.pass(4_990);
    assert!(all.iter().skip(2).all(|(_, request)| request.waits()));
    world.pass(20);
    assert_eq!(world.state(), [1, 0, 0, 0]);
    for (program, request) in &all {
        assert_eq!(request.now(), Err(NO_NETWORK), "program {}", program.number);
    }
    assert!(accept.waits(), "a listener works without a network");
    assert_eq!(program.get(stream).unwrap(), b"before");
    assert_eq!(program.get(stream), Err(NO_NETWORK));
    assert_eq!(program.write(stream, b"x").now(), Err(NO_NETWORK));
    assert_eq!(program.connect(FRIEND, 80).now(), Err(NO_NETWORK));
    world.judge().connects.clear();
    world.judge().place = None;
    world.pass(100_000);
    // It begins from the start, with the first question of DHCP.
    world.lan().dhcp.clear();
    world.lan().peers.clear();
    world.lan().offer.place.own = Ipv4Addr::new(10, 0, 2, 70);
    world.take();
    world.cable(true);
    assert_eq!(world.lan().dhcp[0].1.kind(), 1);
    let offer = world.lan().offer.clone();
    assert_eq!(world.state(), ready(&offer));
    let flow = world.call_in((STRANGER, 5), 80, ALIVE);
    assert_eq!(program.accepted(listener).1, flow);
    assert_eq!(program.get(stream), Err(NO_NETWORK), "it stays like this");
}

#[test]
fn a_cable_that_is_loose() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    for _ in 0..10 {
        // Each time, the 5 seconds begin again.
        world.cable(false);
        // Saying it twice does not give more time.
        world.pass(3_000);
        world.cable(true);
        world.pass(10);
    }
    assert_eq!(world.state()[0], 3);
    world.cable(false);
    world.pass(3_000);
    world.cable(false);
    world.pass(1_990);
    assert_eq!(world.state()[0], 3);
    world.pass(20);
    assert_eq!(world.state()[0], 1);
    assert_eq!(program.get(stream), Err(NO_NETWORK));
}

#[test]
fn everybody_hears_that_the_card_is_gone() {
    for by_end in [false, true] {
        let world = World::new();
        let all = waiting(&world);
        if by_end {
            world.judge().place = None;
            world.end(DRIVER);
        } else {
            world.card_gone();
        }
        assert_eq!(world.state(), [0; 4]);
        for (program, request) in &all {
            assert_eq!(request.now(), Err(NO_NETWORK), "program {}", program.number);
        }
        // Nothing counts any more.
        world.judge().connects.clear();
        let program = world.program(33);
        assert_eq!(program.connect(FRIEND, 1).now(), Err(NO_NETWORK));
    }
}

#[test]
fn bytes_that_had_arrived_before_the_network_was_gone() {
    let world = World::new();
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let (ended, other) = program.open(FRIEND, 81, ALIVE);
    let (finished, _) = program.open(FRIEND, 82, ALIVE);
    let bytes = text(1, 65_535);
    world.sends(flow, &bytes);
    world.sends(other, b"all");
    world.ends(other);
    program.finish(finished).unwrap();
    world.card_gone();
    assert_eq!(program.write(stream, b"x").now(), Err(NO_NETWORK));
    let mut all = Vec::new();
    while all.len() < bytes.len() {
        all.extend(program.bytes(&program.read(stream, 1_000)).unwrap());
    }
    assert_eq!(all, bytes);
    assert_eq!(program.get(stream), Err(NO_NETWORK));
    assert_eq!(program.get(ended).unwrap(), b"all");
    assert_eq!(program.get(ended).unwrap(), b"", "it had ended before");
    assert_eq!(program.write(finished, b"x").now(), Err(NOT_ALLOWED));
}

#[test]
fn random_is_gone() {
    let world = World::new();
    world.lan().names = Some(Box::new(|_, question| {
        vec![crate::wire::Reply::new(question, &[FRIEND])]
    }));
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let listener = program.listen(80).unwrap();
    begin(&world, (STRANGER, 1), 81);
    world.end_random();
    let is_gone = || {
        assert_eq!(program.connect(FRIEND, 80).now(), Err(GONE));
        world.judge().connects.clear();
        assert_eq!(program.look_up("example.org").now(), Err(GONE));
        assert!(begin(&world, (STRANGER, 5), 80).is_none());
    };
    is_gone();
    world.pass(10_000);
    is_gone();
    // What needs no new number goes on.
    assert_eq!(
        program.connect(Ipv4Addr::LOCALHOST, 80).now(),
        Err(wrong(1))
    );
    world.judge().connects.clear();
    assert_eq!(world.state()[0], 3);
    program.put(stream, b"goes on");
    assert_eq!(world.peer(flow).got, b"goes on");
    let ping = program.ping(FRIEND, 5, 1_000);
    world.run();
    assert!(ping.one().is_ok());
    let literal = program.look_up("1.2.3.4");
    assert_eq!(program.found(&literal), Ok(vec![Ipv4Addr::new(1, 2, 3, 4)]));
    // The next request finds the new one.
    world.start_random(77);
    let name = program.look_up("example.org");
    world.run();
    assert_eq!(program.found(&name), Ok(vec![FRIEND]));
    program.open(FRIEND, 90, ALIVE);
    let peer = begin(&world, (STRANGER, 6), 80).unwrap();
    assert!(completes(&world, &peer));
    program.accepted(listener);
}

#[test]
fn random_comes_back_before_somebody_calls() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    begin(&world, (STRANGER, 1), 81);
    world.end_random();
    world.start_random(5);
    assert!(begin(&world, (STRANGER, 6), 80).is_some());
}

#[test]
fn no_new_card_while_random_is_gone() {
    let world = World::new();
    world.end_random();
    world.card_gone();
    let driver = world.program(DRIVER);
    let words = [mac_word(CARD), 1, 1_514, 0];
    assert_eq!(driver.ask(ARRIVED, words), Ok([0; 4]));
    assert_eq!(world.state(), [0; 4]);
    world.start_random(5);
    assert_eq!(driver.ask(ARRIVED, words), Ok([1, 0, 0, 0]));
    world.run();
    assert_eq!(world.state()[0], 3);
}

#[test]
fn the_clock_is_gone() {
    let world = World::new();
    let program = world.program(20);
    let connect = program.connect(STRANGER, 80);
    let other = world.program(21);
    let (stream, flow) = other.open(FRIEND, 80, ALIVE);
    world.pass(20_000);
    world.end_clock();
    // Without a clock, no time limit works.
    world.pass(500_000);
    assert!(connect.waits());
    let bytes = text(2, 200_000);
    world.sends(flow, &bytes);
    assert_eq!(other.get_all(stream), bytes);
    other.put(stream, &bytes[..60_000]);
    assert_eq!(world.peer(flow).got, bytes[..60_000]);
    // It finds the new one with the next message. "`net` sets its alarms again at the new one, for
    // the full time." So the request must not fail at once.
    world.start_clock();
    other.ask(STATE, [0; 4]).unwrap();
    world.pass(1_000);
    assert!(connect.waits(), "{:?}", connect.answer());
    world.pass(29_100);
    assert_eq!(connect.now(), Err(TIMED_OUT));
}

#[test]
fn the_clock_comes_back_at_once() {
    let world = World::new();
    let program = world.program(20);
    program.buffer();
    let (stream, _) = program.open(FRIEND, 80, BY_HAND);
    program.put(stream, b"lost");
    world.pass(100);
    for _ in 0..5 {
        world.end_clock();
        world.start_clock();
        program.ask(STATE, [0; 4]).unwrap();
        world.pass(5_000);
    }
    // It has sent the bytes again, and at last gives up.
    let frames = world.take();
    let sent = frames
        .iter()
        .filter_map(Frame::tcp)
        .filter(|one| !one.data.is_empty());
    assert!(sent.count() >= 2);
    world.pass(61_000);
    assert_eq!(program.get(stream), Err(TIMED_OUT));
}

#[test]
fn it_starts_without_a_clock() {
    let world = World::alone();
    world.start_random(1);
    world.start_driver(1_514);
    world.run();
    // Nothing gets lost here, so it needs no time.
    assert_eq!(world.state(), ready(&Offer::new()));
    let program = world.program(20);
    let request = program.connect(STRANGER, 80);
    world.pass(100_000);
    assert!(request.waits());
    world.start_clock();
    program.world.program(21).ask(STATE, [0; 4]).unwrap();
    world.pass(30_100);
    assert_eq!(request.now(), Err(TIMED_OUT));
}

#[test]
fn a_new_clock_gets_the_alarms_of_the_old_one() {
    for time in [1_000, 15_000, 29_000] {
        let world = World::new();
        let program = world.program(20);
        let other = world.program(21);
        other.buffer();
        let connect = program.connect(STRANGER, 80);
        world.pass(time);
        world.end_clock();
        world.start_clock();
        other.ask(STATE, [0; 4]).unwrap();
        // "A `connect` that waits gets 30 new seconds." Nobody sends a message or a packet from now
        // on, so only an alarm can end this.
        world.pass(29_900);
        assert_eq!(connect.answer(), None, "after {time}");
        world.pass(200);
        assert_eq!(connect.answer(), Some(Err(TIMED_OUT)), "after {time}");
    }
}
