//! The own address, also from servers that lie or are silent.

use std::net::Ipv4Addr;

use crate::judge::Place;
use crate::lan::{BY_HAND, Dice, FRIEND, Lan, OWN, Offer, PLACE, ROUTER, udp};
use crate::wire::{Body, Dhcp, EVERYBODY, Frame};
use crate::world::{NO_NETWORK, World, ready};

const SECOND: u64 = 1_000;
const NO_ADDRESS: [u64; 4] = [2, 0, 0, 0];

/// Starts `net` with a card. Nobody answers to DHCP.
fn without_server() -> World {
    let world = World::without_card();
    world.lan().has_dhcp = false;
    world.start_driver(1_514);
    world.run();
    assert_eq!(world.state(), NO_ADDRESS);
    world
}

fn last_question(world: &World) -> Dhcp {
    world.lan().dhcp.last().unwrap().1.clone()
}

/// Waits for the next question of this kind.
fn wait_for_question(world: &World, kind: u8) -> Dhcp {
    world.lan().dhcp.clear();
    for _ in 0..200 {
        world.pass(SECOND);
        let found = world
            .lan()
            .dhcp
            .iter()
            .find(|(_, dhcp, _)| dhcp.kind() == kind)
            .cloned();
        if let Some((_, dhcp, _)) = found {
            return dhcp;
        }
    }
    panic!("it asks nothing");
}

/// Passes an answer that the judge believes.
fn give_right(world: &World, offer: &Offer, frame: &Frame) {
    let now = world.now();
    world
        .lan()
        .send_bytes(now, frame.bytes(), Some(offer.clone()));
    world.run();
}

#[test]
fn it_asks_as_soon_as_there_is_a_cable() {
    let world = World::new();
    let lan = world.lan();
    let kinds: Vec<_> = lan
        .dhcp
        .iter()
        .map(|(at, dhcp, _)| (*at, dhcp.kind()))
        .collect();
    assert_eq!(kinds, [(0, 1), (0, 3)]);
    let request = &lan.dhcp[1].1;
    assert_eq!(request.address(50), Some(OWN));
    assert_eq!(request.address(54), Some(ROUTER));
    drop(lan);
    assert_eq!(world.state(), ready(&Offer::new()));
}

#[test]
fn it_goes_on_asking() {
    let world = without_server();
    for _ in 0..10 {
        wait_for_question(&world, 1);
        assert_eq!(world.state(), NO_ADDRESS);
    }
    world.lan().has_dhcp = true;
    world.pass(200 * SECOND);
    assert_eq!(world.state(), ready(&Offer::new()));
}

#[test]
fn a_server_that_does_not_confirm() {
    let world = without_server();
    let offer = Offer::new();
    let question = last_question(&world);
    world.give(&offer.pack(&offer.answer(&question, 2)));
    assert_eq!(last_question(&world).kind(), 3);
    assert_eq!(world.state(), NO_ADDRESS, "an offer alone is no address");
    // A refusal leads back to the start.
    world.give(&offer.pack(&offer.answer(&last_question(&world), 6)));
    wait_for_question(&world, 1);
    world.lan().has_dhcp = true;
    world.pass(200 * SECOND);
    assert_eq!(world.state()[0], 3);
}

#[test]
fn an_answer_that_goes_to_this_computer_alone() {
    let world = without_server();
    let offer = Offer::new();
    let answer = |kind| {
        let question = last_question(&world);
        let mut frame = offer.pack(&offer.answer(&question, kind));
        // RFC 2131, 4.1: only a client that says so gets everything by broadcast.
        if question.flags & 0x8000 == 0 {
            let bytes = offer.answer(&question, kind).bytes();
            frame = udp((ROUTER, 67), (OWN, 68), bytes);
        }
        frame
    };
    world.give(&answer(2));
    give_right(&world, &offer, &answer(5));
    assert_eq!(world.state(), ready(&offer));
}

#[test]
fn an_answer_without_a_mask() {
    let world = World::without_card();
    world.lan().offer.has_mask = false;
    world.start_driver(1_514);
    for _ in 0..60 {
        world.pass(SECOND);
        assert_eq!(world.state(), NO_ADDRESS);
    }
    world.lan().offer.has_mask = true;
    world.pass(200 * SECOND);
    assert_eq!(world.state(), ready(&Offer::new()));
}

