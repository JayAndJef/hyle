//! What goes over a connection, how it ends, and all time limits.

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use protocol::network::{self, NO_NETWORK, REFUSED, RESET, TIMED_OUT};
use protocol::streams::{self, Direction, Kind};
use protocol::{Argument, Error};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp::State;

use crate::common::{DRIVER, Dice, Program, SECOND, World, pattern, stream, written};
use crate::outside::{CARD_BYTES, NAMES, OWN, ROUTER, Tcp, card_of, tcp_packet};

/// Returns an open connection to the router.
fn open(world: &World) -> (Program<'_>, u64, SocketHandle) {
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    (program, stream, there)
}

fn receive(world: &World, there: SocketHandle) -> Vec<u8> {
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).receive(there)
}

fn send(world: &World, there: SocketHandle, bytes: &[u8]) -> usize {
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).send(there, bytes)
}

fn state(world: &World, there: SocketHandle) -> State {
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).tcp(there).state()
}

/// Cuts the line in both directions.
fn cut(world: &World) {
    world.outside.borrow_mut().line = Box::new(|_, _| vec![]);
}

#[test]
fn the_example_of_the_page() {
    let world = World::new();
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let fetch = world.limited(30, &["network"]);
    let stream = fetch.connected((ROUTER, 80)).unwrap();
    fetch.put(stream, b"GET / HTTP/1.0\r\nHost: example.org\r\n\r\n");
    world.run();
    let asked = receive(&world, there);
    assert_eq!(asked, b"GET / HTTP/1.0\r\nHost: example.org\r\n\r\n");
    let page = pattern(1, 1_672);
    assert_eq!(send(&world, there, &page), 1_672);
    world
        .outside
        .borrow_mut()
        .computer(ROUTER)
        .tcp(there)
        .close();
    world.run();
    let mut got = Vec::new();
    loop {
        let bytes = fetch.get(stream).unwrap();
        if bytes.is_empty() {
            break;
        }
        got.extend(bytes);
    }
    assert_eq!(got, page);
    assert_eq!(fetch.close(stream), Ok(()));
    assert_eq!(fetch.listen(80), Err(Error::NotAllowed));
    world.pass(1);
    // It has ended first, so it waits for late packets.
    assert_eq!(state(&world, there), State::TimeWait);
}

#[test]
fn a_connection_is_a_stream() {
    let world = World::new();
    let (program, stream, _) = open(&world);
    let kind = program.ask(streams::Request::Kind { stream });
    let expected = streams::Answer::Kind {
        kind: Kind::Connection,
        direction: Direction::Both,
    };
    assert_eq!(kind, Ok(expected));
    let Ok(network::Answer::Ends { own, other }) = program.ask(network::Request::Ends { stream })
    else {
        panic!("no ends");
    };
    assert_eq!(own.address, OWN);
    assert!(own.port.get() >= 49_152);
    assert_eq!((other.address, other.port.get()), (ROUTER, 80));

    // Nobody else can use it, and nothing says that it exists.
    let stranger = world.program(21);
    stranger.buffer();
    assert_eq!(
        stranger.ask(network::Request::Ends { stream }),
        Err(Error::NotFound)
    );
    assert_eq!(stranger.finish(stream), Err(Error::NotFound));
    assert_eq!(stranger.close(stream), Err(Error::NotFound));
    assert_eq!(stranger.get(stream), Err(Error::NotFound));
    let writing = stranger.write(stream, b"x");
    assert_eq!(written(&writing), Some(Err(Error::NotFound)));

    // Until it is let in.
    assert_eq!(program.let_in(stream, 21), Ok(()));
    stranger.put(stream, b"both");
    assert_eq!(program.close(stream), Ok(()));
    assert_eq!(program.close(stream), Err(Error::NotFound));
    stranger.put(stream, b"one");
}

#[test]
fn counts_are_checked() {
    let world = World::new();
    let (program, stream, _) = open(&world);
    let wrong = Err(Error::InvalidArgument(Argument::Word2));
    let other = world.program(21);
    other.buffer();
    for count in [0, 65_537, u64::MAX] {
        let read = streams::Request::Read {
            stream,
            most: count,
        };
        let write = streams::Request::Write { stream, count };
        assert_eq!(
            program.ask(read),
            Err(Error::NotAllowed),
            "without a buffer"
        );
        assert_eq!(other.ask(read), wrong, "{count}");
        assert_eq!(other.ask(write), wrong, "{count}");
    }
}

