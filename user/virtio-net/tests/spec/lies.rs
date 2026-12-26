//! A card that lies in everything that it can write: it is broken, and the driver resets it. No
//! lie may lead to a panic, to a place that is given twice, or to RAM that is not for the card.

use virtio_net::End;

use crate::card::{HEADER, RECEIVE, SEND};
use crate::world::{Event, MS, Program, SECOND, Shared, packet};

/// Starts a driver whose queues have so many places. `waiting` packets wait to be sent.
fn start(size: u16, waiting: u8) -> (Shared, Program) {
    let world = Shared::new();
    world.card().sizes = [size, size];
    world.card().sends_at_once = false;
    let mut program = Program::start(&world).unwrap();
    for index in 0..waiting {
        world.net().send(&packet(100, index));
    }
    program.settle().unwrap();
    assert_eq!(world.card().held(SEND), waiting.into());
    (world, program)
}

/// The driver must find the lie, reset the card, and end.
fn check_broken(world: &Shared, program: &mut Program, what: &str) {
    let got = world.net().got.len();
    assert_eq!(program.settle(), Err(End::Broken), "{what}");
    assert!(world.card().is_reset(), "{what}");
    assert_eq!(
        world.net().got.len(),
        got,
        "{what}: a packet that nobody has sent"
    );
}

#[test]
fn a_place_that_does_not_exist() {
    for size in [4, 64] {
        for queue in [RECEIVE, SEND] {
            for head in [
                u32::from(size),
                u32::from(size) + 1,
                64,
                255,
                256,
                0xffff,
                0x1_0000,
                0x1_0001,
                0x8000_0000,
                u32::MAX,
            ] {
                let (world, mut program) = start(size, 2);
                world.card().finish(queue, head, 100);
                check_broken(
                    &world,
                    &mut program,
                    &format!("queue {queue}, place {head}"),
                );
            }
        }
    }
}

/// For sending, only two of the places belong to the card.
#[test]
fn a_place_that_the_card_has_not_got() {
    let (world, _) = start(64, 2);
    let held: Vec<u16> = world
        .card()
        .places(SEND)
        .iter()
        .map(|held| held.head)
        .collect();
    for head in 0..64 {
        if !held.contains(&head) {
            let (world, mut program) = start(64, 2);
            world.card().finish(SEND, head.into(), 0);
            check_broken(&world, &mut program, &format!("place {head}"));
        }
    }
}

#[test]
fn a_place_that_the_card_gives_back_twice() {
    for queue in [RECEIVE, SEND] {
        let (world, mut program) = start(64, 3);
        let head = world.card().places(queue)[0].head;
        if queue == SEND {
            world.card().send(0);
        } else {
            world.card().arrive(&packet(100, 1));
        }
        world.card().finish(queue, head.into(), 100);
        assert_eq!(program.settle(), Err(End::Broken), "queue {queue}");
        assert!(world.card().is_reset());
    }
    // The driver has already seen that this packet was sent.
    let (world, mut program) = start(64, 3);
    let head = world.card().places(SEND)[0].head;
    world.card().send(0);
    program.settle().unwrap();
    world.card().finish(SEND, head.into(), 0);
    check_broken(&world, &mut program, "a second time");
}

/// More places are finished than there are, or the number goes back.
#[test]
fn a_wrong_number_of_finished_places() {
    for size in [4_u16, 64] {
        for queue in [RECEIVE, SEND] {
            for more in [size + 1, size + 2, 128, 256, 0x7fff, 0x8000, 0xffff, 0xfffe] {
                let (world, mut program) = start(size, 4);
                world.card().count(queue, more);
                assert_eq!(program.settle(), Err(End::Broken), "queue {queue}, {more}");
                assert!(world.card().is_reset());
            }
        }
    }
    // For sending, the card can only have finished what it has got.
    let (world, mut program) = start(64, 4);
    world.card().count(SEND, 5);
    check_broken(&world, &mut program, "5 of 4");
}

/// Entries that the card has not written show place 0, which has come back only once.
#[test]
fn finished_places_without_an_entry() {
    let (world, mut program) = start(64, 4);
    world.card().count(RECEIVE, 2);
    check_broken(&world, &mut program, "empty entries");
}

#[test]
fn a_right_place_before_a_wrong_one() {
    for queue in [RECEIVE, SEND] {
        let (world, mut program) = start(64, 4);
        for _ in 0..3 {
            if queue == SEND {
                world.card().send(0);
            } else {
                world.card().arrive(&packet(100, 1));
            }
        }
        world.card().finish(queue, 64, 100);
        assert_eq!(program.settle(), Err(End::Broken));
        assert!(world.card().is_reset());
        // What came before the lie can get through or not, but nothing comes twice.
        assert!(world.net().got.len() <= 3);
    }
}

/// The length in the queue for sending is 0 for an honest card. The page speaks of lengths for
/// both queues, but the driver has asked the card to write nothing there.
#[test]
fn a_length_of_0_for_a_packet_that_was_sent() {
    let (world, mut program) = start(64, 4);
    while world.card().send(0) {}
    program.settle().unwrap();
    world.card().sends_at_once = true;
    program.check_traffic(1);
}