#[test]
fn what_state_says() {
    let places = [
        (8, Some(ROUTER), vec![ROUTER, FRIEND]),
        (16, None, vec![FRIEND]),
        (27, Some(Ipv4Addr::new(10, 0, 2, 1)), Vec::new()),
        (24, None, Vec::new()),
    ];
    for (bits, router, name_servers) in places {
        let offer = Offer {
            place: Place {
                own: OWN,
                bits,
                router,
            },
            name_servers,
            ..Offer::new()
        };
        let world = World::with(|lan| lan.offer = offer.clone());
        assert_eq!(world.state(), ready(&offer));
    }
}

/// Lets the server fall silent, and returns the seconds until the address is gone.
fn holds(world: &World, most: u64) -> u64 {
    world.lan().has_dhcp = false;
    let program = world.program(20);
    let (stream, _) = program.open(FRIEND, 80, BY_HAND);
    for second in 0..most {
        if world.state()[0] != 3 {
            assert_eq!(world.state(), NO_ADDRESS);
            assert_eq!(program.get(stream), Err(NO_NETWORK));
            return second;
        }
        world.pass(SECOND);
        // Nobody may use the address any more.
        if world.state()[0] != 3 {
            world.judge().place = None;
        }
    }
    most
}

#[test]
fn an_address_holds_as_long_as_the_server_says() {
    for seconds in [120, 600] {
        let world = World::with(|lan| lan.offer.seconds = Some(seconds));
        let held = holds(&world, 1_000);
        let right = u64::from(seconds)..=u64::from(seconds) + 1;
        assert!(right.contains(&held), "{held} instead of {seconds}");
        world.lan().has_dhcp = true;
        world.pass(200 * SECOND);
        assert_eq!(world.state()[0], 3, "it begins again");
    }
}

#[test]
fn an_address_without_a_time_holds_for_an_hour() {
    let world = World::with(|lan| lan.offer.seconds = None);
    let held = holds(&world, 5_000);
    assert!((3_600..=3_601).contains(&held), "{held}");
}

#[test]
fn an_address_that_holds_for_ever() {
    // RFC 2131, 3.3: this number means "for ever".
    let world = World::with(|lan| lan.offer.seconds = Some(u32::MAX));
    assert_eq!(holds(&world, 5_000), 5_000);
    world.pass(400 * 24 * 3_600 * SECOND);
    assert_eq!(world.state()[0], 3);
}

#[test]
fn it_asks_for_the_address_again() {
    let world = World::with(|lan| lan.offer.seconds = Some(600));
    let program = world.program(20);
    let (stream, flow) = program.opened();
    for _ in 0..5 {
        world.lan().dhcp.clear();
        world.pass(600 * SECOND);
        let lan = world.lan();
        let (_, dhcp, _) = lan.dhcp.first().expect("it does not ask");
        // The judge has looked at the rest.
        assert_eq!((dhcp.kind(), dhcp.client), (3, OWN));
    }
    assert_eq!(world.state(), ready(&Offer::new()));
    program.put(stream, b"nothing has happened");
    assert_eq!(world.peer(flow).got, b"nothing has happened");
}

#[test]
fn questions_for_the_address_can_be_lost() {
    let world = World::with(|lan| lan.offer.seconds = Some(600));
    let program = world.program(20);
    let (stream, _) = program.opened();
    world.pass(200 * SECOND);
    world.lan().has_dhcp = false;
    // It needs more than one try, and the last ones go to everybody (RFC 2131, 4.4.5).
    world.pass(370 * SECOND);
    assert_eq!(world.state()[0], 3);
    assert!(world.lan().dhcp.len() > 3);
    world.lan().has_dhcp = true;
    world.pass(400 * SECOND);
    assert_eq!(world.state()[0], 3);
    program.put(stream, b"nothing has happened");
}

#[test]
fn the_server_gives_another_address() {
    let world = World::with(|lan| lan.offer.seconds = Some(600));
    let program = world.program(20);
    let (stream, _) = program.opened();
    let waiting = world.program(21);
    let (other, _) = waiting.open(FRIEND, 81, BY_HAND);
    let read = waiting.read(other, 10);
    // The server refuses the old one, and then offers this.
    let new = Ipv4Addr::new(10, 0, 2, 99);
    world.lan().offer.place.own = new;
    world.pass(600 * SECOND);
    let offer = world.lan().offer.clone();
    assert_eq!(world.state(), ready(&offer));
    assert_eq!(program.get(stream), Err(NO_NETWORK));
    assert_eq!(read.now(), Err(NO_NETWORK));
    world.lan().peers.clear();
    let (stream, flow) = program.open(FRIEND, 82, crate::lan::ALIVE);
    program.put(stream, b"from the new one");
    assert_eq!(world.peer(flow).got, b"from the new one");
}

