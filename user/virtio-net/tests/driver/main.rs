//! Tests of the driver for virtio network cards, with a card, a server and a clock on paper.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod card;
mod lies;
mod net;
mod random;
mod ready;
mod world;

use protocol::network_cards::Request;
use virtio_net::End;

use crate::world::{Act, MS, Program, SECOND, Shared};

/// Returns a packet with so many bytes, which differ from those of the others.
fn packet(number: usize, length: usize) -> Vec<u8> {
    (0..length)
        .map(|place| (number * 7 + place) as u8 | 1)
        .collect()
}

/// Starts everything.
fn begin() -> (Shared, Program) {
    let world = Shared::new();
    let program = Program::start(&world, 12).unwrap();
    (world, program)
}

#[test]
fn the_example_of_the_page() {
    let (world, mut program) = begin();
    assert_eq!(world.net().card.unwrap().0.get(), 0x5254_0012_3456);
    assert_eq!(world.net().card.unwrap().1, 1_514);
    assert!(world.net().has_cable);
    let question = packet(1, 300);
    world.net().send(&question);
    program.settle().unwrap();
    assert_eq!(world.card().sent, [question]);

    let (answer, next) = (packet(2, 400), packet(3, 310));
    world.net().to_send.push_back(next.clone());
    world.net().requests.clear();
    assert!(world.card().receive(&answer));
    program.settle().unwrap();
    assert_eq!(world.net().arrived, [answer]);
    assert_eq!(world.card().sent[1], next);
    let first = world.net().requests[0];
    assert_eq!(
        first,
        Request::Exchange {
            arrived: 1,
            room: 64
        }
    );
}

#[test]
fn packets_of_every_size() {
    let (world, mut program) = begin();
    let packets: Vec<_> = (14..=1_514).map(|size| packet(size, size)).collect();
    for packet in &packets {
        assert!(world.card().receive(packet));
        world.net().send(packet);
        program.settle().unwrap();
    }
    assert_eq!(world.net().arrived, packets);
    assert_eq!(world.card().sent, packets);
}

#[test]
fn packets_of_impossible_sizes_are_dropped() {
    let (world, mut program) = begin();
    for size in [0, 1, 13] {
        assert!(world.card().receive(&packet(1, size)));
    }
    for size in [0, 1, 13, 1_515, 2_033, 0xffff] {
        world.net().send(&packet(1, size));
    }
    program.settle().unwrap();
    assert!(world.net().arrived.is_empty() && world.card().sent.is_empty());
    // The one behind them gets through.
    world.net().send(&packet(1, 0));
    world.net().send(&packet(2, 60));
    world.card().receive(&packet(3, 60));
    program.settle().unwrap();
    assert_eq!(world.net().arrived, [packet(3, 60)]);
    assert_eq!(world.card().sent, [packet(2, 60)]);
}

#[test]
fn full_queues_in_both_directions() {
    let (world, mut program) = begin();
    world.card().is_slow = true;
    let packets: Vec<_> = (0..200).map(|number| packet(number, 60 + number)).collect();
    for packet in &packets {
        world.net().send(packet);
    }
    for packet in &packets[..64] {
        assert!(world.card().receive(packet));
    }
    assert!(!world.card().receive(&packets[64]), "there are 64 places");
    program.settle().unwrap();
    assert_eq!(world.net().arrived, packets[..64]);
    assert_eq!(world.card().waiting(), 64);
    assert_eq!(world.net().to_send.len(), 200 - 64);

    // The rest goes as soon as there is room.
    assert_eq!(world.card().send(10), 10);
    program.settle().unwrap();
    assert_eq!(world.card().waiting(), 64);
    assert_eq!(world.net().to_send.len(), 126);
    world.card().is_slow = false;
    world.card().send(1);
    program.settle().unwrap();
    assert_eq!(world.card().sent, packets);
}

#[test]
fn numbers_begin_again_after_16_bits() {
    let (world, mut program) = begin();
    for number in 0..70_000 {
        let packet = packet(number, 20);
        assert!(world.card().receive(&packet));
        world.net().send(&packet);
        program.settle().unwrap();
        assert_eq!(world.net().arrived.pop(), Some(packet.clone()));
        assert_eq!(world.card().sent.pop(), Some(packet));
    }
}

#[test]
fn the_cable() {
    let (world, mut program) = begin();
    for has_cable in [false, true, false] {
        world.card().plug(has_cable);
        program.settle().unwrap();
        assert_eq!(world.net().has_cable, has_cable);
    }
    // A new server hears how it is now.
    world.get().end_net();
    world.get().start_net();
    program.pass(SECOND).unwrap();
    assert!(world.net().card.is_some() && !world.net().has_cable);
    world.card().plug(true);
    program.settle().unwrap();
    assert!(world.net().has_cable);
}

#[test]
fn a_card_that_sends_nothing_has_5_seconds() {
    let (world, mut program) = begin();
    world.card().is_slow = true;
    for number in 0..100 {
        world.net().send(&packet(number, 60));
    }
    program.settle().unwrap();
    program.pass(5 * SECOND - MS).unwrap();
    // One is enough for 5 more.
    world.card().send(1);
    program.pass(5 * SECOND - MS).unwrap();
    // Without a cable, nobody can send anything.
    world.card().plug(false);
    program.pass(60 * SECOND).unwrap();
    world.card().plug(true);
    program.pass(5 * SECOND - MS).unwrap();
    let resets = world.card().resets;
    assert_eq!(program.pass(MS), Err(End::Broken));
    assert_eq!(world.card().resets, resets + 1);
    assert!(
        world
            .get()
            .log
            .last()
            .unwrap()
            .starts_with("ERROR virtio-net: ")
    );
}

