//! What the page has said since other tests, written from it alone, have found it unclear.

use std::cell::Cell;
use std::net::Ipv4Addr;

use protocol::Error;
use protocol::network::{NO_ANSWER, NO_NETWORK, RESET, State, TIMED_OUT};
use protocol::network_cards::{self as cards, Request as FromDriver};
use smoltcp::wire::{IpProtocol, Ipv4Packet, TcpPacket};

use crate::common::{
    DRIVER, Program, READY, SECOND, World, answer, pattern, pinged, stream, written,
};
use crate::outside::{
    CARD_BYTES, NAMES, OWN, ROUTER, Tcp, card_of, good, ip_packet, tcp_packet, udp_packet,
};

/// Another computer whose packets the test makes itself.
const HAND: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 77);
const NOBODY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 200);

/// Bytes that the test sends into a connection by hand.
struct ByHand<'w> {
    world: &'w World,
    program: Program<'w>,
    stream: u64,
    /// What the other computer sends next: its number, and the one that it expects.
    usual: Tcp,
}

impl<'w> ByHand<'w> {
    /// Opens a connection from outside.
    fn open(world: &'w World) -> Self {
        // It answers only the question for its card.
        world.outside.borrow_mut().computer(HAND).is_deaf = true;
        let program = world.program(30);
        let listener = program.listen(80).unwrap();
        let mut usual = Tcp {
            from: (HAND, 5_000),
            to: (OWN, 80),
            number: 1_000,
            confirmed: 0,
            syn: true,
            ack: false,
            fin: false,
            rst: false,
            count: 0,
        };
        let give = |tcp| {
            let packet = tcp_packet((card_of(HAND), CARD_BYTES), tcp, b"");
            world.outside.borrow_mut().more.push(packet);
            world.pass(2);
        };
        give(usual);
        // The first answer gets lost, because nobody knows the card yet.
        world.pass(3 * SECOND);
        let sent = world.outside.borrow_mut().sent_tcp();
        let first = sent.iter().find(|one| one.syn && one.ack).unwrap();
        usual.confirmed = first.number.wrapping_add(1);
        (usual.number, usual.syn, usual.ack) = (1_001, false, true);
        give(usual);
        let (stream, _) = program.accepted(listener);
        world.outside.borrow_mut().sent.clear();
        Self {
            world,
            program,
            stream,
            usual,
        }
    }

    /// Sends bytes that begin at this place, and perhaps the end behind them. Returns the place
    /// up to which `net` has confirmed everything, if it says so.
    fn send(&self, place: i32, bytes: &[u8], fin: bool) -> Option<i32> {
        let number = 1_001 + place;
        let tcp = Tcp {
            number,
            fin,
            ..self.usual
        };
        let packet = tcp_packet((card_of(HAND), CARD_BYTES), tcp, bytes);
        self.world.outside.borrow_mut().more.push(packet);
        self.world.pass(2);
        let sent = self.world.outside.borrow_mut().sent_tcp();
        sent.last().map(|one| one.confirmed - 1_001)
    }
}

#[test]
fn nothing_counts_behind_the_end() {
    let world = World::new();
    let hand = ByHand::open(&world);
    assert_eq!(hand.send(0, b"abc", true), Some(4));
    assert_eq!(hand.program.get(hand.stream), Ok(b"abc".to_vec()));
    // From the end on, far behind it, over it, and with another end.
    for (place, bytes, fin) in [
        (3, "xyz", false),
        (4, "xyz", false),
        (900, "xyz", false),
        (1, "bcxyz", false),
        (0, "abcxyz", true),
        (4, "", true),
    ] {
        let confirmed = hand.send(place, bytes.as_bytes(), fin);
        assert!(confirmed.is_none_or(|one| one == 4), "{place} {bytes}");
        assert_eq!(hand.program.get(hand.stream), Ok(vec![]));
    }
    // The other direction still works.
    hand.program.put(hand.stream, b"still here");
}

