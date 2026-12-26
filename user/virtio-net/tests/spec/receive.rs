//! Packets that arrive: each one exactly once, in order, and with nothing that does not belong to
//! it.

use virtio_net::End;

use crate::card::{HEADER, MTU, RECEIVE};
use crate::net::EXCHANGE;
use crate::world::{Event, Program, SECOND, Shared, packet};

fn start() -> (Shared, Program) {
    let world = Shared::new();
    let program = Program::start(&world).unwrap();
    (world, program)
}

#[test]
fn packets_of_every_length() {
    let (world, mut program) = start();
    let mut expected = Vec::new();
    for length in 14..=1_514 {
        // Several at once, so that each place holds a long packet before a short one.
        let length = if length % 2 == 0 {
            length
        } else {
            1_528 - length
        };
        let packet = packet(length, 9);
        assert!(world.get().arrive(0, &packet));
        expected.push(packet);
        if length % 37 == 0 {
            program.settle().unwrap();
        }
    }
    program.settle().unwrap();
    assert!(world.net().got == expected);
}

/// The length that the card reports includes the 12 bytes in front.
#[test]
fn the_edges_of_the_length() {
    for (length, is_broken, arrives) in [
        (0, true, false),
        (1, true, false),
        (11, true, false),
        (12, false, false),
        (13, false, false),
        (25, false, false),
        (26, false, true),
        (27, false, true),
        (1_525, false, true),
        (1_526, false, true),
        (1_527, true, false),
        (2_048, true, false),
        (65_536, true, false),
        (65_536 + 100, true, false),
        (1 << 31, true, false),
        (u32::MAX, true, false),
    ] {
        let (world, mut program) = start();
        let bytes = [vec![0xc3; HEADER], packet(1_514, 1)].concat();
        world.card().write(0, &bytes, length);
        let end = program.settle();
        if is_broken {
            assert_eq!(end, Err(End::Broken), "{length}");
            assert!(world.net().got.is_empty());
            assert!(world.card().is_reset());
            continue;
        }
        assert_eq!(end, Ok(()), "{length}");
        let expected = if arrives {
            vec![bytes[HEADER..usize::try_from(length).unwrap()].to_vec()]
        } else {
            // Nobody needs to hear of a packet that is dropped.
            assert_eq!(
                world.net().asked.last().map(|asked| asked.words[0]),
                Some(0)
            );
            vec![]
        };
        assert!(world.net().got == expected, "{length}");
        // Only this packet was dropped.
        program.check_traffic(7);
    }
}

#[test]
fn a_short_packet_between_others() {
    let (world, mut program) = start();
    let mut expected = Vec::new();
    for index in 0..60_u8 {
        if index % 3 == 1 {
            let bytes = vec![0xee; 12 + usize::from(index % 14)];
            let length = u32::try_from(bytes.len()).unwrap();
            world.card().write(0, &bytes, length);
        } else {
            let packet = packet(100 + usize::from(index), index);
            world.card().arrive(&packet);
            expected.push(packet);
        }
    }
    program.settle().unwrap();
    assert!(world.net().got == expected);
}

/// The packets are at the places from 0 on, 64 at most, and all in one request.
#[test]
fn as_many_as_the_card_has_places() {
    let (world, mut program) = start();
    for round in 0..5_u8 {
        let before = world.net().asked.len();
        for index in 0..64 {
            assert!(world.card().arrive(&packet(900, round ^ index)));
        }
        assert!(
            !world.card().arrive(&packet(900, 0)),
            "there are only 64 places"
        );
        program.settle().unwrap();
        let net = world.net();
        assert_eq!(net.got.len(), 64 * (usize::from(round) + 1));
        let asked: u64 = net.asked[before..].iter().map(|asked| asked.words[0]).sum();
        assert_eq!(asked, 64);
        assert!(
            net.asked[before..]
                .iter()
                .all(|asked| asked.label == EXCHANGE)
        );
    }
}

/// Section 2.6: a card need not use the places in the order in which it has got them.
#[test]
fn places_in_any_order() {
    let (world, mut program) = start();
    let mut expected = Vec::new();
    for index in 0..600_usize {
        let packet = packet(14 + index * 5 % 1_500, 11);
        let held = world.card().held(RECEIVE);
        assert!(world.card().arrive_at(index * 7 % held, &packet));
        expected.push(packet);
        if index % 11 == 0 {
            program.settle().unwrap();
        }
    }
    program.settle().unwrap();
    assert!(world.net().got == expected);
}

