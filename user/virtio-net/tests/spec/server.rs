//! `net` is not there, does not want the card, ends at any moment, comes back, and lies.

use protocol::Error;
use virtio_net::Next;

use crate::card::{RECEIVE, SEND};
use crate::net::{ARRIVED, EXCHANGE, Lie, Net};
use crate::world::{Event, MS, Program, SECOND, Shared, packet};

/// Checks that the driver tries to connect once each second from `since` until `until`.
fn check_attempts(attempts: &[(u64, bool)], since: u64, until: u64) {
    let times: Vec<u64> = attempts.iter().map(|(at, _)| *at).collect();
    let first = *times.first().expect("it never tries");
    assert!(
        first - since <= 1_100 * MS,
        "it begins {} later",
        first - since
    );
    for pair in times.windows(2) {
        let distance = pair[1] - pair[0];
        assert!(
            (SECOND..=1_100 * MS).contains(&distance),
            "after {distance}"
        );
    }
    let last = until - times.last().unwrap();
    assert!(
        last <= 1_100 * MS,
        "it gives up after {}: {last}",
        times.len()
    );
}

#[test]
fn it_comes_later() {
    for (has_clock, seconds) in [(true, 60), (false, 8)] {
        comes_after(has_clock, seconds);
    }
}

/// Without a clock, the driver has to look at the time by itself, however long that takes.
#[test]
fn it_comes_much_later_without_a_clock() {
    comes_after(false, 60);
}

fn comes_after(has_clock: bool, seconds: u64) {
    let world = Shared::new();
    world.get().has_clock = has_clock;
    world.get().end_net();
    let begin = world.get().now;
    let mut program = Program::start(&world).unwrap();
    assert_eq!(program.next == Next::Soon, !has_clock);
    program.pass(seconds * SECOND + 500 * MS).unwrap();
    let now = world.get().now;
    check_attempts(&world.get().attempts, begin, now);
    world.get().start_net();
    program.pass(1_100 * MS).unwrap();
    program.check_traffic(1);
    assert_eq!(program.next, Next::Wait);
    let count = world.get().attempts.len();
    program.pass(30 * SECOND).unwrap();
    assert_eq!(world.get().attempts.len(), count);
}

#[test]
fn it_refuses_the_connection() {
    for error in [
        Error::LimitReached,
        Error::NotAllowed,
        Error::OutOfMemory,
        Error::Gone,
    ] {
        let world = Shared::new();
        world.get().refuses_connection = Some(error.into());
        let begin = world.get().now;
        let mut program = Program::start(&world).unwrap();
        program.pass(5 * SECOND + 500 * MS).unwrap();
        let now = world.get().now;
        check_attempts(&world.get().attempts, begin, now);
        world.get().refuses_connection = None;
        program.pass(1_100 * MS).unwrap();
        program.check_traffic(1);
    }
}

#[test]
fn what_arrives_without_net_is_dropped() {
    let world = Shared::new();
    let mut program = Program::start(&world).unwrap();
    program.check_traffic(1);
    let end = world.get().now;
    world.get().end_net();
    let count = world.get().attempts.len();
    for index in 0..400 {
        // The card always has a place, and no packet waits for the next server.
        assert!(world.card().arrive(&packet(500, 77)));
        if index % 30 == 0 {
            program.pass(300 * MS).unwrap();
        }
    }
    program.settle().unwrap();
    {
        let world = world.get();
        check_attempts(&world.attempts[count..], end, world.now);
    }
    world.get().start_net();
    program.pass(1_100 * MS).unwrap();
    let number = world.net().known.unwrap().number;
    assert_eq!(number, 0x5254_0012_3456);
    assert!(world.net().got.is_empty());
    program.check_traffic(2);
}

/// The packets that the card has already stay there, and count for the new `net` too.
#[test]
fn it_ends_with_a_full_queue() {
    let world = Shared::new();
    let mut program = Program::start(&world).unwrap();
    world.card().sends_at_once = false;
    for index in 0..100 {
        world.net().send(&packet(100, index));
    }
    program.settle().unwrap();
    world.get().happen(Event::ReplaceNet);
    for index in 0..10 {
        world.net().send(&packet(200, index));
    }
    program.pass(1_100 * MS).unwrap();
    assert_eq!(world.net().waiting.len(), 10);
    while world.card().send(0) {}
    program.settle().unwrap();
    while world.card().send(0) {}
    program.settle().unwrap();
    let card = world.card();
    let expected: Vec<_> = (0..10).map(|index| packet(200, index)).collect();
    assert_eq!(card.sent.len(), 74);
    assert_eq!(card.sent[64..], expected);
}

