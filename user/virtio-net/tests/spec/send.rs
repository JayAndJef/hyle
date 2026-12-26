//! Packets to send, full queues, and the 5 seconds after which a card counts as broken.

use crate::card::SEND;
use crate::net::EXCHANGE;
use crate::world::{Event, MS, Program, SECOND, Shared, packet};

fn start() -> (Shared, Program) {
    let world = Shared::new();
    let program = Program::start(&world).unwrap();
    (world, program)
}

/// Fills all places for sending, and leaves some packets at `net`.
fn start_full(more: usize) -> (Shared, Program) {
    let (world, mut program) = start();
    world.card().sends_at_once = false;
    fill(&world, &mut program, 64 + more);
    (world, program)
}

fn fill(world: &Shared, program: &mut Program, count: usize) {
    for index in 0..count {
        let seed = u8::try_from(index % 251).unwrap();
        world.net().send(&packet(60 + index, seed));
    }
    program.settle().unwrap();
    assert_eq!(world.card().held(SEND), 64);
}

fn check_all(world: &Shared) {
    let world = world.get();
    let net = world.net.as_ref().unwrap();
    assert!(world.card.taken == net.given);
    assert_eq!(world.card.sent.len(), net.given.len());
}

#[test]
fn packets_of_every_length() {
    let (world, mut program) = start();
    let mut expected = Vec::new();
    for length in 14..=1_514 {
        // A long packet before a short one, in every place.
        let length = if length % 2 == 0 {
            length
        } else {
            1_528 - length
        };
        let packet = packet(length, 5);
        world.net().send(&packet);
        expected.push(packet);
        if length % 41 == 0 {
            program.settle().unwrap();
        }
    }
    program.settle().unwrap();
    assert!(world.card().sent == expected);
}

#[test]
fn a_wrong_length_costs_only_this_packet() {
    let (world, mut program) = start();
    let mut expected = Vec::new();
    let lengths = [
        0, 14, 1, 13, 1_514, 1_515, 15, 2_032, 2_048, 1_513, 0x8000, 0xffff, 100,
    ];
    for (index, length) in lengths.into_iter().enumerate() {
        let seed = u8::try_from(index).unwrap();
        let packet = packet(usize::from(length).min(2_032), seed);
        world.net().send_with(length, &packet);
        if (14..=1_514).contains(&length) {
            expected.push(packet);
        }
    }
    program.settle().unwrap();
    assert!(world.card().sent == expected);
    assert_eq!(world.net().given, expected);
    // All places are still there.
    drop(program);
    let (world, mut program) = start_full(3);
    world.card().sends_at_once = true;
    for _ in 0..64 {
        world.card().send(0);
    }
    program.settle().unwrap();
    check_all(&world);
}

/// `net` can fill the buffer with junk only, again and again. No place may get lost.
#[test]
fn wrong_lengths_use_up_no_place() {
    let (world, mut program) = start();
    for _ in 0..5 {
        for _ in 0..64 {
            world.net().send_with(5, &packet(20, 1));
        }
        program.settle().unwrap();
    }
    assert!(world.card().taken.is_empty());
    world.card().sends_at_once = false;
    fill(&world, &mut program, 64);
}

/// The driver must use the length that it has checked, and not look again.
#[test]
fn a_length_that_changes_after_the_first_look() {
    for length in [14, 700, 1_514] {
        let (world, mut program) = start();
        world.net().changes_lengths = true;
        for seed in 0..10 {
            world.net().send(&packet(length, seed));
        }
        program.settle().unwrap();
        let expected: Vec<_> = (0..10).map(|seed| packet(length, seed)).collect();
        assert!(world.card().sent == expected, "{length}");
    }
}

/// If the card has fewer places than there are packets, the rest stays at `net`.
#[test]
fn a_full_queue() {
    let (world, mut program) = start_full(100);
    assert_eq!(world.net().waiting.len(), 100);
    let before = world.net().count_of(EXCHANGE);
    // Nothing gets free, so there is nothing to ask for.
    program.pass(SECOND).unwrap();
    assert_eq!(world.net().count_of(EXCHANGE), before);
    for round in 1..=100 {
        assert!(world.card().send(0));
        program.settle().unwrap();
        assert_eq!(world.net().waiting.len(), 100 - round);
        assert_eq!(world.card().held(SEND), 64);
    }
    while world.card().send(0) {}
    program.settle().unwrap();
    check_all(&world);
    assert_eq!(world.card().sent.len(), 164);
}

#[test]
fn places_that_get_free_in_any_order() {
    let (world, mut program) = start_full(300);
    for index in 0..364_usize {
        let held = world.card().held(SEND);
        assert!(world.card().send(index * 13 % held));
        if index % 5 == 0 {
            program.settle().unwrap();
        }
    }
    program.settle().unwrap();
    check_all(&world);
}

/// More packets than one answer can hold, with fewer in each answer than there is room for.
#[test]
fn many_answers() {
    for at_once in [1, 7, 63, 64] {
        let (world, mut program) = start();
        world.net().at_once = at_once;
        for index in 0..200 {
            world.net().send(&packet(100, index));
        }
        program.settle().unwrap();
        assert_eq!(world.card().sent.len(), 200, "{at_once}");
        check_all(&world);
    }
}

#[test]
fn both_queues_are_full() {
    let (world, mut program) = start_full(80);
    for round in 0..4_u8 {
        for index in 0..64 {
            assert!(world.card().arrive(&packet(70, index ^ round)));
        }
        // What arrives still gets through, although nothing can be sent.
        program.settle().unwrap();
        assert_eq!(world.net().got.len(), 64 * (usize::from(round) + 1));
        assert_eq!(world.card().held(SEND), 64);
    }
    world.card().sends_at_once = true;
    while world.card().send(0) {}
    program.settle().unwrap();
    check_all(&world);
}