#[test]
fn a_card_that_is_slow_is_not_broken_while_there_is_room() {
    let (world, mut program) = begin();
    world.card().is_slow = true;
    for number in 0..63 {
        world.net().send(&packet(number, 60));
    }
    program.pass(60 * SECOND).unwrap();
    assert_eq!(world.card().waiting(), 63);
}

#[test]
fn a_new_server_gets_the_card() {
    let (world, mut program) = begin();
    world.get().end_net();
    program.settle().unwrap();
    world.get().attempts.clear();
    for number in 0..100 {
        assert!(world.card().receive(&packet(number, 60)), "it drops them");
        program.settle().unwrap();
    }
    program.pass(10 * SECOND).unwrap();
    let attempts = world.get().attempts.clone();
    assert_eq!(attempts.len(), 10);
    assert!(attempts.windows(2).all(|two| two[1] - two[0] == SECOND));
    world.get().start_net();
    program.pass(SECOND).unwrap();
    assert!(world.net().card.is_some() && world.net().arrived.is_empty());
    world.card().receive(&packet(1, 60));
    world.net().send(&packet(2, 60));
    program.settle().unwrap();
    assert_eq!(world.net().arrived, [packet(1, 60)]);
    assert_eq!(world.card().sent, [packet(2, 60)]);
}

#[test]
fn a_server_that_does_not_want_the_card_is_asked_each_second() {
    let world = Shared::new();
    world.net().wants_card = false;
    let mut program = Program::start(&world, 12).unwrap();
    program.pass(9 * SECOND + MS).unwrap();
    assert_eq!(world.net().requests.len(), 10);
    world.net().wants_card = true;
    program.pass(SECOND).unwrap();
    assert!(world.net().card.is_some());
}

#[test]
fn without_a_clock_it_goes_on() {
    let (world, mut program) = begin();
    world.get().end_clock();
    world.get().end_net();
    program.pass(3 * SECOND).unwrap();
    world.get().start_net();
    program.pass(2 * SECOND).unwrap();
    assert!(world.net().card.is_some());
    // The 5 seconds end too.
    world.card().is_slow = true;
    for number in 0..64 {
        world.net().send(&packet(number, 60));
    }
    program.pass(5 * SECOND - 20 * MS).unwrap();
    assert_eq!(program.pass(40 * MS), Err(End::Broken));
}

#[test]
fn a_new_clock_gets_the_alarm() {
    let (world, mut program) = begin();
    world.get().end_net();
    program.settle().unwrap();
    for _ in 0..5 {
        world.get().end_clock();
        world.get().has_clock = true;
        world.get().start_net();
        program.pass(2 * SECOND).unwrap();
        assert!(world.net().card.is_some());
        world.get().end_net();
        program.settle().unwrap();
    }
}

#[test]
fn without_a_clock_it_never_stops_trying() {
    let (world, mut program) = begin();
    world.get().end_clock();
    world.get().end_net();
    program.settle().unwrap();
    world.get().attempts.clear();
    program.pass(1_000 * SECOND).unwrap();
    let attempts = world.get().attempts.clone();
    // It looks every 20 ms, so each attempt can be a little late.
    assert!((980..=1_000).contains(&attempts.len()));
    assert!(attempts.windows(2).all(|two| two[1] - two[0] >= SECOND));
    // With a server, nothing is due any more. So it sleeps, also without a clock.
    world.get().start_net();
    program.pass(2 * SECOND).unwrap();
    assert!(world.net().card.is_some());
    program.rounds = 0;
    program.pass(1_000 * SECOND).unwrap();
    assert_eq!(program.rounds, 0);
}

#[test]
fn the_last_look_at_the_card_counts() {
    // While `net` takes its time, the card sends something, loses its cable, or does nothing.
    let acts: [(Act, bool); 3] = [
        (
            |card| {
                card.send(3);
            },
            true,
        ),
        (|card| card.plug(false), true),
        (|_| (), false),
    ];
    for (act, goes_on) in acts {
        let (world, mut program) = begin();
        world.card().is_slow = true;
        for number in 0..70 {
            world.net().send(&packet(number, 60));
        }
        program.settle().unwrap();
        world.get().slow_exchange = Some((6 * SECOND, act));
        world.card().receive(&packet(1, 60));
        let result = program.settle();
        assert_eq!(result, if goes_on { Ok(()) } else { Err(End::Broken) });
    }
}

#[test]
fn the_length_of_a_packet_that_was_sent_means_nothing() {
    let (world, mut program) = begin();
    for (number, length) in [0, 1, 11, 25, 1_527, u32::MAX].into_iter().enumerate() {
        world.card().sent_length = length;
        world.net().send(&packet(number, 60));
        program.settle().unwrap();
        assert_eq!(world.card().sent.len(), number + 1);
    }
}

#[test]
fn nothing_wakes_it_while_nothing_happens() {
    let (world, mut program) = begin();
    program.pass(SECOND).unwrap();
    (program.rounds, world.get().alarms) = (0, 0);
    program.pass(1_000 * SECOND).unwrap();
    assert_eq!((program.rounds, world.get().alarms), (0, 0));
}

#[test]
fn a_new_driver_after_a_crash() {
    let (world, mut program) = begin();
    for number in 0..80 {
        world.net().send(&packet(number, 60));
    }
    world.card().is_slow = true;
    program.settle().unwrap();
    drop(program);
    world.card().is_slow = false;
    let mut program = Program::start(&world, 13).unwrap();
    program.settle().unwrap();
    assert_eq!(world.card().sent.last(), Some(&packet(79, 60)));
    assert!(world.card().receive(&packet(5, 60)));
    program.settle().unwrap();
    assert_eq!(world.net().arrived, [packet(5, 60)]);
}