/// The 5 seconds of a full queue go on without `net`, next to the attempts to connect.
#[test]
fn it_ends_and_the_card_is_broken() {
    for has_clock in [true, false] {
        let world = Shared::new();
        world.get().has_clock = has_clock;
        let mut program = Program::start(&world).unwrap();
        world.card().sends_at_once = false;
        for index in 0..64 {
            world.net().send(&packet(100, index));
        }
        program.settle().unwrap();
        world.get().end_net();
        let count = world.get().attempts.len();
        let begin = world.get().now;
        let time = program.ends_within(20 * SECOND).unwrap();
        assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
        let world = world.get();
        check_attempts(&world.attempts[count..], begin, world.now);
    }
}

#[test]
fn it_does_not_want_the_card() {
    for has_clock in [true, false] {
        let world = Shared::new();
        world.get().has_clock = has_clock;
        world.net().wants = false;
        let mut program = Program::start(&world).unwrap();
        for index in 0..100_u8 {
            // Neither a signal nor a packet leads to an earlier offer.
            world.card().arrive(&packet(100, index));
            world.net().signals = true;
            world.card().plug(index % 2 == 0);
            program.pass(100 * MS).unwrap();
        }
        {
            let net = world.net();
            // `net` itself checks that a second lies between two of them.
            assert_eq!(
                net.count_of(ARRIVED),
                net.asked.len(),
                "no other request makes sense"
            );
            assert!(
                (9..=11).contains(&net.asked.len()),
                "{} offers",
                net.asked.len()
            );
            check_offers(&net);
        }
        assert_eq!(world.get().attempts.len(), 1);
        world.net().wants = true;
        program.pass(1_100 * MS).unwrap();
        assert!(world.net().got.is_empty());
        program.check_traffic(3);
    }
}

/// All offers name the same card.
fn check_offers(net: &Net) {
    for asked in &net.asked {
        assert_eq!((asked.words[0], asked.words[2]), (0x5254_0012_3456, 1_514));
    }
}

/// A signal can come without a reason, and one that comes early must not be lost.
#[test]
fn signals_at_every_moment() {
    let world = Shared::new();
    let mut program = Program::start(&world).unwrap();
    for _ in 0..3 {
        world.net().signals = true;
        program.settle().unwrap();
    }
    program.check_traffic(4);
    for step in 1..40 {
        let world = Shared::new();
        let mut program = Program::start(&world).unwrap();
        let steps = world.get().steps;
        world
            .get()
            .at_step
            .push((steps + step, Event::Send(packet(50, 2))));
        world.net().send(&packet(60, 1));
        world.card().arrive(&packet(70, 3));
        program.settle().unwrap();
        let has_happened = world.get().at_step.is_empty();
        assert_eq!(
            world.card().sent.len(),
            1 + usize::from(has_happened),
            "step {step}"
        );
    }
}

/// Does something with much traffic in both directions, where `event` happens at a certain step.
/// Returns how many steps it was. Afterwards, everything must work again.
fn with_event(step: u64, events: &[Event], has_clock: bool) -> u64 {
    let world = Shared::new();
    world.get().has_clock = has_clock;
    // The first queue is small, so that it gets full.
    world.card().sizes = [8, 4];
    let mut program = Program::new(&world).unwrap();
    let before = world.get().steps;
    for event in events {
        world.get().at_step.push((before + step, event.clone()));
    }
    world.net().send(&packet(80, 1));
    program.settle().unwrap();
    for round in 0..3_u8 {
        world.card().sends_at_once = round != 1;
        for index in 0..6 {
            world.get().happen(Event::Send(packet(90, index)));
            world.card().arrive(&packet(100, index));
        }
        world.card().plug(round == 1);
        program.settle().unwrap();
        while world.card().send(0) {}
        program.settle().unwrap();
    }
    let steps = world.get().steps - before;
    world.get().at_step.clear();
    world.card().sends_at_once = true;
    program.pass(5 * SECOND).unwrap();
    world.get().start_net();
    program.pass(3 * SECOND).unwrap();
    assert_eq!(world.net().known.map(|known| known.has_cable), Some(false));
    {
        let mut world = world.get();
        // Every place has come back.
        assert_eq!((world.card.held(RECEIVE), world.card.held(SEND)), (8, 0));
        let connects = world.attempts.iter().filter(|(_, has_worked)| *has_worked);
        assert!(connects.count() <= 3, "it connects again and again");
        // Nothing comes twice, nothing in the wrong order, and nothing that nobody has sent.
        let got = world.net.as_ref().unwrap().got.clone();
        let mut all = (0..3_u8).flat_map(|_| (0..6).map(|index| packet(100, index)));
        assert!(got.iter().all(|packet| all.any(|other| other == *packet)));
        world.net.as_mut().unwrap().got.clear();
    }
    program.check_traffic(5);
    steps
}