#[test]
fn another_address_without_a_refusal() {
    let world = World::with(|lan| lan.offer.seconds = Some(600));
    let program = world.program(20);
    let (stream, _) = program.opened();
    world.lan().has_dhcp = false;
    let question = wait_for_question_in(&world, 3, 600);
    let mut offer = Offer::new();
    offer.place.own = Ipv4Addr::new(10, 0, 2, 98);
    world.lan().clear();
    give_right(&world, &offer, &offer.pack(&offer.answer(&question, 5)));
    world.run();
    world.judge().place = Some(PLACE);
    assert_eq!(world.state(), ready(&Offer::new()));
    let read = program.read(stream, 10);
    assert!(read.waits());
    // It is no fitting answer, so the time runs out all the same.
    world.pass(301 * SECOND);
    assert_eq!(world.state(), NO_ADDRESS);
    assert_eq!(read.now(), Err(NO_NETWORK));
}

fn wait_for_question_in(world: &World, kind: u8, seconds: u64) -> Dhcp {
    world.lan().dhcp.clear();
    for _ in 0..seconds {
        world.pass(SECOND);
        let last = world.lan().dhcp.last().cloned();
        if let Some((_, dhcp, _)) = last.filter(|(_, dhcp, _)| dhcp.kind() == kind) {
            return dhcp;
        }
    }
    panic!("it asks nothing");
}

#[test]
fn a_changed_mask_or_router_after_a_renewal() {
    let world = World::with(|lan| lan.offer.seconds = Some(600));
    world.lan().offer.place.router = Some(Ipv4Addr::new(10, 0, 2, 1));
    world.lan().offer.name_servers = vec![FRIEND];
    world.pass(600 * SECOND);
    let offer = world.lan().offer.clone();
    assert_eq!(world.state(), ready(&offer));
}

/// An answer that gives another address, so that it shows if somebody believes it.
fn lie() -> Offer {
    let mut offer = Offer::new();
    offer.place.own = Ipv4Addr::new(10, 0, 2, 200);
    offer.place.router = Some(Ipv4Addr::new(10, 0, 2, 201));
    offer
}

#[test]
fn nobody_has_asked() {
    let world = World::new();
    let program = world.program(20);
    let (stream, _) = program.opened();
    let questions: Vec<_> = world
        .lan()
        .dhcp
        .iter()
        .map(|(_, dhcp, _)| dhcp.clone())
        .collect();
    let offer = lie();
    // The numbers are right, but the question is answered already.
    for question in &questions {
        for kind in [2, 5, 6] {
            world.give(&offer.pack(&offer.answer(question, kind)));
            let bytes = offer.answer(question, kind).bytes();
            world.give(&udp((ROUTER, 67), (OWN, 68), bytes));
            assert_eq!(world.state(), ready(&Offer::new()), "kind {kind}");
        }
    }
    assert_eq!(world.take().iter().filter_map(Frame::icmp).count(), 0);
    program.put(stream, b"nothing has happened");
}

#[test]
fn answers_that_are_not_for_this_question() {
    for kind in [2, 5] {
        let world = without_server();
        if kind == 5 {
            let offer = Offer::new();
            world.give(&offer.pack(&offer.answer(&last_question(&world), 2)));
        }
        let question = last_question(&world);
        assert_eq!(question.kind(), if kind == 2 { 1 } else { 3 });
        let offer = lie();
        let right = offer.answer(&question, kind);
        let mut without_kind = right.clone();
        without_kind.options.remove(0);
        let wrong = [
            Dhcp {
                number: right.number ^ 1,
                ..right.clone()
            },
            Dhcp {
                number: right.number.wrapping_add(1),
                ..right.clone()
            },
            Dhcp {
                card: [2, 0, 0, 0, 0, 1],
                ..right.clone()
            },
            Dhcp {
                operation: 1,
                ..right.clone()
            },
            without_kind,
        ];
        for wrong in wrong {
            world.give(&offer.pack(&wrong));
            assert_eq!(world.state(), NO_ADDRESS, "{wrong:?}");
            assert_eq!(last_question(&world), question, "{wrong:?}");
        }
        // Senders that are not single computers.
        for sender in [
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "127.0.0.1",
            "0.1.2.3",
        ] {
            let sender: Ipv4Addr = sender.parse().unwrap();
            let mut frame = udp((sender, 67), (Ipv4Addr::BROADCAST, 68), right.bytes());
            frame.to = EVERYBODY;
            world.give(&frame);
            assert_eq!(world.state(), NO_ADDRESS, "{sender}");
            assert_eq!(last_question(&world), question, "{sender}");
        }
    }
}