/// The card writes over the descriptors and the available ring. The driver must not read them, so
/// everything goes on, and each new place is described right again.
#[test]
fn junk_in_the_rings_of_the_driver() {
    for junk in [0, 1, 0x55, 0xff] {
        for size in [4, 64] {
            let (world, mut program) = start(size, 3);
            for round in 0..3 * size {
                world.card().scribble(junk);
                let seed = u8::try_from(round % 200).unwrap();
                world.card().arrive(&packet(100, seed));
                world.net().send(&packet(120, seed));
                world.card().send(0);
                // The card sees only what the driver writes for the new places, and checks that.
                restore(&world);
                program.settle().unwrap();
            }
            while world.card().send(0) {}
            program.settle().unwrap();
            let world = world.get();
            let net = world.net.as_ref().unwrap();
            assert_eq!(net.got.len(), usize::from(3 * size));
            assert!(net.given == world.card.sent);
        }
    }
}

/// The flags of the available ring are not written again for each place, so the card forgets its
/// own junk there.
fn restore(world: &Shared) {
    world.card().clear_flags();
}

/// The card changes a packet after it has given it back.
#[test]
fn a_packet_that_changes_later() {
    for step in 1..30 {
        let (world, mut program) = start(4, 0);
        let place = world.card().places(RECEIVE)[0].address;
        world.card().arrive(&packet(1_000, 1));
        let steps = world.get().steps;
        // Something else happens at this step, and the card writes at the same time.
        world
            .get()
            .at_step
            .push((steps + step, Event::Overwrite(place, vec![0; 1_526])));
        program.settle().unwrap();
        let net = world.net();
        assert_eq!(net.got.len(), 1);
        assert_eq!(net.got[0].len(), 1_000);
    }
}

/// The used ring changes at each step of the driver, while it reads it.
#[test]
fn a_used_ring_that_changes_while_the_driver_looks() {
    for step in 1..60 {
        for (head, length) in [(u32::MAX, 100), (0, u32::MAX), (0, 0), (70, 1_000)] {
            let (world, mut program) = start(8, 4);
            {
                let mut world = world.get();
                let steps = world.steps;
                let ring = world.card.used_entries(RECEIVE);
                let entry = [head.to_le_bytes(), length.to_le_bytes()].concat();
                let all = entry.repeat(8);
                world
                    .at_step
                    .push((steps + step, Event::Overwrite(ring, all)));
                for index in 0..5 {
                    world.card.arrive(&packet(100, index));
                }
            }
            // The driver may see the lie or not. The card and `net` check the rest.
            let end = program.settle();
            assert!(matches!(end, Ok(()) | Err(End::Broken)));
            assert!(world.net().got.len() <= 5);
        }
    }
}

#[test]
fn a_card_that_asks_for_a_reset() {
    // At any step of the first requests, and later.
    let steps = {
        let world = Shared::new();
        let program = Program::new(&world).unwrap();
        let before = world.get().steps;
        let mut program = program;
        program.settle().unwrap();
        world.get().steps - before
    };
    for step in 1..=steps + 1 {
        let world = Shared::new();
        let mut program = Program::new(&world).unwrap();
        let now = world.get().steps;
        world.get().at_step.push((now + step, Event::Fail));
        let end = program.settle();
        if world.get().at_step.is_empty() {
            assert_eq!(end, Err(End::Broken), "step {step}");
            assert!(world.card().is_reset());
        } else {
            world.get().at_step.clear();
            world.card().fail();
            assert_eq!(program.settle(), Err(End::Broken));
        }
    }
}

#[test]
fn it_asks_for_a_reset_without_net() {
    let world = Shared::new();
    world.get().end_net();
    let mut program = Program::start(&world).unwrap();
    world.card().fail();
    assert_eq!(program.settle(), Err(End::Broken));
    assert!(world.card().is_reset());
}

/// The card is pulled out: all bits are ones. The reset cannot succeed then.
#[test]
fn a_card_that_vanishes() {
    let steps = {
        let world = Shared::new();
        Program::start(&world).unwrap();
        world.get().steps
    };
    for step in 1..=steps {
        let world = Shared::new();
        world.get().at_step.push((step, Event::Vanish));
        let before = world.get().now;
        let end = match Program::start(&world) {
            Ok(mut program) => {
                world.card().interrupts = true;
                program.settle().unwrap_err()
            }
            Err(end) => end,
        };
        // Before the driver has found the registers, it cannot know what is there.
        assert!(
            end == End::Broken || step < 100 && end == End::Unusable,
            "{step}: {end:?}"
        );
        assert!(world.get().now - before <= 5_100 * MS);
    }
}

/// The reset at the end does not work. It still has to end, after 5 seconds.
#[test]
fn a_broken_card_that_does_not_reset() {
    let (world, mut program) = start(64, 0);
    world.card().reset_takes = None;
    let before = world.get().now;
    let bytes = [0; HEADER];
    world.card().write(0, &bytes, 3);
    assert_eq!(program.settle(), Err(End::Broken));
    let time = world.get().now - before;
    assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
}

/// The card interrupts without a reason, and not at all for a while.
#[test]
fn interrupts_at_random() {
    let (world, mut program) = start(64, 0);
    world.card().sends_at_once = true;
    let asked = world.net().asked.len();
    for _ in 0..100 {
        world.card().interrupts = true;
        program.settle().unwrap();
    }
    assert_eq!(world.net().asked.len(), asked);
    program.check_traffic(2);
}