/// Sends a lot in both directions over a line that does `line`.
fn send_much(seed: u64, count: usize, line: impl Fn(&mut Dice, Vec<u8>) -> Vec<Vec<u8>> + 'static) {
    let world = World::new();
    let (program, stream, there) = open(&world);
    let mut dice = Dice::new(seed);
    world.outside.borrow_mut().line = Box::new(move |_, packet| line(&mut dice, packet));
    let (out, back) = (pattern(1, count), pattern(2, count));
    let (mut sent, mut answered) = (0, 0);
    let (mut arrived, mut got) = (Vec::new(), Vec::new());
    let start = world.time.now();
    let other = world.program(21);
    assert_eq!(program.let_in(stream, 21), Ok(()));
    let mut reading = other.read(stream, 65_536);
    let mut writing = None;
    while arrived.len() < count || got.len() < count {
        let now = world.time.now();
        assert!(
            now < start + 3_000_000_000,
            "{} {}",
            arrived.len(),
            got.len()
        );
        if writing.is_none() && sent < count {
            let end = count.min(sent + 65_536);
            writing = Some(program.write(stream, &out[sent..end]));
        }
        if let Some(result) = writing.as_ref().and_then(written) {
            sent += result.unwrap();
            writing = None;
        }
        if let Some(bytes) = other.bytes(&reading) {
            got.extend(bytes.unwrap());
            reading = other.read(stream, 65_536);
        }
        answered += send(&world, there, &back[answered..]);
        arrived.extend(receive(&world, there));
        world.pass(1);
    }
    assert!(arrived == out, "other bytes have arrived");
    assert!(got == back, "other bytes have come back");
}

#[test]
fn everything_arrives_in_order() {
    send_much(1, 3_000_000, |_, packet| vec![packet]);
}

#[test]
fn everything_arrives_over_a_bad_line() {
    // Both computers lose something at the same moment only now and then.
    for seed in 0..12 {
        send_much(seed, 200_000, bad);
    }
}

/// Loses, doubles and damages some packets.
fn bad(dice: &mut Dice, packet: Vec<u8>) -> Vec<Vec<u8>> {
    match dice.below(40) {
        0 => vec![],
        1 => vec![packet.clone(), packet],
        2 | 3 => {
            let mut packet = packet;
            let index = dice.index(packet.len());
            packet[index] ^= 1 << dice.below(8);
            vec![packet]
        }
        _ => vec![packet],
    }
}

#[test]
fn a_program_that_does_not_read_stops_the_other_computer() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    let bytes = pattern(3, 200_000);
    let mut sent = 0;
    for _ in 0..50 {
        sent += send(&world, there, &bytes[sent..]);
        world.pass(100);
    }
    // One buffer here, and one there.
    assert_eq!(sent, 2 * 65_535);
    // It can be so for a long time, because the other computer goes on asking.
    world.pass(300 * SECOND);
    let mut got = Vec::new();
    while got.len() < bytes.len() {
        got.extend(program.get(stream).unwrap());
        sent += send(&world, there, &bytes[sent..]);
        world.pass(1_000);
    }
    assert!(got == bytes);
}

#[test]
fn a_computer_that_does_not_read_makes_the_program_wait() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    let bytes = pattern(3, 65_536);
    let mut sent = 0;
    let writing = loop {
        let request = program.write(stream, &bytes);
        let Some(count) = written(&request) else {
            break request;
        };
        sent += count.unwrap();
        world.pass(100);
    };
    assert_eq!(sent, 2 * 65_535);
    // The other computer answers, so nothing ends.
    world.pass(500 * SECOND);
    assert_eq!(written(&writing), None);
    assert_eq!(receive(&world, there).len(), 65_535);
    world.pass(120 * SECOND);
    assert!(written(&writing).unwrap().unwrap() > 0);
}

