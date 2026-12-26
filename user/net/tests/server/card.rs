//! The driver: its requests, its card, its cable, and what it does wrong.

use protocol::network::{self, NO_NETWORK, State};
use protocol::network_cards::{Answer, CardNumber, Request};
use protocol::{Argument, Error, Message};
use smoltcp::wire::DhcpMessageType;

use crate::common::{DRIVER, READY, SECOND, World};
use crate::outside::{CARD, CARD_BYTES, OWN, ROUTER, card_of, ip_packet};

#[test]
fn the_example_of_the_page() {
    let world = World::without_card();
    assert_eq!(world.state(), State::NoCard);
    let driver = world.make_driver(DRIVER);
    // Whoever listens gets a first signal.
    assert!(driver.hears(world.net));
    // Step 1.
    assert_eq!(driver.offer(CARD, true), Ok(true));
    assert!(driver.hears(world.net));
    assert_eq!(world.state(), State::NoAddress);
    // Step 2.
    let packets = driver.exchange(&[]).unwrap();
    assert_eq!(packets.len(), 1);
    assert!(!driver.has_more.get());
    let mut outside = world.outside.borrow_mut();
    outside.take(packets[0].clone(), 0);
    assert_eq!(outside.asked[0].kind, DhcpMessageType::Discover);
    // Step 4: the next question comes with the same answer.
    let arrived = outside.packets(0, 64);
    let packets = driver.exchange(&arrived).unwrap();
    assert_eq!(packets.len(), 1);
    outside.take(packets[0].clone(), 0);
    assert_eq!(outside.asked[1].kind, DhcpMessageType::Request);
    assert_eq!(outside.asked[1].requested, Some(OWN));
    let arrived = outside.packets(0, 64);
    driver.exchange(&arrived).unwrap();
    drop(outside);
    assert_eq!(world.state(), State::Ready(READY));
}

#[test]
fn a_signal_comes_only_if_the_driver_does_not_know() {
    let world = World::new();
    let driver = world.driver();
    let programs = [20, 21, 22].map(|number| world.program(number));
    let first = programs[0].connect((ROUTER, 80));
    assert!(driver.hears(world.net));
    // It has heard already, and did not look yet.
    let second = programs[1].connect((ROUTER, 81));
    assert!(!driver.hears(world.net));
    // It has room for nothing, and hears that there is something.
    driver.room.set(0);
    assert_eq!(driver.exchange(&[]), Ok(vec![]));
    assert!(driver.has_more.get());
    let third = programs[2].connect((ROUTER, 82));
    assert!(!driver.hears(world.net));
    driver.room.set(64);
    let packets = driver.exchange(&[]).unwrap();
    // One for each of them, or one question for the card of the router.
    assert!(!packets.is_empty());
    assert!(!driver.has_more.get());
    assert!(
        [first, second, third]
            .iter()
            .all(|one| one.result().is_none())
    );
}

#[test]
fn errors_in_their_order() {
    let world = World::without_card();
    let wrong = |argument| Err(Error::InvalidArgument(argument));
    let client = world.net.client(DRIVER);
    let ask = |request| crate::common::plain(client.ask(request));
    let card = CardNumber::new(CARD).unwrap();
    let arrived = Request::Arrived {
        card,
        has_cable: true,
        largest: 1_514,
    };
    assert_eq!(ask(arrived), Err(Error::NotAllowed));
    for request in [
        Request::Gone,
        Request::Cable { has_cable: true },
        Request::Exchange {
            arrived: 0,
            room: 1,
        },
    ] {
        assert_eq!(ask(request), Err(Error::NotFound), "{request:?}");
    }
    // Without a capability.
    let message = |label, words| {
        let message = Message {
            label,
            words,
            capability: None,
        };
        let answer = world.net.message(DRIVER, message).unwrap();
        Error::decode(&answer).map_or(Ok(()), Err)
    };
    assert_eq!(message(0x12_0010, [0; 4]), wrong(Argument::Capability));
    assert_eq!(message(0x12_0011, [0, 2, 0, 0]), wrong(Argument::Word1));
    assert_eq!(message(0x12_0014, [65, 65, 0, 0]), wrong(Argument::Word1));
    assert_eq!(message(0x12_0014, [64, 65, 0, 0]), wrong(Argument::Word2));

    // A buffer alone, or a Notification alone, is not enough.
    let notification = world.net.notification();
    assert_eq!(ask(Request::Listen { notification }), Ok(Answer::Listen));
    assert_eq!(ask(arrived), Err(Error::NotAllowed));
    world.start_driver(DRIVER);
    assert_eq!(ask(arrived), Err(Error::AlreadyExists));
}