#[test]
fn an_end_that_comes_too_early_is_remembered() {
    let world = World::new();
    let hand = ByHand::open(&world);
    // The end arrives, but two bytes before it are missing.
    assert_eq!(hand.send(2, b"cd", true), Some(0));
    // This lies behind the end, so nobody confirms it.
    assert_eq!(hand.send(4, b"xyz", false), None);
    assert_eq!(hand.send(0, b"ab", false), Some(4));
    assert_eq!(hand.program.get(hand.stream), Ok(b"abcd".to_vec()));
    assert_eq!(hand.send(2, b"cd", true), Some(5));
    assert_eq!(hand.program.get(hand.stream), Ok(vec![]));
}

#[test]
fn a_lost_end_can_come_again() {
    let world = World::new();
    let hand = ByHand::open(&world);
    assert_eq!(hand.send(0, b"abc", false), Some(3));
    // The end got lost, and all that the other computer says now has the number behind it.
    hand.send(4, b"", false);
    hand.send(4, b"", false);
    assert_eq!(hand.send(3, b"", true), Some(4));
    assert_eq!(hand.program.get(hand.stream), Ok(b"abc".to_vec()));
    assert_eq!(hand.program.get(hand.stream), Ok(vec![]));
}

#[test]
fn an_end_before_known_bytes_is_a_lie() {
    let world = World::new();
    let hand = ByHand::open(&world);
    assert_eq!(hand.send(5, b"fgh", false), Some(0));
    // If both counted, `net` would hand out and confirm bytes behind the end.
    hand.send(0, b"abcde", true);
    assert_eq!(hand.send(0, b"abcde", false), Some(8));
    assert_eq!(hand.program.get(hand.stream), Ok(b"abcdefgh".to_vec()));
}

#[test]
fn a_forged_end_does_no_harm() {
    let world = World::new();
    let hand = ByHand::open(&world);
    // Somebody knows the ports, but not the numbers.
    for (number, confirmed) in [(700_000, 0), (0, 5), (-900_000, -5), (0, i32::MIN)] {
        let tcp = Tcp {
            number: 1_001 + number,
            confirmed: hand.usual.confirmed.wrapping_add(confirmed),
            fin: true,
            ..hand.usual
        };
        let packet = tcp_packet((card_of(HAND), CARD_BYTES), tcp, b"");
        world.outside.borrow_mut().more.push(packet);
        world.pass(1_100);
    }
    world.outside.borrow_mut().sent.clear();
    assert_eq!(hand.send(0, b"hello", false), Some(5));
    assert_eq!(hand.program.get(hand.stream), Ok(b"hello".to_vec()));
}

impl ByHand<'_> {
    /// Sends a packet in which so many bytes have room, and returns what `net` sends then.
    fn say(&self, tcp: Tcp, room: u16) -> Vec<Tcp> {
        let mut packet = tcp_packet((card_of(HAND), CARD_BYTES), tcp, b"");
        let mut segment = TcpPacket::new_unchecked(&mut packet[34..]);
        segment.set_window_len(room);
        segment.fill_checksum(&HAND.into(), &OWN.into());
        self.world.outside.borrow_mut().more.push(packet);
        self.world.pass(2);
        self.world.outside.borrow_mut().sent_tcp()
    }
}

