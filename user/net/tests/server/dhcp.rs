//! The own address, also from servers that lie.

use std::net::Ipv4Addr;

use protocol::network::{NO_NETWORK, State};
use smoltcp::wire::DhcpMessageType::{Ack, Discover, Nak, Offer, Request};

use crate::common::{Dice, READY, SECOND, World};
use crate::outside::{
    Asked, CARD_BYTES, NAMES, OWN, Packet, ROUTER, Told, card_of, good, udp_packet,
};

/// Starts a server whose DHCP server does this.
fn world(script: impl FnMut(&Asked) -> Vec<Packet> + 'static) -> World {
    let world = World::without_card();
    world.outside.borrow_mut().dhcp = Box::new(script);
    world.start_driver(crate::common::DRIVER);
    world.run();
    world
}

/// Starts one whose DHCP server changes its answers in this way.
fn changed(change: impl Fn(&Asked, &mut Told) + 'static) -> World {
    world(move |asked| {
        let mut told = good(asked);
        change(asked, &mut told);
        vec![told.packet()]
    })
}

fn is_ready(world: &World) -> bool {
    matches!(world.state(), State::Ready(_))
}

/// Returns the times of all questions in seconds.
fn times(world: &World) -> Vec<u64> {
    let outside = world.outside.borrow();
    outside.asked.iter().map(|one| one.at / 1_000_000).collect()
}

#[test]
fn it_asks_again_but_not_too_often() {
    let world = world(|_| vec![]);
    world.pass(70 * SECOND);
    assert_eq!(times(&world), [0, 1, 3, 7, 15, 31, 47, 63]);
    let outside = world.outside.borrow();
    let mut numbers: Vec<_> = outside.asked.iter().map(|one| one.number).collect();
    numbers.dedup();
    assert_eq!(numbers.len(), 8, "a number was used twice");
}

#[test]
fn an_offer_without_a_confirmation_is_worth_nothing() {
    let world = world(|asked| match asked.kind {
        Discover => vec![good(asked).packet()],
        _ => vec![],
    });
    world.pass(40 * SECOND);
    assert_eq!(world.state(), State::NoAddress);
    let outside = world.outside.borrow();
    let kinds: Vec<_> = outside.asked.iter().map(|one| one.kind).collect();
    assert_eq!(kinds[..5], [Discover, Request, Request, Request, Request]);
    assert_eq!(kinds[5], Discover);
}

#[test]
fn a_server_that_refuses_does_not_keep_it_busy() {
    let world = changed(|asked, told| {
        if asked.kind == Request {
            told.kind = Nak;
        }
    });
    world.pass(20 * SECOND);
    assert_eq!(world.state(), State::NoAddress);
    let count = times(&world).len();
    assert!((20..=44).contains(&count), "{count} questions");
}

#[test]
fn what_is_wrong_is_dropped() {
    type Change = fn(&mut Told);
    let changes: [(&str, Change); 14] = [
        ("another number", |told| told.number ^= 1),
        ("another card", |told| told.card[5] ^= 1),
        ("no address", |told| told.own = Ipv4Addr::UNSPECIFIED),
        ("an address for groups", |told| {
            told.own = Ipv4Addr::new(224, 0, 0, 5);
        }),
        ("the own computer", |told| told.own = Ipv4Addr::LOCALHOST),
        ("the address of all", |told| {
            told.own = Ipv4Addr::new(10, 0, 2, 255);
        }),
        ("the network itself", |told| {
            told.own = Ipv4Addr::new(10, 0, 2, 0);
        }),
        ("no mask", |told| told.mask = None),
        ("a mask with holes", |told| {
            told.mask = Some(Ipv4Addr::new(255, 0, 255, 0));
        }),
        ("no time", |told| told.seconds = Some(0)),
        ("a sender without address", |told| {
            told.from = Ipv4Addr::UNSPECIFIED;
        }),
        ("a sender for groups", |told| {
            told.from = Ipv4Addr::new(224, 0, 0, 1);
        }),
        ("a sender for all", |told| told.from = Ipv4Addr::BROADCAST),
        ("another kind", |told| told.kind = Discover),
    ];
    for (what, change) in changes {
        let world = changed(move |_, told| change(told));
        world.pass(5 * SECOND);
        assert_eq!(world.state(), State::NoAddress, "{what}");
        // The next good one works.
        world.outside.borrow_mut().dhcp = Box::new(|asked| vec![good(asked).packet()]);
        world.pass(40 * SECOND);
        assert!(is_ready(&world), "{what}");
    }
}

#[test]
fn only_the_server_that_was_asked_can_confirm() {
    let world = world(|asked| {
        let mut other = good(asked);
        if asked.kind == Request {
            other.server = Some(Ipv4Addr::new(10, 0, 2, 66));
            other.names = vec![Ipv4Addr::new(10, 0, 2, 66)];
            let mut stolen = good(asked);
            stolen.own = Ipv4Addr::new(10, 0, 2, 99);
            return vec![other.packet(), stolen.packet(), good(asked).packet()];
        }
        vec![other.packet()]
    });
    assert_eq!(world.state(), State::Ready(READY));
}

#[test]
fn nobody_can_say_something_unasked() {
    let world = World::new();
    let asked = world.outside.borrow().asked[1].clone();
    for kind in [Offer, Ack, Nak] {
        let mut told = good(&asked);
        told.kind = kind;
        told.own = Ipv4Addr::new(10, 0, 2, 99);
        world.outside.borrow_mut().more.push(told.packet());
        // Also not to the own address.
        let cards = (card_of(ROUTER), CARD_BYTES);
        let direct = udp_packet(cards, (ROUTER, 67), (OWN, 68), &told.text());
        world.outside.borrow_mut().more.push(direct);
    }
    world.run();
    assert_eq!(world.state(), State::Ready(READY));
    // Nobody hears that these were for no one.
    assert!(world.outside.borrow().sent.is_empty());
}

