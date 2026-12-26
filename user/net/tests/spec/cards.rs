//! Protocol 18: the driver, its card and its cable.

use crate::judge::card_of;
use crate::lan::{ALIVE, CARD, FRIEND, OWN, Offer, STRANGER, arp_question, echo, text};
use crate::wire::Body;
use crate::world::{
    ARRIVED, CABLE, CARD_BUFFER, CARD_GONE, CARD_INFO, CARD_LISTEN, DRIVER, EXCHANGE, EXISTS,
    LIMIT, NO_NETWORK, NOT_ALLOWED, NOT_FOUND, UNKNOWN, World, mac_word, ready, wrong,
};

fn card() -> u64 {
    mac_word(CARD)
}

#[test]
fn what_every_protocol_has() {
    let world = World::without_card();
    let driver = world.program(DRIVER);
    assert_eq!(driver.ask(0x12_0000, [0; 4]), Ok([18, 1, 0, 0]));
    let first = driver.ask(CARD_BUFFER, [0; 4]).unwrap();
    assert_eq!(first[1..], [64, 0, 0]);
    assert_eq!(driver.ask(CARD_BUFFER, [0; 4]), Ok(first));
    for operation in (2..16).chain(21..40).chain([0xffff]) {
        let answer = driver.ask(0x12_0000 + operation, [1; 4]);
        assert_eq!(answer, Err(UNKNOWN), "operation {operation}");
    }
}

#[test]
fn words_that_are_not_used() {
    let world = World::new();
    let driver = world.program(DRIVER);
    let used = [
        (0x12_0000, 0, [0; 4]),
        (CARD_BUFFER, 0, [0; 4]),
        (CARD_LISTEN, 0, [0; 4]),
        // The other words are wrong too, but this counts first.
        (ARRIVED, 3, [0, 2, 0, 0]),
        (CARD_GONE, 0, [0; 4]),
        (CABLE, 1, [2, 0, 0, 0]),
        (EXCHANGE, 2, [65, 65, 0, 0]),
    ];
    for (label, count, words) in used {
        for place in count..4 {
            for value in [1, 1 << 63] {
                let mut words = words;
                words[place] = value;
                assert_eq!(driver.ask(label, words), Err(wrong(0)), "{label:x}");
            }
        }
    }
    // Nothing has happened to the card.
    assert_eq!(world.state()[0], 3);
}

#[test]
fn a_notification_that_works() {
    let world = World::without_card();
    let driver = world.program(DRIVER);
    assert_eq!(driver.ask(CARD_LISTEN, [0; 4]), Err(wrong(5)));
    let other = world.net.capability();
    let answer = driver.send(CARD_LISTEN, [0; 4], Some(other));
    assert_eq!(answer.now(), Err(wrong(5)));
    assert_eq!(world.net.held(other), 0);
    // Such a request makes nobody ready.
    driver.ask(CARD_BUFFER, [0; 4]).unwrap();
    let words = [card(), 1, 1_514, 0];
    assert_eq!(driver.ask(ARRIVED, words), Err(NOT_ALLOWED));

    let first = world.net.notification();
    assert_eq!(
        driver.send(CARD_LISTEN, [0; 4], Some(first)).now(),
        Ok([0; 4])
    );
    assert_eq!(world.net.signals(first), 1);
    let answer = driver.send(CARD_LISTEN, [0; 4], Some(other));
    assert_eq!(answer.now(), Err(wrong(5)));
    assert_eq!(world.net.held(first), 1, "an older one stays");
    let second = world.net.notification();
    assert_eq!(
        driver.send(CARD_LISTEN, [0; 4], Some(second)).now(),
        Ok([0; 4])
    );
    assert_eq!(world.net.signals(second), 1);
    assert_eq!(world.net.held(first), 0);
    // DHCP has something to say, and only the new one hears it.
    assert_eq!(driver.ask(ARRIVED, words), Ok([1, 0, 0, 0]));
    world.run();
    assert_eq!(world.net.signals(first), 1);
    assert_eq!(world.net.signals(second), 2);
}