#[test]
fn the_end_comes_after_the_last_byte() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    program.put(stream, b"last");
    assert_eq!(program.finish(stream), Ok(()));
    assert_eq!(program.finish(stream), Ok(()));
    let writing = program.write(stream, b"more");
    assert_eq!(written(&writing), Some(Err(Error::NotAllowed)));
    world.run();
    assert_eq!(receive(&world, there), b"last");
    assert_eq!(state(&world, there), State::CloseWait);
    // The other direction still works.
    send(&world, there, b"answer");
    world.run();
    assert_eq!(program.get(stream), Ok(b"answer".to_vec()));
    let reading = program.read(stream, 1);
    assert_eq!(program.bytes(&reading), None);
    world
        .outside
        .borrow_mut()
        .computer(ROUTER)
        .tcp(there)
        .close();
    world.run();
    assert_eq!(program.bytes(&reading), Some(Ok(vec![])));
    assert_eq!(program.get(stream), Ok(vec![]));
    assert_eq!(state(&world, there), State::Closed);
    // The network goes, but the end was before.
    world.end(DRIVER);
    assert_eq!(program.get(stream), Ok(vec![]));
}

#[test]
fn what_has_arrived_comes_before_the_error() {
    for is_reset in [true, false] {
        let world = World::new();
        let (program, stream, there) = open(&world);
        let bytes = pattern(9, 60_000);
        send(&world, there, &bytes);
        world.run();
        let error = if is_reset {
            let mut outside = world.outside.borrow_mut();
            outside.computer(ROUTER).tcp(there).abort();
            drop(outside);
            world.run();
            RESET
        } else {
            world.end(DRIVER);
            NO_NETWORK
        };
        let writing = program.write(stream, b"x");
        assert_eq!(written(&writing), Some(Err(error)));
        let first = program.bytes(&program.read(stream, 1_000));
        assert_eq!(first, Some(Ok(bytes[..1_000].to_vec())));
        assert_eq!(program.get(stream).unwrap(), bytes[1_000..]);
        assert_eq!(program.get(stream), Err(error));
        assert_eq!(program.get(stream), Err(error));
        assert_eq!(program.finish(stream), Ok(()));
        let writing = program.write(stream, b"x");
        assert_eq!(written(&writing), Some(Err(Error::NotAllowed)));
        assert_eq!(program.close(stream), Ok(()));
    }
}

#[test]
fn a_reset_after_the_end_is_no_error_for_a_reader() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    send(&world, there, b"all");
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).tcp(there).close();
    drop(outside);
    world.run();
    let mut outside = world.outside.borrow_mut();
    outside.computer(ROUTER).tcp(there).abort();
    drop(outside);
    world.run();
    let writing = program.write(stream, b"x");
    assert_eq!(written(&writing), Some(Err(RESET)));
    assert_eq!(program.get(stream), Ok(b"all".to_vec()));
    assert_eq!(program.get(stream), Ok(vec![]));
    assert_eq!(program.get(stream), Ok(vec![]));
}

#[test]
fn nobody_wants_the_connection() {
    let world = World::new();
    let program = world.program(20);
    assert_eq!(program.connected((ROUTER, 81)), Err(REFUSED));
    // Nobody is there at all.
    let start = world.time.now();
    let request = program.connect((Ipv4Addr::new(10, 0, 2, 200), 80));
    world.pass(30 * SECOND - 1);
    assert_eq!(stream(&request), None);
    world.pass(2);
    assert_eq!(stream(&request), Some(Err(TIMED_OUT)));
    assert!(world.time.now() - start <= 30_001_000);
}

#[test]
fn some_addresses_are_no_other_computer() {
    let world = World::new();
    let program = world.program(20);
    let wrong = Some(Err(Error::InvalidArgument(Argument::Word1)));
    let everybody = Ipv4Addr::new(10, 0, 2, 255);
    for address in [OWN, everybody] {
        assert_eq!(stream(&program.connect((address, 80))), wrong);
    }
    // Without a network, nobody knows the own address.
    let world = World::without_card();
    let program = world.program(20);
    let request = program.connect((OWN, 80));
    assert_eq!(stream(&request), Some(Err(NO_NETWORK)));
}