#[test]
fn only_the_right_number_breaks_off() {
    let world = World::new();
    let hand = ByHand::open(&world);
    let rst = |place: i32| Tcp {
        number: 1_001 + place,
        confirmed: 0,
        ack: false,
        rst: true,
        ..hand.usual
    };
    // Bytes that nobody has read, and some behind a hole, do not change what comes next.
    assert_eq!(hand.send(0, b"abc", false), Some(3));
    assert_eq!(hand.program.get(hand.stream), Ok(b"abc".to_vec()));
    assert_eq!(hand.send(3, b"de", false), Some(5));
    assert_eq!(hand.send(7, b"hi", false), Some(5));
    // Outside of the window, there is no answer.
    for place in [4, 0, -1, 5 + 65_533, 200_000, i32::MIN] {
        assert_eq!(hand.say(rst(place), 0), [], "{place}");
    }
    // Inside of it, `net` asks once more, but at most once each second.
    for place in [6, 7, 9, 5 + 65_532] {
        let [answer] = hand.say(rst(place), 0)[..] else {
            panic!("no answer to {place}");
        };
        assert!(answer.ack && !answer.rst && answer.count == 0);
        assert_eq!(
            (answer.confirmed, answer.number),
            (1_006, hand.usual.confirmed)
        );
        assert_eq!(hand.say(rst(place), 0), []);
        world.pass(1_000);
    }
    hand.program.put(hand.stream, b"still open");
    world.run();
    world.outside.borrow_mut().sent.clear();
    // The right one.
    assert_eq!(hand.say(rst(5), 0), []);
    assert_eq!(hand.program.get(hand.stream), Ok(b"de".to_vec()));
    assert_eq!(hand.program.get(hand.stream), Err(RESET));
}

#[test]
fn the_end_waits_for_room() {
    // The message about new room arrives, or the question finds some.
    for is_told in [true, false] {
        let world = World::new();
        let hand = ByHand::open(&world);
        let start = hand.usual.confirmed;
        hand.program.put(hand.stream, b"last");
        world.run();
        world.outside.borrow_mut().sent.clear();
        let taken = Tcp {
            confirmed: start.wrapping_add(4),
            ..hand.usual
        };
        assert_eq!(hand.say(taken, 0), []);
        assert_eq!(hand.program.finish(hand.stream), Ok(()));
        world.run();
        assert_eq!(world.outside.borrow_mut().sent_tcp(), []);
        // As long as the other computer answers, this has no limit.
        for _ in 0..20 {
            world.pass(15 * SECOND);
            let [question] = world.outside.borrow_mut().sent_tcp()[..] else {
                panic!("no question");
            };
            assert!(question.fin && question.ack && question.count == 0);
            assert_eq!(question.number, taken.confirmed);
            assert_eq!(hand.say(taken, 0), []);
        }
        let done = Tcp {
            confirmed: taken.confirmed.wrapping_add(1),
            ..taken
        };
        if is_told {
            let sent = hand.say(taken, 1);
            assert!(matches!(sent[..], [Tcp { fin: true, .. }]), "{sent:?}");
        }
        assert_eq!(hand.say(done, 100), []);
        world.pass(100 * SECOND);
        assert_eq!(world.outside.borrow_mut().sent_tcp(), []);
        // The other direction still works, and then all is over.
        let last = Tcp { fin: true, ..done };
        assert_eq!(hand.say(last, 100).len(), 1);
        assert_eq!(hand.program.get(hand.stream), Ok(vec![]));
    }
}

#[test]
fn an_end_without_room_gets_no_answer_for_ever() {
    let world = World::new();
    let hand = ByHand::open(&world);
    assert_eq!(hand.say(hand.usual, 0), []);
    assert_eq!(hand.program.finish(hand.stream), Ok(()));
    let reading = hand.program.read(hand.stream, 1);
    world.pass(60 * SECOND - 10);
    assert_eq!(hand.program.bytes(&reading), None);
    world.pass(20);
    assert_eq!(hand.program.bytes(&reading), Some(Err(TIMED_OUT)));
}