/// The numbers in the rings have 16 bits, and go around after 65,536 places.
#[test]
fn the_numbers_of_the_rings_go_around() {
    let world = Shared::new();
    world.card().sizes = [64, 8];
    let mut program = Program::start(&world).unwrap();
    let packet = packet(14, 1);
    for index in 0..2_100_u64 {
        for _ in 0..64 {
            assert!(world.card().arrive(&packet));
        }
        if index < 1_100 {
            world.net().at_once = 64;
            for _ in 0..64 {
                world.net().send(&packet);
            }
        }
        program.settle().unwrap();
        let mut world = world.get();
        assert_eq!(world.net.as_ref().unwrap().got.len(), 64);
        assert_eq!(world.card.sent.len(), if index < 1_100 { 64 } else { 0 });
        world.card.sent.clear();
        world.card.taken.clear();
        let net = world.net.as_mut().unwrap();
        net.got.clear();
        net.given.clear();
        net.asked.clear();
    }
}

/// Without the driver, nobody can empty the places. With it, the card is never without one for
/// long, so a flood from outside must not keep it from its other work.
#[test]
fn a_flood_does_not_stop_the_rest() {
    let (world, mut program) = start();
    world.card().flood = Some(packet(60, 1));
    for _ in 0..64 {
        world.card().arrive(&packet(60, 1));
    }
    let mut rounds = 0;
    world.net().send(&packet(80, 2));
    world.card().plug(false);
    while world.card().sent.is_empty() || world.net().known.unwrap().has_cable {
        rounds += 1;
        assert!(rounds < 20, "the flood takes all");
        program.round().unwrap();
        // Whatever is waiting for `net` does not belong to this test.
        world.net().got.clear();
    }
    world.card().flood = None;
    program.settle().unwrap();
    program.check_traffic(4);
}

/// With the feature for the size, the card must not pass on larger ones. The page still allows
/// every length up to 1,526, so such a packet is no reason to end.
#[test]
fn larger_than_the_card_has_said() {
    let world = Shared::new();
    world.card().offers |= MTU;
    world.card().mtu = 576;
    let mut program = Program::start(&world).unwrap();
    program.arrive(&packet(590, 1));
    program.arrive(&packet(1_514, 2));
    program.check_traffic(3);
}

/// The driver looks at everything after each interrupt, whatever it was for.
#[test]
fn one_interrupt_for_everything() {
    let (world, mut program) = start();
    world.card().sends_at_once = false;
    for index in 0..70 {
        world.net().send(&packet(200, index));
    }
    program.settle().unwrap();
    assert_eq!(world.net().waiting.len(), 6);
    {
        let mut card = world.card();
        card.arrive(&packet(100, 1));
        card.plug(false);
        for _ in 0..6 {
            card.send(0);
        }
        card.interrupts = false;
    }
    // An interrupt that nobody has a reason for is no harm either.
    for _ in 0..2 {
        world.card().interrupts = true;
        program.settle().unwrap();
        let net = world.net();
        assert_eq!(net.got, [packet(100, 1)]);
        assert!(!net.known.unwrap().has_cable);
        assert!(net.waiting.is_empty());
    }
}

/// Something arrives at any moment while the driver works.
#[test]
fn packets_that_arrive_at_every_step() {
    for step in 1..40 {
        let (world, mut program) = start();
        {
            let mut world = world.get();
            let now = world.steps;
            for (index, more) in [0, 1, 5].into_iter().enumerate() {
                let packet = packet(300 + index, 20);
                world
                    .at_step
                    .push((now + step + more, Event::Arrive(packet)));
            }
            world.arrive(0, &packet(1_000, 21));
        }
        program.settle().unwrap();
        world.get().at_step.clear();
        program.settle().unwrap();
        let world = world.get();
        assert!(
            world.net.as_ref().unwrap().got == world.arrived,
            "step {step}"
        );
        assert!(!world.arrived.is_empty());
    }
}

/// Nobody has anything to do for a long time.
#[test]
fn a_quiet_network() {
    let (world, mut program) = start();
    let asked = world.net().asked.len();
    program.pass(3_600 * SECOND).unwrap();
    assert_eq!(world.net().asked.len(), asked);
    assert_eq!(program.next, virtio_net::Next::Wait);
}
