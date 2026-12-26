//! Connections from outside.

use std::net::Ipv4Addr;

use protocol::Error;
use protocol::network::{self, NO_NETWORK};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;

use crate::common::{DRIVER, SECOND, World, answer, port, stream};
use crate::outside::{CARD_BYTES, OWN, ROUTER, Tcp, card_of, tcp_packet};

/// Connects from the router, with this port there.
fn knock(world: &World, to: u16, from: u16) -> SocketHandle {
    let mut outside = world.outside.borrow_mut();
    let socket = outside.computer(ROUTER).connect((OWN, to), from);
    drop(outside);
    world.run();
    socket
}

fn state(world: &World, socket: SocketHandle) -> State {
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).tcp(socket).state()
}

/// Only begins a connection, with a sender that never answers.
fn begin(world: &World, to: u16, from: u16) {
    let stranger = Ipv4Addr::new(10, 0, 2, 250);
    let mut outside = world.outside.borrow_mut();
    outside.computer(stranger).is_deaf = true;
    let tcp = Tcp {
        from: (stranger, from),
        to: (OWN, to),
        number: 1_000,
        confirmed: 0,
        syn: true,
        ack: false,
        fin: false,
        rst: false,
        count: 0,
    };
    let packet = tcp_packet((card_of(stranger), CARD_BYTES), tcp, &[]);
    outside.more.push(packet);
    drop(outside);
    world.run();
}

#[test]
fn a_program_accepts_connections() {
    let world = World::new();
    let program = world.limited(20, &["network-listen"]);
    let listener = program.listen(80).unwrap();
    let waiting = program.accept(listener);
    assert!(answer(&waiting).is_none());
    let there = knock(&world, 80, 5_000);
    assert_eq!(state(&world, there), State::Established);
    let Some(Ok(network::Answer::Accept { stream, other })) = answer(&waiting) else {
        panic!("nobody has come");
    };
    assert_eq!((other.address, other.port.get()), (ROUTER, 5_000));
    assert_ne!(stream, listener);
    let ends = program.ask(network::Request::Ends { stream });
    let Ok(network::Answer::Ends { own, other: again }) = ends else {
        panic!("{ends:?}");
    };
    assert_eq!((own.address, own.port.get(), again), (OWN, 80, other));
    program.put(stream, b"welcome");
    world.run();
    let mut outside = world.outside.borrow_mut();
    assert_eq!(outside.computer(ROUTER).receive(there), b"welcome");
    outside.computer(ROUTER).send(there, b"thanks");
    drop(outside);
    world.run();
    assert_eq!(program.get(stream), Ok(b"thanks".to_vec()));
}

#[test]
fn four_wait_and_the_oldest_comes_first() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let there: Vec<_> = (0..5)
        .map(|index| knock(&world, 80, 5_000 + index))
        .collect();
    // The fifth one is refused.
    assert_eq!(state(&world, there[3]), State::Established);
    assert_eq!(state(&world, there[4]), State::Closed);
    // One that has ended in between still counts here, and still comes.
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).send(there[0], b"short");
    outside.computer(ROUTER).tcp(there[0]).close();
    outside.computer(ROUTER).tcp(there[1]).abort();
    drop(outside);
    world.run();
    let refused = knock(&world, 80, 6_000);
    assert_eq!(state(&world, refused), State::Closed);
    let mut streams = Vec::new();
    for from in 5_000..5_004 {
        let (stream, other) = program.accepted(listener);
        assert_eq!(other.port, port(from));
        streams.push(stream);
    }
    assert_eq!(program.get(streams[0]), Ok(b"short".to_vec()));
    assert_eq!(program.get(streams[0]), Ok(vec![]));
    assert_eq!(program.get(streams[1]), Err(network::RESET));
    assert!(answer(&program.accept(listener)).is_none());
}

#[test]
fn nobody_listens() {
    let world = World::new();
    let there = knock(&world, 80, 5_000);
    assert_eq!(state(&world, there), State::Closed);
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let there = knock(&world, 81, 5_001);
    assert_eq!(state(&world, there), State::Closed);
    let waits = knock(&world, 80, 5_002);
    assert_eq!(state(&world, waits), State::Established);
    assert_eq!(program.stop_listening(listener), Ok(()));
    world.run();
    // It hears that nobody will come.
    assert_eq!(state(&world, waits), State::Closed);
    let there = knock(&world, 80, 5_003);
    assert_eq!(state(&world, there), State::Closed);
    assert_eq!(program.stop_listening(listener), Err(Error::NotFound));
    let accept = program.accept(listener);
    assert_eq!(answer(&accept), Some(Err(Error::NotFound)));
}

#[test]
fn an_accepted_connection_outlasts_its_listener() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    knock(&world, 80, 5_000);
    let (stream, _) = program.accepted(listener);
    assert_eq!(program.stop_listening(listener), Ok(()));
    world.pass(100 * SECOND);
    program.put(stream, b"x");
    // And somebody else can listen now.
    assert!(world.program(21).listen(80).is_ok());
}