#[test]
fn only_a_driver_may_offer_a_card() {
    let world = World::without_card();
    let stranger = world.limited(20, &["network", "network-listen"]);
    let notification = world.net.notification();
    for request in [
        Request::Describe,
        Request::Buffer,
        Request::Listen { notification },
        Request::Gone,
    ] {
        assert_eq!(stranger.ask(request), Err(Error::NotAllowed));
    }
    // A driver cannot use the network.
    let driver = world.limited(DRIVER, &["network-cards"]);
    assert_eq!(driver.ask(network::Request::State), Err(Error::NotAllowed));
    world.start_driver(DRIVER);
}

#[test]
fn there_is_one_card_and_at_most_four_drivers() {
    let world = World::new();
    let others: Vec<_> = (11..14).map(|other| world.make_driver(other)).collect();
    for other in &others {
        assert_eq!(other.offer(0x5254_0000_0001, true), Ok(false));
        assert_eq!(other.exchange(&[]), Err(Error::NotFound));
        assert_eq!(other.ask(Request::Gone), Err(Error::NotFound));
    }
    // One more has no place, and the server does not keep its Notification.
    let notification = world.net.notification();
    let client = world.net.client(14);
    let result = crate::common::plain(client.ask(Request::Listen { notification }));
    assert_eq!(result, Err(Error::LimitReached));
    assert_eq!(world.net.held(notification), 0);

    // The next one gets its turn when the first one has gone.
    assert_eq!(world.driver().ask(Request::Gone), Ok(Answer::Gone));
    assert_eq!(world.state(), State::NoCard);
    assert_eq!(others[1].offer(0x5254_0000_0001, true), Ok(true));
    assert_eq!(world.driver().offer(CARD, true), Ok(false));
    // And when a driver has ended, there is a place again.
    world.end(11);
    let driver = world.make_driver(15);
    assert_eq!(driver.offer(CARD, true), Ok(false));
}

#[test]
fn a_cable_can_be_away_for_five_seconds() {
    let world = World::new();
    let program = world.program(20);
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let stream = program.connected((ROUTER, 80)).unwrap();
    let driver = world.driver();
    let cable = |has_cable| {
        let answer = driver.ask(Request::Cable { has_cable });
        assert_eq!(answer, Ok(Answer::Cable));
    };
    cable(false);
    assert_eq!(world.state(), State::Ready(READY));
    program.put(stream, b"wait");
    world.pass(2 * SECOND);
    // Saying it twice does not begin the time again.
    cable(false);
    world.pass(2_900);
    assert_eq!(world.state(), State::Ready(READY));
    cable(true);
    world.run();
    let mut outside = world.outside.borrow_mut();
    assert!(outside.computers.contains_key(&ROUTER));
    outside.sent.clear();
    drop(outside);
    let reading = program.read(stream, 10);
    assert!(program.bytes(&reading).is_none());

    cable(false);
    world.pass(5 * SECOND + 1);
    assert_eq!(world.state(), State::NoCable);
    assert_eq!(program.bytes(&reading), Some(Err(NO_NETWORK)));
    let asked = world.outside.borrow().asked.len();
    world.pass(10 * SECOND);
    assert_eq!(world.outside.borrow().asked.len(), asked);
    cable(true);
    assert_eq!(world.state(), State::NoAddress);
    world.run();
    assert_eq!(world.state(), State::Ready(READY));
    let kind = world.outside.borrow().asked[asked].kind;
    assert_eq!(kind, DhcpMessageType::Discover);
}