#[test]
fn four_drivers() {
    let world = World::without_card();
    let drivers: Vec<_> = (11..15).map(|number| world.make_driver(number)).collect();
    let fifth = world.program(15);
    let more = world.net.notification();
    let listen = || fifth.send(CARD_LISTEN, [0; 4], Some(more)).now();
    assert_eq!(listen(), Err(LIMIT));
    // Those that are there can send another one.
    let again = world.program(14).send(CARD_LISTEN, [0; 4], Some(more));
    assert_eq!(again.now(), Ok([0; 4]));
    world.end(drivers[1].number);
    assert_eq!(listen(), Ok([0; 4]));
}

#[test]
fn what_an_offer_must_say() {
    let world = World::without_card();
    let driver = world.program(DRIVER);
    let offer = |words| driver.ask(ARRIVED, words);
    for number in [0, 1 << 48, u64::MAX, 1 << 40, 0x0152_0000_0001] {
        assert_eq!(offer([number, 2, 0, 0]), Err(wrong(1)), "{number:x}");
    }
    assert_eq!(offer([card(), 2, 0, 0]), Err(wrong(2)));
    for size in [0, 589, 1_515, u64::MAX] {
        assert_eq!(offer([card(), 1, size, 0]), Err(wrong(3)), "{size}");
    }
    // It needs both the Notification and the buffer.
    assert_eq!(offer([card(), 1, 1_514, 0]), Err(NOT_ALLOWED));
    driver.ask(CARD_BUFFER, [0; 4]).unwrap();
    assert_eq!(offer([card(), 1, 1_514, 0]), Err(NOT_ALLOWED));
    let other = world.program(DRIVER + 1);
    let notification = world.net.notification();
    let listen = other.send(CARD_LISTEN, [0; 4], Some(notification));
    assert_eq!(listen.now(), Ok([0; 4]));
    assert_eq!(other.ask(ARRIVED, [card(), 1, 1_514, 0]), Err(NOT_ALLOWED));
    let listen = driver.send(CARD_LISTEN, [0; 4], Some(notification));
    assert_eq!(listen.now(), Ok([0; 4]));
    assert_eq!(world.state(), [0; 4]);
    assert_eq!(offer([card(), 1, 1_514, 0]), Ok([1, 0, 0, 0]));
    assert_eq!(offer([card(), 1, 1_514, 0]), Err(EXISTS));
    assert_eq!(offer([card(), 1, 589, 0]), Err(wrong(3)));
}

#[test]
fn the_edges_of_an_offer() {
    for (number, size) in [(1, 590), (0xfeff_ffff_ffff, 1_514), (card(), 1_000)] {
        let world = World::without_card();
        world.make_driver(DRIVER);
        let driver = world.program(DRIVER);
        let answer = driver.ask(ARRIVED, [number, 0, size, 0]);
        assert_eq!(answer, Ok([1, 0, 0, 0]));
        assert_eq!(world.state(), [1, 0, 0, 0]);
        assert_eq!(driver.ask(CARD_INFO, [0; 4]), Ok([number, 0, 0, 0]));
    }
}

#[test]
fn no_card_without_random() {
    let world = World::alone();
    world.start_clock();
    let driver = world.make_driver(DRIVER);
    let program = world.program(DRIVER);
    let offer = || program.ask(ARRIVED, [card(), 1, 1_514, 0]);
    for _ in 0..3 {
        assert_eq!(offer(), Ok([0; 4]));
        assert_eq!(world.state(), [0; 4]);
        assert_eq!(program.ask(CARD_INFO, [0; 4]), Err(NO_NETWORK));
        assert_eq!(world.exchange(&driver, &[]), Err(NOT_FOUND));
        world.pass(1_000);
    }
    world.start_random(5);
    assert_eq!(offer(), Ok([1, 0, 0, 0]));
    world.use_driver(driver);
    assert_eq!(world.state(), [2, 0, 0, 0]);
    world.run();
    assert_eq!(world.state(), ready(&Offer::new()));
}