#[test]
fn news_in_a_late_packet_are_not_lost() {
    // The other computer confirms bytes in a packet that comes twice. The library drops that one.
    // What confirms the same or less then is no repeated confirmation.
    for behind in [0, 100] {
        let world = World::new();
        let hand = ByHand::open(&world);
        let start = hand.usual.confirmed;
        assert_eq!(hand.send(0, b"abc", false), Some(3));
        let after = |number, place| Tcp {
            number,
            confirmed: start.wrapping_add(place),
            ..hand.usual
        };
        assert_eq!(hand.say(after(1_004, 0), 200), []);
        // Without a program that waits for room, both go out at once.
        hand.program.put(hand.stream, &pattern(1, 200));
        world.run();
        world.outside.borrow_mut().sent.clear();
        let mut late = tcp_packet((card_of(HAND), CARD_BYTES), after(1_001, 100), b"abc");
        let mut segment = TcpPacket::new_unchecked(&mut late[34..]);
        segment.set_window_len(200);
        segment.fill_checksum(&HAND.into(), &OWN.into());
        world.outside.borrow_mut().more.push(late);
        world.pass(2);
        world.outside.borrow_mut().sent.clear();
        for _ in 0..4 {
            hand.say(after(1_004, 100 - behind), 200);
        }
        world.outside.borrow_mut().sent.clear();
        world.pass(5 * SECOND);
        // Nothing that has arrived comes again.
        let sent = world.outside.borrow_mut().sent_tcp();
        assert!(!sent.is_empty());
        for one in sent {
            let place = one.number.wrapping_sub(start);
            assert!(place >= 100 && one.count <= 100, "{one:?}");
        }
    }
}

#[test]
fn early_repeats_know_the_news() {
    let world = World::new();
    let hand = ByHand::open(&world);
    let start = hand.usual.confirmed;
    assert_eq!(hand.say(hand.usual, 100), []);
    hand.program.put(hand.stream, &pattern(1, 300));
    world.run();
    let sent = world.outside.borrow_mut().sent_tcp();
    assert!(matches!(sent[..], [Tcp { count: 100, .. }]), "{sent:?}");
    // Bytes in between are no repeated confirmation, but `net` confirms them from then on.
    let mut packet = tcp_packet((card_of(HAND), CARD_BYTES), hand.usual, b"news");
    let mut segment = TcpPacket::new_unchecked(&mut packet[34..]);
    segment.set_window_len(100);
    segment.fill_checksum(&HAND.into(), &OWN.into());
    world.outside.borrow_mut().more.push(packet);
    world.pass(2);
    world.outside.borrow_mut().sent.clear();
    let later = Tcp {
        number: 1_005,
        ..hand.usual
    };
    for count in 1..6 {
        let sent = hand.say(later, 100);
        if count != 3 {
            assert_eq!(sent, [], "{count}");
            continue;
        }
        let [again] = sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!((again.number, again.count), (start, 100));
        assert_eq!(again.confirmed, 1_005);
    }
    // The rest comes as soon as there is room, and nothing waits for a timer.
    for place in [100, 200] {
        let tcp = Tcp {
            confirmed: start.wrapping_add(place),
            ..later
        };
        let sent = hand.say(tcp, 100);
        assert!(matches!(sent[..], [Tcp { count: 100, .. }]), "{sent:?}");
    }
}