#[test]
fn addresses_that_no_computer_has() {
    let addresses = [
        "0.0.0.0",
        "255.255.255.255",
        "224.0.0.5",
        "127.0.0.1",
        "0.0.0.7",
    ];
    for address in addresses {
        let world = World::without_card();
        world.lan().offer.place.own = address.parse().unwrap();
        world.start_driver(1_514);
        for _ in 0..30 {
            world.pass(SECOND);
            assert_eq!(world.state(), NO_ADDRESS, "{address}");
        }
    }
}

#[test]
fn strange_times() {
    for seconds in [0, 1, 2, 59, 60, 1 << 31, u32::MAX - 1] {
        for (first, second) in [(0, 0), (u32::MAX, 0), (1, u32::MAX), (u32::MAX, u32::MAX)] {
            let world = without_server();
            let mut offer = Offer::new();
            offer.seconds = Some(seconds);
            // `run` notices if it asks without end.
            for kind in [2, 5] {
                let mut answer = offer.answer(&last_question(&world), kind);
                answer.options.push((58, first.to_be_bytes().to_vec()));
                answer.options.push((59, second.to_be_bytes().to_vec()));
                give_right(&world, &offer, &offer.pack(&answer));
            }
            world.pass(30 * SECOND);
            let state = world.state();
            assert!(state[0] == 3 || state == NO_ADDRESS);
            if seconds >= 59 {
                assert_eq!(state[0], 3, "{seconds} {first} {second}");
            }
            if seconds <= 2 {
                assert_eq!(state, NO_ADDRESS, "{seconds} {first} {second}");
            }
        }
    }
}

#[test]
fn damaged_answers() {
    let mut dice = Dice::new(77);
    let offer = Offer::new();
    let mut world = without_server();
    for round in 0..600 {
        if round % 50 == 0 {
            world = without_server();
            world.judge().has_liar = true;
        }
        let question = last_question(&world);
        let kind = if question.kind() == 1 { 2 } else { 5 };
        let mut bytes = offer.answer(&question, kind).bytes();
        match dice.below(3) {
            0 => bytes.truncate(dice.below(bytes.len())),
            1 => {
                // Behind the number and the card, only options are left.
                for _ in 0..=dice.below(4) {
                    let at = 236 + dice.below(bytes.len() - 236);
                    bytes[at] = dice.word().to_be_bytes()[0];
                }
            }
            _ => {
                bytes.pop();
                let more = dice.below(300);
                bytes.extend((0..more).map(|_| dice.word().to_be_bytes()[0]));
            }
        }
        let mut frame = udp((ROUTER, 67), (Ipv4Addr::BROADCAST, 68), bytes);
        frame.to = EVERYBODY;
        give_right(&world, &offer, &frame);
        let state = world.state();
        if state[0] == 3 {
            // The address is the one in the message, as the damage was only in the options.
            assert_eq!(state[1] & 0xffff_ffff, u64::from(u32::from(OWN)));
            world = without_server();
            world.judge().has_liar = true;
        }
        world.pass(SECOND);
    }
}

#[test]
fn two_servers() {
    let world = without_server();
    let question = last_question(&world);
    let (first, second) = (
        Offer::new(),
        Offer {
            server: FRIEND,
            ..lie()
        },
    );
    world.give(&first.pack(&first.answer(&question, 2)));
    let request = last_question(&world);
    assert_eq!(request.address(54), Some(ROUTER));
    world.give(&second.pack(&second.answer(&question, 2)));
    give_right(&world, &first, &first.pack(&first.answer(&request, 5)));
    assert_eq!(world.state(), ready(&first));
}

#[test]
fn a_bad_line() {
    for seed in 0..10 {
        let world = World::without_card();
        {
            let lan: &mut Lan = &mut world.lan();
            lan.dice = Dice::new(seed);
            lan.trouble.lost = 40;
            lan.trouble.damaged = 20;
            lan.trouble.doubled = 30;
            lan.trouble.delay = 300_000;
        }
        world.start_driver(1_514);
        world.pass(600 * SECOND);
        assert_eq!(world.state(), ready(&Offer::new()), "seed {seed}");
    }
}

