//! A card and a server that lie.

use protocol::network_cards::{Answer, Request};
use protocol::{Error, Failure};
use virtio_net::End;

use crate::card::{PaperCard, RECEIVE, SEND};
use crate::world::{SECOND, Shared};
use crate::{begin, packet};

/// Lets a card that works do something, and checks that the driver resets it and ends.
#[track_caller]
fn ends(lie: impl FnOnce(&mut PaperCard)) {
    let (world, mut program) = begin();
    world.card().receive(&packet(1, 60));
    world.net().send(&packet(2, 60));
    program.settle().unwrap();
    let resets = world.card().resets;
    lie(&mut world.card());
    world.card().interrupts = true;
    assert_eq!(program.settle(), Err(End::Broken));
    let is_gone = world.card().is_gone;
    assert_eq!(world.card().resets, resets + u32::from(!is_gone));
}

#[test]
fn places_that_the_card_does_not_have() {
    ends(|card| card.finish(RECEIVE, 64, 100));
    ends(|card| card.finish(RECEIVE, u32::MAX, 100));
    // 65,536 must not look like 0.
    ends(|card| card.finish(RECEIVE, 0x1_0000, 100));
    ends(|card| {
        card.finish(RECEIVE, 7, 100);
        card.finish(RECEIVE, 7, 100);
    });
    // The driver has all places for sending.
    for place in 0..64 {
        ends(|card| card.finish(SEND, place, 0));
    }
}

#[test]
fn wrong_numbers_of_places() {
    for more in [65, 1_000, 0x8000, 0xffff] {
        ends(|card| card.count(RECEIVE, more));
    }
    for more in [1, 64, 0xffff] {
        ends(|card| card.count(SEND, more));
    }
}

#[test]
fn wrong_lengths() {
    for length in [0, 1, 11, 1_527, 2_048, 65_536 + 100, u32::MAX] {
        ends(|card| card.finish(RECEIVE, 9, length));
    }
}

#[test]
fn a_card_that_stops() {
    ends(PaperCard::stop);
    ends(PaperCard::forget);
    ends(|card| card.is_gone = true);
}

#[test]
fn a_card_that_says_it_has_written_more_than_it_has() {
    let (world, mut program) = begin();
    // Every place holds a packet once.
    for number in 0..64 {
        world.card().receive(&packet(number, 1_514));
        program.settle().unwrap();
    }
    world.net().arrived.clear();
    assert!(world.card().receive_bytes(&[3; 40], 1_526));
    program.settle().unwrap();
    let arrived = world.net().arrived.pop().unwrap();
    assert_eq!(arrived[..28], [3; 28]);
    assert_eq!(arrived[28..], [0; 1_486], "nothing of another packet");
}

#[test]
fn a_card_that_changes_what_belongs_to_the_driver() {
    let (world, mut program) = begin();
    for number in 0..200 {
        world.card().scribble(RECEIVE);
        world.card().scribble(SEND);
        assert!(world.card().receive(&packet(number, 60)));
        world.net().send(&packet(number, 70));
        program.settle().unwrap();
    }
    assert_eq!(world.net().arrived.len(), 200);
    assert_eq!(world.card().sent.len(), 200);
}

#[test]
fn a_card_that_interrupts_all_the_time() {
    let (world, mut program) = begin();
    for _ in 0..1_000 {
        world.card().interrupts = true;
        program.settle().unwrap();
    }
    assert!(world.net().requests.len() < 5);
}

#[test]
fn a_server_that_lies() {
    let more = Answer::Exchange {
        count: 65,
        has_more: true,
    };
    for lie in [
        Ok(more),
        Ok(Answer::Gone),
        Ok(Answer::Arrived { is_wanted: true }),
        Err(Failure::Malformed),
        Err(Error::NotFound.into()),
        Err(Error::NotAllowed.into()),
        Err(Error::Gone.into()),
    ] {
        let (world, mut program) = begin();
        world.net().lies.push_back(lie);
        world.card().receive(&packet(1, 60));
        program.settle().unwrap();
        assert!(world.card().sent.is_empty());
        // Such a server still has the card, so the driver takes that back first.
        program.pass(3 * SECOND).unwrap();
        world.net().send(&packet(2, 60));
        world.card().receive(&packet(3, 60));
        program.settle().unwrap();
        assert_eq!(world.card().sent, [packet(2, 60)], "{lie:?}");
        assert_eq!(world.net().arrived, [packet(3, 60)], "{lie:?}");
    }
}

#[test]
fn a_server_that_always_has_more() {
    let world = Shared::new();
    world.net().always_has_more = true;
    let mut program = crate::Program::start(&world, 12).unwrap();
    program.pass(100 * SECOND).unwrap();
    assert!(program.rounds < 10, "{}", program.rounds);
}

#[test]
fn a_server_that_ends_after_an_answer() {
    let (world, mut program) = begin();
    // With the wrong answers at each step of a new connection.
    for lies in 0..5 {
        world.get().end_net();
        world.get().start_net();
        for _ in 0..lies {
            world.net().lies.push_back(Err(Error::Gone.into()));
        }
        program.pass(10 * SECOND).unwrap();
        assert!(world.net().card.is_some());
        let last = *world.net().requests.last().unwrap();
        assert!(matches!(last, Request::Exchange { .. }));
    }
}