#[test]
fn one_card_at_a_time() {
    let world = World::new();
    let second = world.make_driver(DRIVER + 1);
    let other = world.program(DRIVER + 1);
    let offer = || other.ask(ARRIVED, [0x0200_0000_0009, 1, 1_514, 0]);
    assert_eq!(offer(), Ok([0; 4]));
    assert_eq!(world.state()[0], 3);
    // The other one has no card, whatever it asks.
    assert_eq!(world.exchange(&second, &[]), Err(NOT_FOUND));
    assert_eq!(other.ask(CARD_GONE, [0; 4]), Err(NOT_FOUND));
    assert_eq!(other.ask(CABLE, [0; 4]), Err(NOT_FOUND));
    assert_eq!(world.state()[0], 3);
    world.card_gone();
    assert_eq!(world.state(), [0; 4]);
    assert_eq!(offer(), Ok([1, 0, 0, 0]));
    assert_eq!(world.state(), [2, 0, 0, 0]);
    // Now the first one gets nothing.
    let first = world.program(DRIVER);
    assert_eq!(first.ask(ARRIVED, [card(), 1, 1_514, 0]), Ok([0; 4]));
    assert_eq!(first.ask(EXCHANGE, [0, 64, 0, 0]), Err(NOT_FOUND));
}

#[test]
fn requests_without_a_card() {
    let world = World::without_card();
    let driver = world.program(DRIVER);
    assert_eq!(driver.ask(CARD_GONE, [0; 4]), Err(NOT_FOUND));
    assert_eq!(driver.ask(CABLE, [2, 0, 0, 0]), Err(wrong(1)));
    assert_eq!(driver.ask(CABLE, [1, 0, 0, 0]), Err(NOT_FOUND));
    for (words, answer) in [
        ([65, 65, 0, 0], wrong(1)),
        ([u64::MAX, 0, 0, 0], wrong(1)),
        ([64, 65, 0, 0], wrong(2)),
        ([0, u64::MAX, 0, 0], wrong(2)),
        ([64, 64, 0, 0], NOT_FOUND),
        ([0, 0, 0, 0], NOT_FOUND),
    ] {
        assert_eq!(driver.ask(EXCHANGE, words), Err(answer), "{words:?}");
    }
    assert_eq!(driver.ask(CARD_INFO, [0; 4]), Err(NO_NETWORK));
}

/// Lets `net` learn the card of the stranger, so that later answers need no question.
fn introduce(world: &World) {
    world.give(&echo(STRANGER, OWN, [1, 1, 0, 0], b"first"));
    world.take();
}

#[test]
fn an_answer_comes_in_the_same_exchange() {
    let world = World::new();
    introduce(&world);
    let driver = world.driver();
    let question = echo(STRANGER, OWN, [1, 1, 0, 1], b"second").bytes();
    world.judge().arrives(&question);
    let sent = world.exchange(&driver, &[question]).unwrap();
    assert_eq!(sent.len(), 1);
    world.judge().sends(&sent[0], 0);
    let question = arp_question(FRIEND, OWN).bytes();
    world.judge().arrives(&question);
    let sent = world.exchange(&driver, &[question]).unwrap();
    assert_eq!(sent.len(), 1);
    world.judge().sends(&sent[0], 0);
}