#[test]
fn silence_ends_a_connection_only_if_something_waits() {
    let world = World::new();
    let (program, stream, _) = open(&world);
    cut(&world);
    world.pass(1_000 * SECOND);
    assert_eq!(program.let_in(stream, 21), Ok(()));
    let reading = program.read(stream, 1);
    assert_eq!(program.bytes(&reading), None);
    world.program(21).put(stream, b"hello");
    world.pass(60 * SECOND - 1);
    assert_eq!(program.bytes(&reading), None);
    world.pass(2);
    assert_eq!(program.bytes(&reading), Some(Err(TIMED_OUT)));

    // The end alone can wait too.
    let world = World::new();
    let (program, stream, _) = open(&world);
    cut(&world);
    assert_eq!(program.finish(stream), Ok(()));
    let reading = program.read(stream, 1);
    world.pass(60 * SECOND + 1);
    assert_eq!(program.bytes(&reading), Some(Err(TIMED_OUT)));
}

#[test]
fn a_connection_that_nobody_uses_sends_the_rest() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    let bytes = pattern(4, 65_535);
    program.put(stream, &bytes);
    assert_eq!(program.close(stream), Ok(()));
    let mut got = Vec::new();
    for _ in 0..20 {
        world.pass(10);
        got.extend(receive(&world, there));
    }
    assert!(got == bytes);
    assert_eq!(state(&world, there), State::CloseWait);
    // The other side never ends it. So `net` breaks it off after a minute.
    world.pass(58 * SECOND);
    assert_eq!(state(&world, there), State::CloseWait);
    world.pass(2 * SECOND);
    assert_eq!(state(&world, there), State::Closed);
}

#[test]
fn bytes_that_nobody_reads_break_the_connection_off() {
    // They were there before.
    let world = World::new();
    let (program, stream, there) = open(&world);
    send(&world, there, b"lost");
    world.run();
    assert_eq!(program.close(stream), Ok(()));
    world.run();
    assert_eq!(state(&world, there), State::Closed);
    // They come later, alone or with the end.
    for with_end in [false, true] {
        let world = World::new();
        let (program, stream, there) = open(&world);
        assert_eq!(program.close(stream), Ok(()));
        world.run();
        assert_eq!(state(&world, there), State::CloseWait);
        world.outside.borrow_mut().sent.clear();
        send(&world, there, b"lost");
        if with_end {
            let mut outside = world.outside.borrow_mut();
            outside.computer(ROUTER).tcp(there).close();
        }
        world.run();
        let sent = world.outside.borrow_mut().sent_tcp();
        assert!(sent.iter().any(|tcp| tcp.rst), "{with_end}: {sent:?}");
        assert_eq!(state(&world, there), State::Closed);
    }
}

#[test]
fn numbers_and_ports_are_always_new() {
    let world = World::new();
    let program = world.program(20);
    let mut ports = BTreeSet::new();
    let mut numbers = BTreeSet::new();
    for _ in 0..100 {
        assert_eq!(program.connected((ROUTER, 9)), Err(REFUSED));
        let sent = world.outside.borrow_mut().sent_tcp();
        let first = sent.iter().find(|tcp| tcp.syn).unwrap();
        assert!(first.from.1 >= 49_152);
        ports.insert(first.from.1);
        numbers.insert(first.number);
    }
    assert!(ports.len() > 95, "{}", ports.len());
    assert_eq!(numbers.len(), 100);
}

#[test]
fn somebody_who_does_not_see_the_connection_cannot_end_it() {
    let world = World::new();
    let (program, stream, there) = open(&world);
    let sent = world.outside.borrow_mut().sent_tcp();
    let last = *sent.last().unwrap();
    let cards = (card_of(ROUTER), CARD_BYTES);
    let mut dice = Dice::new(1);
    for _ in 0..500 {
        let forged = Tcp {
            from: last.to,
            to: last.from,
            // Not within the 65,535 bytes that count.
            number: last
                .confirmed
                .wrapping_add(70_000 + dice.below(4_000_000_000) as i32 / 2),
            confirmed: dice.word() as i32,
            syn: dice.one_in(4),
            ack: !dice.one_in(4),
            fin: dice.one_in(4),
            rst: dice.one_in(2),
            count: 0,
        };
        let packet = tcp_packet(cards, forged, &pattern(1, dice.index(100)));
        world.outside.borrow_mut().more.push(packet);
    }
    world.run();
    send(&world, there, b"still here");
    world.run();
    assert_eq!(program.get(stream), Ok(b"still here".to_vec()));
}