#[test]
fn an_address_is_kept_as_long_as_the_server_wants() {
    let world = changed(|_, told| told.seconds = Some(1_000));
    assert_eq!(times(&world), [0, 0]);
    world.pass(3_000 * SECOND);
    assert!(is_ready(&world));
    assert_eq!(
        times(&world),
        [0, 0, 500, 1_000, 1_500, 2_000, 2_500, 3_000]
    );
    let outside = world.outside.borrow();
    let last = outside.asked.last().unwrap();
    assert_eq!(last.kind, Request);
    assert_eq!((last.from, last.to, last.client), (OWN, ROUTER, OWN));
    assert_eq!((last.requested, last.server), (None, None));
}

#[test]
fn an_address_runs_out() {
    let world = changed(|_, told| told.seconds = Some(1_000));
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    world.outside.borrow_mut().dhcp = Box::new(|_| vec![]);
    world.pass(999 * SECOND);
    assert!(is_ready(&world));
    let reading = program.read(stream, 1);
    world.pass(2 * SECOND);
    assert_eq!(world.state(), State::NoAddress);
    assert_eq!(program.bytes(&reading), Some(Err(NO_NETWORK)));
    let outside = world.outside.borrow();
    // At first it asks its own server, and later everybody.
    let own = outside.asked.iter().filter(|one| one.to == ROUTER);
    assert!(own.map(|one| one.at).all(|at| at < 875_000_000));
    let all = outside
        .asked
        .iter()
        .filter(|one| one.kind == Request && one.client == OWN && one.to == Ipv4Addr::BROADCAST);
    assert!(all.map(|one| one.at).all(|at| at >= 875_000_000));
    assert!(
        outside.asked.len() < 20,
        "{} questions",
        outside.asked.len()
    );
}

#[test]
fn another_server_takes_over() {
    let world = changed(|_, told| told.seconds = Some(1_000));
    world.outside.borrow_mut().dhcp = Box::new(|asked| {
        // The first server is gone. The other one answers only what goes to everybody.
        if asked.to == ROUTER {
            return vec![];
        }
        let mut told = good(asked);
        told.server = Some(NAMES[0]);
        told.from = NAMES[0];
        vec![told.packet()]
    });
    world.pass(1_500 * SECOND);
    assert!(is_ready(&world));
}

#[test]
fn a_confirmation_with_another_address_does_not_count() {
    let world = changed(|_, told| told.seconds = Some(1_000));
    world.outside.borrow_mut().computer(ROUTER).listen(80);
    let program = world.program(20);
    let stream = program.connected((ROUTER, 80)).unwrap();
    // Another router and other name servers change nothing for a connection.
    world.outside.borrow_mut().dhcp = Box::new(|asked| {
        let mut told = good(asked);
        told.seconds = Some(1_000);
        told.router = Some(NAMES[1]);
        told.names = vec![NAMES[2]];
        vec![told.packet()]
    });
    world.pass(600 * SECOND);
    let State::Ready(addresses) = world.state() else {
        panic!("no address");
    };
    assert_eq!(addresses.router, Some(NAMES[1]));
    assert_eq!(addresses.name_server, Some(NAMES[2]));
    let reading = program.read(stream, 1);
    assert_eq!(program.bytes(&reading), None);

    let other = Ipv4Addr::new(10, 0, 2, 77);
    world.outside.borrow_mut().dhcp = Box::new(move |asked| {
        let mut told = good(asked);
        told.own = other;
        vec![told.packet()]
    });
    // Nothing changes until the time is over, and then it begins from the start.
    world.pass(890 * SECOND);
    assert_eq!(world.state(), State::Ready(addresses));
    assert_eq!(program.bytes(&reading), None);
    world.pass(20 * SECOND);
    assert_eq!(program.bytes(&reading), Some(Err(NO_NETWORK)));
    let State::Ready(addresses) = world.state() else {
        panic!("no address");
    };
    assert_eq!(addresses.own, other);
}

#[test]
fn a_server_can_take_the_address_back() {
    let world = changed(|_, told| told.seconds = Some(1_000));
    world.outside.borrow_mut().dhcp = Box::new(|asked| {
        let mut told = good(asked);
        told.kind = Nak;
        vec![told.packet()]
    });
    world.pass(500 * SECOND);
    assert_eq!(world.state(), State::NoAddress);
}

#[test]
fn what_makes_no_sense_is_left_out() {
    let world = changed(|_, told| {
        told.router = Some(OWN);
        told.names = vec![OWN, Ipv4Addr::BROADCAST, NAMES[1]];
        told.seconds = Some(u32::MAX);
    });
    let State::Ready(addresses) = world.state() else {
        panic!("no address");
    };
    assert_eq!(addresses.router, None);
    assert_eq!(addresses.name_server, Some(NAMES[1]));
}

#[test]
fn damaged_answers_do_no_harm() {
    let mut dice = Dice::new(7);
    let world = world(move |asked| {
        let mut packets = Vec::new();
        for _ in 0..20 {
            let mut text = good(asked).text();
            for _ in 0..=dice.below(6) {
                let index = dice.index(text.len());
                text[index] = [0, 1, 0xff, 4, 53, dice.word() as u8][dice.index(6)];
            }
            text.truncate(text.len() - dice.index(2) * dice.index(text.len()));
            let to = (Ipv4Addr::BROADCAST, 68);
            packets.push(udp_packet(
                (card_of(ROUTER), [0xff; 6]),
                (ROUTER, 67),
                to,
                &text,
            ));
        }
        packets
    });
    world.pass(3_000 * SECOND);
    world.state();
}