#[test]
fn a_full_queue_that_does_not_move_for_5_seconds() {
    for has_clock in [true, false] {
        for more in [0, 10] {
            let world = Shared::new();
            world.get().has_clock = has_clock;
            let mut program = Program::start(&world).unwrap();
            world.card().sends_at_once = false;
            program.pass(3 * SECOND).unwrap();
            fill(&world, &mut program, 64 + more);
            let time = program.ends_within(20 * SECOND).expect("it goes on");
            assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
            assert!(world.card().is_reset());
        }
    }
}

#[test]
fn a_place_that_gets_free_in_time() {
    for has_clock in [true, false] {
        let (world, mut program) = start_full(20);
        world.get().has_clock = has_clock;
        for _ in 0..6 {
            program.pass(4_900 * MS).unwrap();
            assert!(world.card().send(0));
            program.settle().unwrap();
            assert_eq!(world.card().held(SEND), 64);
        }
        // Now the last one was free at this moment.
        let time = program.ends_within(20 * SECOND).unwrap();
        assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
    }
}

/// Many other things happen meanwhile. They must not put the end off.
#[test]
fn a_busy_network_and_a_full_queue() {
    for has_clock in [true, false] {
        let (world, mut program) = start_full(5);
        world.get().has_clock = has_clock;
        let begin = world.get().now;
        for index in 1..200 {
            world.card().arrive(&packet(100, 1));
            world.net().signals = true;
            world.card().interrupts = true;
            if program.pass(100 * MS).is_err() {
                break;
            }
            assert!(index < 60, "it goes on");
        }
        let time = world.get().now - begin;
        assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
    }
}

/// Only if all places are full does it matter how long the card takes.
#[test]
fn one_free_place_is_enough() {
    let (world, mut program) = start();
    world.card().sends_at_once = false;
    for index in 0..63 {
        world.net().send(&packet(60, index));
    }
    program.settle().unwrap();
    program.pass(60 * SECOND).unwrap();
    // The time begins when the last one is used.
    world.net().send(&packet(60, 63));
    let time = program.ends_within(20 * SECOND).unwrap();
    assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
}

#[test]
fn a_small_queue_is_full_earlier() {
    for size in [1, 4] {
        let world = Shared::new();
        world.card().sizes = [64, size];
        world.card().sends_at_once = false;
        let mut program = Program::start(&world).unwrap();
        for index in 0..5 {
            world.net().send(&packet(60, index));
        }
        let time = program.ends_within(20 * SECOND).unwrap();
        assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
    }
}

/// Without a cable, no card can send anything.
#[test]
fn a_full_queue_without_a_cable() {
    let (world, mut program) = start_full(5);
    world.card().plug(false);
    program.pass(600 * SECOND).unwrap();
    // The card gets the cable back, and needs some time again.
    world.card().plug(true);
    program.pass(4_800 * MS).unwrap();
    while world.card().send(0) {}
    program.settle().unwrap();
    while world.card().send(0) {}
    program.pass(60 * SECOND).unwrap();
    check_all(&world);
}

#[test]
fn a_cable_that_comes_back_to_a_broken_card() {
    let (world, mut program) = start_full(5);
    program.pass(SECOND).unwrap();
    world.card().plug(false);
    program.pass(20 * SECOND).unwrap();
    world.card().plug(true);
    let time = program.ends_within(20 * SECOND).unwrap();
    // The second before the cable was pulled out can count or not.
    assert!((4 * SECOND..=5_100 * MS).contains(&time), "after {time}");
}

/// `net` is slow, and the card finishes meanwhile. The driver must look at the queue before it
/// says that nothing has moved.
#[test]
fn a_slow_answer_is_not_the_fault_of_the_card() {
    for first in [0, 1, 4] {
        let (world, mut program) = start_full(5);
        program.pass(first * SECOND).unwrap();
        world.net().takes = 6 * SECOND;
        {
            let mut world = world.get();
            let at = world.now + 500 * MS;
            world.at_time.push((at, Event::SendAll));
            world.arrive(0, &packet(100, 1));
        }
        program.settle().unwrap();
        world.net().takes = 0;
        world.card().sends_at_once = true;
        while world.card().send(0) {}
        program.pass(10 * SECOND).unwrap();
        check_all(&world);
    }
}

/// A card may say that it needs no notifications. It gets all packets all the same.
#[test]
fn a_card_that_looks_by_itself() {
    let (world, mut program) = start();
    world.card().quiet(true);
    for round in 0..20 {
        world.net().send(&packet(100, round));
        world.card().arrive(&packet(200, round));
        program.settle().unwrap();
        world.card().look(0);
        world.card().look(1);
        program.settle().unwrap();
    }
    assert_eq!(world.net().got.len(), 20);
    check_all(&world);
    assert_eq!(world.card().sent.len(), 20);
    world.card().quiet(false);
    program.check_traffic(9);
}

#[test]
fn a_clock_that_ends_while_the_queue_is_full() {
    let (world, mut program) = start_full(1);
    program.pass(2 * SECOND).unwrap();
    world.get().happen(Event::EndClock);
    let time = program.ends_within(20 * SECOND).unwrap();
    assert!((3 * SECOND..=3_100 * MS).contains(&time), "after {time}");
}

#[test]
fn a_clock_that_ends_and_comes_back() {
    let (world, mut program) = start_full(1);
    program.pass(2 * SECOND).unwrap();
    world.get().happen(Event::EndClock);
    world.get().happen(Event::StartClock);
    assert_eq!(program.ends_within(2_900 * MS), None);
    assert!(program.ends_within(200 * MS).is_some());
}