#[test]
fn without_a_cable_there_is_no_question() {
    let world = World::without_card();
    let driver = world.make_driver(DRIVER);
    driver.hears(world.net);
    assert_eq!(driver.offer(CARD, false), Ok(true));
    assert_eq!(world.state(), State::NoCable);
    assert!(!driver.hears(world.net));
    let cable = Request::Cable { has_cable: true };
    assert_eq!(driver.ask(cable), Ok(Answer::Cable));
    assert!(driver.hears(world.net));
}

#[test]
fn the_card_counts_whole_packets() {
    let world = World::new();
    let program = world.program(20);
    let card = || match program.ask(network::Request::Card) {
        Ok(network::Answer::Card {
            card,
            received,
            sent,
        }) => (card.get(), received, sent),
        other => panic!("{other:?}"),
    };
    let (number, received, sent) = card();
    assert_eq!(number, CARD);
    assert!(received > 0 && sent > 0);
    // Also those that nobody wants. But not those with a wrong length.
    let driver = world.driver();
    assert_eq!(driver.exchange(&[vec![0; 14], vec![0; 1_514]]), Ok(vec![]));
    assert_eq!(card(), (CARD, received + 1_528, sent));
    let wrong = [vec![0; 0], vec![0; 13], vec![0; 1_515], vec![0; 65_535]];
    assert_eq!(driver.exchange(&wrong), Ok(vec![]));
    assert_eq!(card(), (CARD, received + 1_528, sent));

    let cards = (card_of(ROUTER), CARD_BYTES);
    let unknown = ip_packet(cards, (ROUTER, OWN), 200.into(), b"hello");
    let sent_now: usize = driver
        .exchange(&[unknown])
        .unwrap()
        .iter()
        .map(Vec::len)
        .sum();
    assert_eq!(card().2, sent + sent_now as u64);

    world.end(DRIVER);
    assert_eq!(program.ask(network::Request::Card), Err(NO_NETWORK));
}

#[test]
fn no_card_without_random_numbers() {
    let world = World::alone();
    world.start_clock();
    let driver = world.make_driver(DRIVER);
    assert_eq!(driver.offer(CARD, true), Ok(false));
    assert_eq!(world.state(), State::NoCard);
    world.start_random(1);
    assert_eq!(driver.offer(CARD, true), Ok(true));
}

#[test]
fn a_small_network_gets_only_small_packets() {
    let world = World::without_card();
    let driver = world.make_driver(DRIVER);
    let answer = driver.ask(Request::Arrived {
        card: CardNumber::new(CARD).unwrap(),
        has_cable: true,
        largest: 590,
    });
    assert_eq!(answer, Ok(Answer::Arrived { is_wanted: true }));
    *world.driver.borrow_mut() = Some(std::rc::Rc::new(driver));
    world.run();
    assert_eq!(world.state(), State::Ready(READY));
    let program = world.program(20);
    let listener = world.outside.borrow_mut().computer(ROUTER).listen(80);
    let stream = program.connected((ROUTER, 80)).unwrap();
    let bytes = crate::common::pattern(1, 50_000);
    program.put(stream, &bytes);
    let mut got = Vec::new();
    for _ in 0..20 {
        world.pass(100);
        got.extend(
            world
                .outside
                .borrow_mut()
                .computer(ROUTER)
                .receive(listener),
        );
    }
    assert_eq!(got, bytes);
    let outside = world.outside.borrow();
    assert!(outside.sent.iter().all(|packet| packet.len() <= 590));
    assert!(outside.sent.iter().any(|packet| packet.len() == 590));
}

#[test]
fn a_notification_that_is_gone_harms_nobody() {
    let world = World::new();
    let driver = world.driver();
    world.net.revoke(driver.notification);
    let program = world.program(20);
    let request = program.connect((ROUTER, 80));
    assert!(request.result().is_none());
    assert_eq!(world.state(), State::Ready(READY));
}