#[test]
fn the_driver_says_how_many_it_can_send() {
    let world = World::new();
    introduce(&world);
    let driver = world.driver();
    let questions: Vec<_> = (0..5)
        .map(|number| echo(STRANGER, OWN, [1, 1, 0, number], b"abc").bytes())
        .collect();
    for question in &questions {
        world.judge().arrives(question);
    }
    driver.room.set(0);
    assert_eq!(world.exchange(&driver, &questions), Ok(Vec::new()));
    assert!(driver.has_more.get());
    let mut sent = Vec::new();
    for (room, has_more) in [(1, true), (2, true), (2, false), (64, false)] {
        driver.room.set(room);
        let packets = world.exchange(&driver, &[]).unwrap();
        assert_eq!(packets.len() as u64, if room == 64 { 0 } else { room });
        assert_eq!(driver.has_more.get(), has_more, "with room for {room}");
        sent.extend(packets);
    }
    // Each question has one answer, and in this order.
    for (number, packet) in (0..).zip(sent) {
        let frame = world.judge().sends(&packet, 0);
        assert_eq!(frame.icmp().unwrap().rest, [1, 1, 0, number]);
    }
}

#[test]
fn a_wrong_length_costs_one_packet() {
    let world = World::new();
    introduce(&world);
    let largest = echo(STRANGER, OWN, [9, 9, 0, 1], &text(1, 1_472)).bytes();
    assert_eq!(largest.len(), 1_514);
    let mut longer = echo(STRANGER, OWN, [9, 9, 0, 2], &text(2, 1_472)).bytes();
    longer.push(0);
    let mut shorter = echo(STRANGER, OWN, [9, 9, 0, 3], b"").bytes();
    shorter.truncate(13);
    let small = echo(STRANGER, OWN, [9, 9, 0, 4], b"x").bytes();
    let just_ethernet = small[..14].to_vec();
    let packets = [
        longer,
        largest,
        shorter,
        Vec::new(),
        vec![7; 65_535],
        just_ethernet,
        small,
    ];
    {
        let mut lan = world.lan();
        for packet in &packets {
            lan.send_bytes(world.now(), packet.clone(), None);
        }
    }
    world.run();
    let answers = world.take();
    let answers: Vec<_> = answers.iter().filter_map(|frame| frame.icmp()).collect();
    let numbers: Vec<_> = answers.iter().map(|icmp| icmp.rest[3]).collect();
    assert_eq!(numbers, [1, 4]);
}

#[test]
fn sixty_four_packets_at_once() {
    let world = World::new();
    introduce(&world);
    let driver = world.driver();
    let questions: Vec<_> = (0..64)
        .map(|number| echo(STRANGER, OWN, [3, 3, 0, number], &text(9, 700)).bytes())
        .collect();
    for question in &questions {
        world.judge().arrives(question);
    }
    let mut sent = world.exchange(&driver, &questions).unwrap();
    while driver.has_more.get() {
        sent.extend(world.exchange(&driver, &[]).unwrap());
    }
    // Packets can be lost, but what is sent is right, and nothing comes twice.
    assert!(!sent.is_empty());
    for packet in &sent {
        world.judge().sends(packet, 0);
    }
}

#[test]
fn packets_stay_in_the_buffer() {
    let world = World::new();
    introduce(&world);
    let driver = world.driver();
    let question = echo(STRANGER, OWN, [1, 1, 0, 1], b"stay").bytes();
    let sent = world.exchange(&driver, &[question]).unwrap();
    let place = |index: u64| {
        let mut bytes = vec![0; 2_048];
        driver.buffer.read(2_048 * index, &mut bytes).unwrap();
        bytes
    };
    let before = place(64);
    assert_eq!(before[16..16 + sent[0].len()], sent[0]);
    let program = world.program(20);
    let waiting = program.ping(FRIEND, 100, 1_000);
    assert!(waiting.waits());
    assert_eq!(place(64), before);
}

#[test]
fn a_network_with_small_packets() {
    let world = World::without_card();
    world.start_driver(590);
    world.run();
    assert_eq!(world.state()[0], 3);
    // The judge checks that `net` says 536 in its first segment, and sends no larger packet.
    let program = world.program(20);
    let (stream, flow) = program.opened();
    let bytes = text(3, 20_000);
    program.put(stream, &bytes);
    assert_eq!(world.peer(flow).got, bytes);
    world.sends(flow, &bytes);
    assert_eq!(program.get_all(stream), bytes);
    let ping = program.ping(FRIEND, 548, 1_000);
    world.run();
    assert!(ping.one().is_ok());
    let frames = world.take();
    let longest = frames.iter().map(|frame| frame.bytes().len()).max();
    assert_eq!(longest, Some(590));
}