fn at_every_step(events: &[Event], has_clock: bool) {
    let steps = with_event(u64::MAX / 2, &[], has_clock);
    assert!(steps > 50);
    for step in 1..=steps {
        with_event(step, events, has_clock);
    }
}

#[test]
fn it_ends_at_every_step() {
    at_every_step(&[Event::EndNet], true);
}

#[test]
fn it_ends_at_every_step_without_a_clock() {
    at_every_step(&[Event::EndNet], false);
}

#[test]
fn it_is_replaced_at_every_step() {
    at_every_step(&[Event::ReplaceNet], true);
}

#[test]
fn it_ends_with_the_clock_at_every_step() {
    at_every_step(&[Event::EndNet, Event::EndClock], true);
}

#[test]
fn the_clock_is_replaced_at_every_step() {
    at_every_step(&[Event::EndClock, Event::StartClock], true);
}

#[test]
fn it_comes_back_after_some_time() {
    for milliseconds in (0..2_500).step_by(83) {
        let world = Shared::new();
        let mut program = Program::start(&world).unwrap();
        world.get().end_net();
        let now = world.get().now;
        world
            .get()
            .at_time
            .push((now + milliseconds * MS, Event::StartNet));
        program.pass((milliseconds + 1_050) * MS).unwrap();
        program.check_traffic(7);
    }
}

/// The new one ends too, again and again.
#[test]
fn it_crashes_often() {
    let world = Shared::new();
    let mut program = Program::start(&world).unwrap();
    for round in 0..60_u64 {
        world.get().end_net();
        program.pass(round * 37 * MS).unwrap();
        world.get().start_net();
        world.card().arrive(&packet(100, 1));
        program.pass(round * 53 % 1_300 * MS).unwrap();
    }
    let attempts = world.get().attempts.clone();
    let failed = attempts.windows(2).filter(|pair| !pair[0].1);
    for pair in failed {
        assert!(pair[1].0 - pair[0].0 >= SECOND);
    }
    world.get().start_net();
    program.pass(1_100 * MS).unwrap();
    program.check_traffic(6);
}

/// Answers that break the protocol, and errors that make no sense, instead of each of the first
/// answers. Afterwards `net` is honest again, and remembers what it has done.
#[test]
fn it_lies_once() {
    let error = |number| (number, [0; 4]);
    let right = |words: [u64; 4]| (0, words);
    let answers = [
        error(1),
        (2, [1, 0, 0, 0]),
        error(3),
        error(4),
        error(5),
        error(6),
        error(8),
        error(100),
        error(u64::MAX),
        right([0; 4]),
        right([1, 0, 0, 0]),
        right([0, 1, 0, 0]),
        right([64, 0, 0, 0]),
        right([65, 0, 0, 0]),
        right([u64::MAX; 4]),
        right([0, 2, 0, 0]),
        right([0, 0, 0, 1]),
    ];
    for (label, words) in answers {
        for is_done in [true, false] {
            for count in 0..5 {
                let lie = if is_done {
                    Lie::Instead(label, words)
                } else {
                    Lie::Refuses(label, words)
                };
                let world = Shared::new();
                world.card().sizes = [4, 2];
                world.net().lies.push_back((count, lie));
                let mut program = Program::new(&world).unwrap();
                for index in 0..4 {
                    world.net().send(&packet(60, index));
                    world.card().arrive(&packet(60, index));
                    world.card().plug(index % 2 == 0);
                    program.settle().unwrap();
                }
                world.card().plug(true);
                program.pass(5 * SECOND).unwrap();
                let what = format!("{lie:?} after {count}");
                assert_eq!(world.card().held(SEND), 0, "{what}");
                assert!(world.net().lies.is_empty(), "{what}");
                let known = world.net().known;
                assert!(
                    known.is_some_and(|known| known.has_cable),
                    "{what}: {known:?}"
                );
                // A signal is enough to get everything going again.
                world.net().waiting.clear();
                world.net().got.clear();
                world.net().signals = true;
                program.settle().unwrap();
                program.check_traffic(9);
            }
        }
    }
}