#[test]
fn a_refusal_has_the_start_of_the_packet() {
    let world = World::new();
    // It knows the card of the router already.
    let program = world.program(20);
    let request = program.ping(ROUTER, 8, 1_000);
    world.run();
    assert!(pinged(&request).unwrap().is_ok());
    for size in [0, 1, 100, 1_400] {
        world.outside.borrow_mut().sent.clear();
        let text = pattern(7, size);
        let cards = (card_of(ROUTER), CARD_BYTES);
        let mut packet = udp_packet(cards, (ROUTER, 9), (OWN, 99), &text);
        // A number, which the library forgets.
        let mut inner = Ipv4Packet::new_checked(&mut packet[14..]).unwrap();
        inner.set_ident(0x1234);
        inner.fill_checksum();
        world.outside.borrow_mut().more.push(packet.clone());
        world.run();
        let outside = world.outside.borrow();
        let [refusal] = &outside.sent[..] else {
            panic!("{size}: {:?}", outside.sent);
        };
        let ip = Ipv4Packet::new_checked(&refusal[14..]).unwrap();
        assert!(ip.verify_checksum());
        assert_eq!(ip.next_header(), IpProtocol::Icmp);
        let icmp = smoltcp::wire::Icmpv4Packet::new_checked(ip.payload()).unwrap();
        assert!(icmp.verify_checksum());
        // Together with its headers it has at most 576 bytes.
        let count = (packet.len() - 14).min(548);
        assert_eq!(icmp.data(), &packet[14..14 + count]);
        assert_eq!(refusal.len(), 14 + 28 + count);
    }
    // Also with the longest options that there can be.
    world.outside.borrow_mut().sent.clear();
    let mut packet = vec![0x4f, 0, 0, 68, 9, 9, 0, 0, 64, 99, 0, 0];
    packet.extend(ROUTER.octets());
    packet.extend(OWN.octets());
    packet.extend([1; 40]);
    packet.extend(*b"8 bytes!");
    Ipv4Packet::new_checked(&mut packet[..])
        .unwrap()
        .fill_checksum();
    let mut frame = ip_packet(
        (card_of(ROUTER), CARD_BYTES),
        (ROUTER, OWN),
        IpProtocol::Udp,
        &[],
    );
    frame.truncate(14);
    frame.extend(&packet);
    world.outside.borrow_mut().more.push(frame);
    world.run();
    let outside = world.outside.borrow();
    assert_eq!(outside.sent.len(), 1);
    assert_eq!(outside.sent[0][14 + 28..], packet);
}

#[test]
fn a_driver_is_no_client() {
    let world = World::new();
    for number in 11..14 {
        world.make_driver(number);
    }
    // `World::new` has asked for the state already, as one more program.
    for number in 0..31 {
        world.program(100 + number).buffer();
    }
    let program = world.program(200);
    let asked = program.ask(protocol::network::Request::Buffer);
    assert_eq!(asked.unwrap_err(), Error::LimitReached);
    let asked = program.ask(protocol::network::Request::Describe);
    assert_eq!(asked, Err(Error::LimitReached));
    // And the other way round.
    assert_eq!(
        world.driver().ask(FromDriver::Describe),
        Ok(cards::Answer::Describe {
            version: cards::VERSION
        })
    );
}

#[test]
fn one_silent_name_server_is_enough_for_timed_out() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|question| {
        if question.server == NAMES[1] {
            return vec![];
        }
        vec![question.reply(5, &[])]
    });
    let program = world.program(20);
    let request = program.look_up("example.org");
    world.pass(9_999);
    assert_eq!(program.found(&request), None);
    world.pass(1);
    assert_eq!(program.found(&request), Some(Err(TIMED_OUT)));

    // If the silent one refuses later, all have answered.
    let mut count = 0;
    world.outside.borrow_mut().names = Box::new(move |question| {
        count += 1;
        if count == 1 {
            return vec![];
        }
        vec![question.reply(5, &[])]
    });
    let request = program.look_up("example.org");
    world.pass(2 * SECOND);
    assert_eq!(program.found(&request), Some(Err(NO_ANSWER)));
}

#[test]
fn somebody_finishes_while_another_one_writes() {
    let world = World::new();
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    assert_eq!(program.let_in(stream, 21), Ok(()));
    let other = world.program(21);
    // The router does not read, so at some time nothing more fits.
    let bytes = pattern(1, 65_535);
    let mut taken = 0;
    let waiting = loop {
        let request = other.write(stream, &bytes);
        world.pass(200);
        match written(&request) {
            Some(count) => taken += count.unwrap(),
            None => break request,
        }
    };
    assert_eq!(program.finish(stream), Ok(()));
    assert_eq!(written(&waiting), Some(Err(Error::NotAllowed)));
    // What it has taken before still arrives.
    let mut got = 0;
    for _ in 0..500 {
        got += world
            .outside
            .borrow_mut()
            .computer(ROUTER)
            .receive(there)
            .len();
        world.pass(20);
    }
    assert_eq!(got, taken);
}