/// Gives a wrong confirmation of an offer, and then the right one.
fn refuses_confirmation(change: impl Fn(&mut Offer)) {
    let world = without_server();
    let right = Offer::new();
    world.give(&right.pack(&right.answer(&last_question(&world), 2)));
    let request = last_question(&world);
    assert_eq!(request.kind(), 3);
    let mut wrong = right.clone();
    change(&mut wrong);
    world.give(&wrong.pack(&wrong.answer(&request, 5)));
    assert_eq!(world.state(), NO_ADDRESS, "{:?}", wrong.answer(&request, 5));
    give_right(&world, &right, &right.pack(&right.answer(&request, 5)));
    assert_eq!(world.state(), ready(&right));
}

#[test]
fn only_the_chosen_server_confirms() {
    refuses_confirmation(|offer| offer.server = FRIEND);
}

#[test]
fn a_server_confirms_another_address_than_it_has_offered() {
    // The question names the address (RFC 2131, 4.3.2 and 4.4.1).
    refuses_confirmation(|offer| offer.place.own = Ipv4Addr::new(10, 0, 2, 200));
}

#[test]
fn a_mask_with_a_hole_is_none() {
    for mask in [[255, 0, 255, 0], [255, 255, 255, 1], [0, 255, 255, 255]] {
        let world = without_server();
        let offer = Offer::new();
        world.give(&offer.pack(&offer.answer(&last_question(&world), 2)));
        let request = last_question(&world);
        assert_eq!(request.kind(), 3);
        let mut answer = offer.answer(&request, 5);
        for (kind, bytes) in &mut answer.options {
            if *kind == 1 {
                *bytes = mask.to_vec();
            }
        }
        world.give(&offer.pack(&answer));
        assert_eq!(world.state(), NO_ADDRESS, "{mask:?}");
    }
}

#[test]
fn a_fragment_brings_no_address() {
    let world = without_server();
    let offer = lie();
    let question = last_question(&world);
    for fragment in [0x2000, 0x2008, 8] {
        let mut frame = offer.pack(&offer.answer(&question, 2));
        let Body::Ip(ip) = &mut frame.body else {
            panic!("not IP");
        };
        ip.fragment = fragment;
        world.give(&frame);
        assert_eq!(last_question(&world), question, "{fragment:x}");
    }
}

#[test]
fn it_asks_again_after_half_the_time() {
    // The usual time in RFC 2131, 4.4.5.
    let world = World::with(|lan| lan.offer.seconds = Some(1_000));
    world.lan().dhcp.clear();
    world.pass(498 * SECOND);
    assert!(world.lan().dhcp.is_empty());
    world.pass(4 * SECOND);
    assert_eq!(world.lan().dhcp.len(), 1);
}

#[test]
fn whom_it_asks_for_the_address_again() {
    let world = World::with(|lan| lan.offer.seconds = Some(800));
    let begin = world.now();
    world.lan().dhcp.clear();
    world.lan().has_dhcp = false;
    let other = Offer {
        server: FRIEND,
        seconds: Some(800),
        ..Offer::new()
    };
    // Another server counts only after 7/8 of the time, which are 700 seconds.
    world.pass(690 * SECOND);
    let question = last_question(&world);
    give_right(&world, &other, &other.pack(&other.answer(&question, 5)));
    world.pass(105 * SECOND);
    let asked: Vec<_> = world
        .lan()
        .dhcp
        .iter()
        .map(|(at, _, to)| ((at - begin) / 1_000_000, *to))
        .collect();
    assert!((399..402).contains(&asked[0].0), "{asked:?}");
    for (at, to) in &asked {
        let is_late = *at >= 700;
        assert!((699..701).contains(at) || is_late == (*to == Ipv4Addr::BROADCAST));
        assert!(is_late || *to == ROUTER);
    }
    assert!(asked.iter().any(|(_, to)| *to == Ipv4Addr::BROADCAST));
    let question = last_question(&world);
    give_right(&world, &other, &other.pack(&other.answer(&question, 5)));
    // The old time is over soon, and the new one holds.
    world.pass(300 * SECOND);
    assert_eq!(world.state(), ready(&other));
}

#[test]
fn the_cable_is_pulled_out_before_there_is_an_address() {
    let world = without_server();
    world.cable(false);
    assert_eq!(world.state(), [1, 0, 0, 0]);
    world.cable(true);
    assert_eq!(world.state(), NO_ADDRESS);
    world.lan().has_dhcp = true;
    world.pass(20 * SECOND);
    assert_eq!(world.state(), ready(&Offer::new()));
}