#[test]
fn all_connections_take_turns() {
    let world = World::new();
    let programs: Vec<_> = (0..4).map(|index| world.program(20 + index)).collect();
    let mut open = Vec::new();
    for program in &programs {
        let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
        open.push((program.connected((ROUTER, 80)).unwrap(), there));
    }
    let driver = world.driver();
    driver.room.set(8);
    let bytes = pattern(1, 65_535);
    for (program, (stream, _)) in programs.iter().zip(&open) {
        program.put(*stream, &bytes);
    }
    let packets = driver.exchange(&[]).unwrap();
    let ports: Vec<_> = packets
        .iter()
        .filter_map(|packet| crate::outside::read_tcp(packet))
        .map(|tcp| tcp.from.1)
        .collect();
    let different: BTreeSet<_> = ports[..4].iter().collect();
    assert_eq!(different.len(), 4, "{ports:?}");
}

#[test]
fn a_full_driver_loses_nothing() {
    let world = World::new();
    let driver = world.driver();
    driver.room.set(1);
    let (program, stream, there) = open(&world);
    let bytes = pattern(1, 65_535);
    program.put(stream, &bytes);
    let mut got = Vec::new();
    for _ in 0..50 {
        world.pass(10);
        got.extend(receive(&world, there));
    }
    assert!(got == bytes);
}

#[test]
fn a_connection_that_stands_still_needs_no_alarms() {
    let world = World::new();
    let (_program, _stream, _) = open(&world);
    world.pass(20 * SECOND);
    let alarms = world.time.alarms.get();
    world.pass(3_000 * SECOND);
    let more = world.time.alarms.get() - alarms;
    assert!(more < 100, "{more} alarms");
}

#[test]
fn an_old_connection_does_not_stand_in_the_way() {
    let world = World::new();
    let program = world.program(20);
    // More than there can be at once, all within the ten seconds.
    for _ in 0..100 {
        let there = world.outside.borrow_mut().computer(NAMES[0]).listen(80);
        let stream = program.connected((NAMES[0], 80)).unwrap();
        assert_eq!(program.close(stream), Ok(()));
        world.run();
        let mut outside = world.outside.borrow_mut();
        outside.computer(NAMES[0]).tcp(there).close();
        drop(outside);
        world.pass(20);
    }
}

/// Says what a packet is, as the page writes it.
fn describe(packet: &[u8]) -> String {
    let Some(tcp) = crate::outside::read_tcp(packet) else {
        return format!("ARP, {} bytes", packet.len());
    };
    let flags = [(tcp.syn, "SYN"), (tcp.ack, "ACK"), (tcp.fin, "FIN")];
    let names = flags.iter().filter(|(is_set, _)| *is_set);
    let names: Vec<_> = names.map(|(_, name)| *name).collect();
    format!("{}, {} bytes", names.join(" and "), packet.len())
}

/// `docs/design/net.md` follows these packets.
#[test]
fn the_example_of_the_design_page_is_true() {
    let world = World::new();
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let driver = world.driver();
    let program = world.program(30);
    let request = program.connect((ROUTER, 80));
    let mut sent = Vec::new();
    let mut arrived = Vec::new();
    while driver.hears(world.net) || !arrived.is_empty() {
        assert!(request.result().is_none());
        let packets = driver.exchange(&arrived).unwrap();
        sent.push(packets.iter().map(|one| describe(one)).collect::<Vec<_>>());
        let mut outside = world.outside.borrow_mut();
        for packet in packets {
            outside.take(packet, world.time.now());
        }
        arrived = outside.packets(world.time.now(), 64);
    }
    // The library asks for the card too.
    let question = "ARP, 42 bytes";
    let expected = [
        vec![question, question],
        vec!["SYN, 66 bytes"],
        vec!["ACK, 54 bytes"],
    ];
    assert_eq!(sent, expected);
    assert!(request.result().is_some());
}