#[test]
fn an_error_ends_a_write_that_waits() {
    let world = World::new();
    let there = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    let waiting = loop {
        let request = program.write(stream, &[1; 65_535]);
        world.pass(200);
        if written(&request).is_none() {
            break request;
        }
    };
    world
        .outside
        .borrow_mut()
        .computer(ROUTER)
        .tcp(there)
        .abort();
    world.run();
    assert_eq!(written(&waiting), Some(Err(protocol::network::RESET)));
}

#[test]
fn without_an_address_a_missing_cable_shows_at_once() {
    let world = World::without_card();
    world.outside.borrow_mut().dhcp = Box::new(|_| vec![]);
    world.start_driver(DRIVER);
    world.run();
    assert_eq!(world.state(), State::NoAddress);
    let cable = FromDriver::Cable { has_cable: false };
    world.driver().ask(cable).unwrap();
    assert_eq!(world.state(), State::NoCable);
}

#[test]
fn only_what_is_unread_now_counts() {
    let world = World::new();
    let program = world.program(20);
    let port = Cell::new(80);
    let connect = || {
        port.set(port.get() + 1);
        let there = world
            .outside
            .borrow_mut()
            .computer(ROUTER)
            .listen(port.get());
        let stream = program.connected((ROUTER, port.get()))?;
        world
            .outside
            .borrow_mut()
            .computer(ROUTER)
            .send(there, &pattern(3, 65_535));
        world.pass(50);
        world
            .outside
            .borrow_mut()
            .computer(ROUTER)
            .tcp(there)
            .abort();
        world.run();
        Ok(stream)
    };
    let streams: Vec<_> = (0..16).map(|_| connect().unwrap()).collect();
    assert_eq!(connect(), Err(Error::LimitReached));
    // One byte less is less than the limit.
    let reading = program.read(streams[0], 1);
    assert_eq!(program.bytes(&reading), Some(Ok(pattern(3, 1))));
    let last = connect().unwrap();
    assert_eq!(connect(), Err(Error::LimitReached));
    // What is left is still right.
    let mut rest = Vec::new();
    while rest.len() < 65_534 {
        let reading = program.read(streams[0], 9_000);
        rest.extend(program.bytes(&reading).unwrap().unwrap());
    }
    assert_eq!(rest, pattern(3, 65_535)[1..]);
    assert_eq!(program.get(last).map(|bytes| bytes.len()), Ok(65_535));
}

#[test]
fn a_connection_can_end_before_somebody_accepts_it() {
    let world = World::new();
    let program = world.program(20);
    let listener = program.listen(80).unwrap();
    let there = {
        let mut outside = world.outside.borrow_mut();
        outside.computer(ROUTER).connect((OWN, 80), 5_000)
    };
    world.run();
    world
        .outside
        .borrow_mut()
        .computer(ROUTER)
        .send(there, b"early");
    world.run();
    world.driver().ask(FromDriver::Gone).unwrap();
    let (stream, _) = program.accepted(listener);
    assert_eq!(program.get(stream), Ok(b"early".to_vec()));
    assert_eq!(program.get(stream), Err(NO_NETWORK));
}

// The clock.

/// Ends the clock, and lets much time pass, in which others ask something.
fn without_clock(world: &World) {
    world.end_clock();
    for _ in 0..5 {
        world.pass(100 * SECOND);
        world.state();
    }
}