#[test]
fn how_much_went_through_the_card() {
    let world = World::without_card();
    let driver = world.make_driver(DRIVER);
    let program = world.program(DRIVER);
    let info = || program.ask(CARD_INFO, [0; 4]).unwrap();
    let words = [card(), 1, 1_514, 0];
    program.ask(ARRIVED, words).unwrap();
    assert_eq!(info(), [card(), 0, 0, 0]);
    let first = world.exchange(&driver, &[]).unwrap();
    assert_eq!(first.len(), 1);
    let mut sent = first[0].len() as u64;
    assert_eq!(info(), [card(), 0, sent, 0]);
    let mut arrived = 0;
    for length in [60, 1_514, 14] {
        // What it is does not matter.
        let packet = vec![0x11; length];
        arrived += length as u64;
        let answers = world.exchange(&driver, &[packet]).unwrap();
        sent += answers.iter().map(Vec::len).sum::<usize>() as u64;
        assert_eq!(info(), [card(), arrived, sent, 0]);
    }
    world.use_driver(driver);
    world.card_gone();
    assert_eq!(program.ask(CARD_INFO, [0; 4]), Err(NO_NETWORK));
    program.ask(ARRIVED, words).unwrap();
    assert_eq!(info(), [card(), 0, 0, 0], "it counts from the arrival on");
}

#[test]
fn a_card_that_comes_without_a_cable() {
    let world = World::without_card();
    let driver = world.make_driver(DRIVER);
    let program = world.program(DRIVER);
    program.ask(ARRIVED, [card(), 0, 1_514, 0]).unwrap();
    world.judge().has_cable = false;
    world.use_driver(driver);
    for _ in 0..20 {
        assert_eq!(world.state(), [1, 0, 0, 0]);
        assert_eq!(world.exchange(&world.driver(), &[]), Ok(Vec::new()));
        world.pass(1_000);
    }
    world.cable(true);
    assert_eq!(world.state(), ready(&Offer::new()));
    // To say it again changes nothing.
    let client = world.program(20);
    let (stream, _) = client.opened();
    world.cable(true);
    client.put(stream, b"still there");
}

#[test]
fn another_driver_takes_over() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    world.judge().place = None;
    world.end(DRIVER);
    assert_eq!(world.state(), [0; 4]);
    assert_eq!(program.get(stream), Err(NO_NETWORK));
    let other = world.make_driver(77);
    let answer = world.program(77).ask(ARRIVED, [card(), 1, 1_514, 0]);
    assert_eq!(answer, Ok([1, 0, 0, 0]));
    world.use_driver(other);
    assert_eq!(world.state(), [2, 0, 0, 0]);
    world.run();
    assert_eq!(world.state(), ready(&Offer::new()));
    let (stream, flow) = program.open(FRIEND, 81, ALIVE);
    program.put(stream, b"new");
    assert_eq!(world.peer(flow).got, b"new");
}

#[test]
fn packets_for_other_cards() {
    let world = World::new();
    introduce(&world);
    let mut frame = echo(STRANGER, OWN, [1, 1, 0, 7], b"not for you");
    frame.to = card_of(FRIEND);
    world.give(&frame);
    // A number for groups.
    frame.to = [1, 0, 0x5e, 0, 0, 1];
    world.give(&frame);
    let mut question = arp_question(STRANGER, FRIEND);
    world.give(&question);
    if let Body::Arp(arp) = &mut question.body {
        arp.to = std::net::Ipv4Addr::new(10, 0, 3, 15);
    }
    world.give(&question);
    assert_eq!(world.take(), Vec::new());
}