/// It has no card, although it has said yes, and answers `exchange` with `NotFound`. The driver has
/// to offer the card again. Nothing else, such as the cable, tells it.
#[test]
fn it_forgets_the_card() {
    for is_late in [true, false] {
        let world = Shared::new();
        if !is_late {
            world
                .net()
                .lies
                .push_back((0, Lie::Refuses(0, [1, 0, 0, 0])));
        }
        let mut program = Program::start(&world).unwrap();
        if is_late {
            program.check_traffic(1);
            world.net().has_lied = true;
            world.net().known = None;
            world.card().arrive(&packet(100, 1));
        }
        program.pass(2_100 * MS).unwrap();
        assert!(world.net().known.is_some());
        assert_eq!(world.net().count_of(ARRIVED), 2);
        program.check_traffic(2);
    }
}

/// It answers nothing right any more. The driver goes on, and does not ask without a pause.
#[test]
fn it_lies_always() {
    for (label, words) in [
        (3, [0; 4]),
        (4, [0; 4]),
        (5, [0; 4]),
        (8, [0; 4]),
        (0, [2, 0, 0, 0]),
        (0, [1, 0, 0, 0]),
        (0, [0; 4]),
        (0, [0, 1, 0, 0]),
        (u64::MAX, [u64::MAX; 4]),
    ] {
        let world = Shared::new();
        for _ in 0..200_000 {
            world.net().lies.push_back((0, Lie::Refuses(label, words)));
        }
        let mut program = Program::new(&world).unwrap();
        for index in 0..200 {
            world.card().arrive(&packet(60, index));
            // Each round of the driver comes to an end.
            for _ in 0..20 {
                program.round().unwrap();
            }
            program.next = Next::Wait;
            let mut world = world.get();
            world.now += 20 * MS;
            if world.alarm.is_some_and(|alarm| alarm <= world.now) {
                world.alarm = None;
                world.signals.alarm = true;
            }
        }
        assert_eq!(world.card().held(RECEIVE), 64, "{label}, {words:?}");
        assert!(world.net().asked.len() < 10_000, "{label}, {words:?}");
        let count = world.net().count_of(ARRIVED);
        assert!(
            count <= 210,
            "{count} offers in 4 seconds after {label}, {words:?}"
        );
    }
}

/// It says that there is more, and brings nothing.
#[test]
fn it_always_has_more() {
    let world = Shared::new();
    let mut program = Program::start(&world).unwrap();
    for _ in 0..100_000 {
        world
            .net()
            .lies
            .push_back((0, Lie::Refuses(0, [0, 1, 0, 0])));
    }
    world.net().signals = true;
    world.card().plug(false);
    let mut rounds = 0;
    // The driver still looks at everything else.
    while world.net().labels().last() != Some(&crate::net::CABLE) && rounds < 50 {
        program.round().unwrap();
        world.card().arrive(&packet(60, 1));
        rounds += 1;
        if world.net().count_of(crate::net::CABLE) > 0 {
            break;
        }
    }
    assert_ne!(world.net().count_of(crate::net::CABLE), 0);
    world.net().lies.clear();
    world.card().plug(true);
    world.net().signals = true;
    program.settle().unwrap();
    program.pass(3 * SECOND).unwrap();
    world.net().got.clear();
    program.check_traffic(8);
}

/// It takes long for each answer, but nothing gets lost.
#[test]
fn it_is_slow() {
    for takes in [300 * MS, 2 * SECOND, 7 * SECOND] {
        let world = Shared::new();
        world.net().takes = takes;
        let mut program = Program::start(&world).unwrap();
        for index in 0..30 {
            world.net().send(&packet(100, index));
            world.get().arrive(0, &packet(200, index));
            world.card().plug(index % 4 != 0);
            program.pass(100 * MS).unwrap();
        }
        program.settle().unwrap();
        let world = world.get();
        let net = world.net.as_ref().unwrap();
        assert!(net.got == world.arrived);
        assert!(net.given == world.card.sent);
        assert_eq!((net.got.len(), net.given.len()), (30, 30));
        assert_eq!(world.attempts.len(), 1);
        assert_eq!(net.count_of(ARRIVED), 1);
        assert_ne!(net.count_of(EXCHANGE), 0);
    }
}