#[test]
fn a_new_clock_gives_everybody_the_full_time() {
    let world = World::new();
    world.outside.borrow_mut().names = Box::new(|_| vec![]);
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let programs: Vec<_> = (20..24).map(|one| world.program(one)).collect();
    let open = programs[3].connected((ROUTER, 80)).unwrap();
    let connecting = programs[0].connect((NOBODY, 80));
    let looking = programs[1].look_up("example.org");
    let pinging = programs[2].ping(NOBODY, 8, 4_000);
    // The router says nothing more, so these bytes wait for a confirmation.
    world.outside.borrow_mut().computer(ROUTER).is_deaf = true;
    programs[3].put(open, b"lost");
    let reading = programs[3].read(open, 1);
    world.pass(3 * SECOND);

    without_clock(&world);
    assert_eq!(stream(&connecting), None);
    assert_eq!(programs[1].found(&looking), None);
    assert_eq!(pinged(&pinging), None);
    assert_eq!(programs[3].bytes(&reading), None);

    world.start_clock();
    world.state();
    world.pass(3_990);
    assert_eq!(pinged(&pinging), None);
    world.pass(20);
    assert_eq!(pinged(&pinging), Some(Err(TIMED_OUT)));
    world.pass(5_980);
    assert_eq!(programs[1].found(&looking), None);
    world.pass(20);
    assert_eq!(programs[1].found(&looking), Some(Err(TIMED_OUT)));
    world.pass(19_980);
    assert_eq!(stream(&connecting), None);
    world.pass(20);
    assert_eq!(stream(&connecting), Some(Err(TIMED_OUT)));
    world.pass(29_980);
    assert_eq!(programs[3].bytes(&reading), None);
    world.pass(20);
    assert_eq!(programs[3].bytes(&reading), Some(Err(TIMED_OUT)));
}

#[test]
fn a_new_clock_gives_the_address_the_full_time() {
    let world = World::without_card();
    let tell = |asked: &_| {
        let mut told = good(asked);
        told.seconds = Some(1_000);
        vec![told.packet()]
    };
    world.outside.borrow_mut().dhcp = Box::new(tell);
    world.start_driver(DRIVER);
    world.run();
    world.pass(400 * SECOND);
    let count = world.outside.borrow().asked.len();
    without_clock(&world);
    world.pass(1_000 * SECOND);
    assert_eq!(world.state(), State::Ready(READY));
    assert_eq!(world.outside.borrow().asked.len(), count);

    // Nobody knows how much time is left, so `net` asks the server at once.
    world.start_clock();
    world.state();
    world.run();
    let last = world.outside.borrow().asked.last().cloned().unwrap();
    assert_eq!(world.outside.borrow().asked.len(), count + 1);
    assert_eq!((last.to, last.client), (ROUTER, OWN));

    // The same without a server that answers.
    world.outside.borrow_mut().dhcp = Box::new(|_| vec![]);
    without_clock(&world);
    world.start_clock();
    world.state();
    world.pass(999 * SECOND);
    assert_eq!(world.state(), State::Ready(READY));
    world.pass(2 * SECOND);
    assert_eq!(world.state(), State::NoAddress);
}

#[test]
fn a_new_clock_gives_the_cable_the_full_time() {
    let world = World::new();
    let cable = FromDriver::Cable { has_cable: false };
    world.driver().ask(cable).unwrap();
    world.pass(3 * SECOND);
    without_clock(&world);
    assert_eq!(world.state(), State::Ready(READY));
    world.start_clock();
    world.state();
    world.pass(4_990);
    assert_eq!(world.state(), State::Ready(READY));
    world.pass(20);
    assert_eq!(world.state(), State::NoCable);
}

#[test]
fn a_ping_is_measured_without_a_clock() {
    let world = World::new();
    let program = world.program(20);
    // So that both know their cards.
    let request = program.ping(ROUTER, 8, 1_000);
    world.run();
    assert!(pinged(&request).unwrap().is_ok());
    without_clock(&world);
    world.driver().is_busy.set(true);
    let request = program.ping(ROUTER, 8, 1_000);
    let packets = world.driver().exchange(&[]).unwrap();
    for packet in packets {
        world.outside.borrow_mut().take(packet, world.time.now());
    }
    world.pass(7);
    assert!(answer(&request).is_none());
    world.driver().is_busy.set(false);
    world.run();
    assert_eq!(pinged(&request), Some(Ok(7_000)));
}