#[test]
fn the_errors_of_a_listener() {
    let world = World::new();
    let program = world.program(20);
    let other = world.program(21);
    let first = program.listen(80).unwrap();
    assert_eq!(other.listen(80), Err(Error::AlreadyExists));
    program.listen(81).unwrap();
    assert_eq!(program.listen(80), Err(Error::AlreadyExists));
    assert_eq!(program.listen(82), Err(Error::LimitReached));
    // A listener belongs to its program alone.
    assert_eq!(other.stop_listening(first), Err(Error::NotFound));
    assert_eq!(answer(&other.accept(first)), Some(Err(Error::NotFound)));
    other.listen(82).unwrap();
    other.listen(83).unwrap();
    let third = world.program(22);
    assert_eq!(third.listen(84), Err(Error::LimitReached));
    world.end(20);
    assert!(third.listen(80).is_ok());
}

#[test]
fn a_listener_outlasts_the_network() {
    let world = World::without_card();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let waiting = program.accept(listener);
    world.start_driver(DRIVER);
    world.run();
    knock(&world, 80, 5_000);
    let first = stream(&waiting).unwrap().unwrap();
    knock(&world, 80, 5_001);
    world.end(DRIVER);
    // One that nobody has taken yet comes all the same, and says why it has ended.
    let (second, _) = program.accepted(listener);
    for stream in [first, second] {
        assert_eq!(program.get(stream), Err(NO_NETWORK));
    }
    let waiting = program.accept(listener);
    assert!(answer(&waiting).is_none());
    world.start_driver(11);
    world.run();
    knock(&world, 80, 5_002);
    assert!(stream(&waiting).unwrap().is_ok());
}

#[test]
fn those_who_only_begin_keep_nobody_out() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    for from in 0..200 {
        begin(&world, 80, 10_000 + from);
    }
    let there = knock(&world, 80, 5_000);
    assert_eq!(state(&world, there), State::Established);
    let (_, other) = program.accepted(listener);
    assert_eq!(other.address, ROUTER);
}

#[test]
fn a_half_open_connection_is_forgotten() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let (first, second) = (
        |from: u16| Tcp {
            from: (ROUTER, from),
            to: (OWN, 80),
            number: 1_000,
            confirmed: 0,
            syn: true,
            ack: false,
            fin: false,
            rst: false,
            count: 0,
        },
        |answer: Tcp| Tcp {
            from: answer.to,
            to: answer.from,
            number: answer.confirmed,
            confirmed: answer.number.wrapping_add(1),
            syn: false,
            ack: true,
            fin: false,
            rst: false,
            count: 0,
        },
    );
    let cards = (card_of(ROUTER), CARD_BYTES);
    for (from, wait, comes) in [(7_000, 4_900, true), (7_001, 5_100, false)] {
        // The router itself knows nothing of this connection, and would break it off.
        world.outside.borrow_mut().line = Box::new(|to_net, packet| {
            let is_reset = to_net && crate::outside::read_tcp(&packet).is_some();
            if is_reset { vec![] } else { vec![packet] }
        });
        world.outside.borrow_mut().sent.clear();
        world
            .outside
            .borrow_mut()
            .more
            .push(tcp_packet(cards, first(from), &[]));
        world.run();
        let sent = world.outside.borrow_mut().sent_tcp();
        let answers: Vec<_> = sent.iter().filter(|tcp| tcp.syn && tcp.ack).collect();
        assert_eq!(answers.len(), 1);
        let last = second(*answers[0]);
        world.pass(wait);
        world
            .outside
            .borrow_mut()
            .more
            .push(tcp_packet(cards, last, &[]));
        world.run();
        let waiting = program.accept(listener);
        assert_eq!(answer(&waiting).is_some(), comes, "after {wait} ms");
    }
}

#[test]
fn the_first_number_is_new_each_time() {
    let world = World::new();
    let program = world.program(20);
    program.listen(80).unwrap();
    let mut numbers = std::collections::BTreeSet::new();
    for from in 0..50 {
        world.outside.borrow_mut().sent.clear();
        begin(&world, 80, 10_000 + from);
        let sent = world.outside.borrow_mut().sent_tcp();
        numbers.insert(sent.iter().find(|tcp| tcp.syn).unwrap().number);
    }
    assert_eq!(numbers.len(), 50);
}

#[test]
fn the_other_computer_can_use_its_port_again() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    for _ in 0..3 {
        let there = knock(&world, 80, 5_000);
        let (stream, _) = program.accepted(listener);
        // This computer ends it first, so it remembers it for a while.
        assert_eq!(program.close(stream), Ok(()));
        world.run();
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).tcp(there).close();
        drop(outside);
        world.pass(20);
        assert_eq!(state(&world, there), State::Closed);
    }
}

#[test]
fn what_goes_to_everybody_opens_nothing() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    for (to, card) in [
        (Ipv4Addr::new(10, 0, 2, 255), CARD_BYTES),
        (Ipv4Addr::BROADCAST, [0xff; 6]),
        (OWN, [0xff; 6]),
        (Ipv4Addr::new(10, 0, 2, 16), CARD_BYTES),
    ] {
        let tcp = Tcp {
            from: (ROUTER, 7_000),
            to: (to, 80),
            number: 1_000,
            confirmed: 0,
            syn: true,
            ack: false,
            fin: false,
            rst: false,
            count: 0,
        };
        let packet = tcp_packet((card_of(ROUTER), card), tcp, &[]);
        world.outside.borrow_mut().more.push(packet);
    }
    world.run();
    assert!(world.outside.borrow().sent.is_empty());
    // It still listens.
    knock(&world, 80, 5_000);
    program.accepted(listener);
}
