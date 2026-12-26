//! The cable: `net` always knows whether it is plugged in.

use crate::card::{MAC, STATUS, VERSION_1};
use crate::net::{ARRIVED, CABLE};
use crate::world::{Event, MS, Program, SECOND, Shared, packet};

fn cable(world: &Shared) -> bool {
    world.net().known.unwrap().has_cable
}

#[test]
fn it_is_told_at_the_start() {
    for has_cable in [true, false] {
        // Only the lowest bit counts.
        for junk in [0, 0xfffe] {
            let world = Shared::new();
            world.card().has_cable = has_cable;
            world.card().junk = junk;
            Program::start(&world).unwrap();
            assert_eq!(cable(&world), has_cable);
            assert_eq!(world.net().asked[0].words[1], u64::from(has_cable));
            assert_eq!(world.net().count_of(CABLE), 0);
        }
    }
}

#[test]
fn every_change_is_told() {
    let world = Shared::new();
    world.card().junk = 0xfffe;
    let mut program = Program::start(&world).unwrap();
    // More often than the generation has values.
    for round in 1..=600_usize {
        let has_cable = round % 2 == 0;
        world.card().plug(has_cable);
        program.settle().unwrap();
        assert_eq!(cable(&world), has_cable);
        assert_eq!(world.net().count_of(CABLE), round);
    }
    assert_eq!(world.net().count_of(ARRIVED), 1);
    program.check_traffic(1);
}

#[test]
fn a_card_that_cannot_say_it() {
    let world = Shared::new();
    world.card().offers = VERSION_1 | MAC;
    world.card().has_cable = false;
    let mut program = Program::start(&world).unwrap();
    // The card panics if the driver reads the status all the same.
    assert!(cable(&world));
    world.card().interrupts = true;
    program.settle().unwrap();
    assert_eq!(world.net().count_of(CABLE), 0);
    // It counts as plugged in, so a full queue ends the driver.
    world.card().sends_at_once = false;
    for index in 0..64 {
        world.net().send(&packet(60, index));
    }
    let time = program.ends_within(20 * SECOND).unwrap();
    assert!((5 * SECOND..=5_100 * MS).contains(&time), "after {time}");
    assert_eq!(world.card().accepted & STATUS, 0);
}

#[test]
fn it_changes_before_net_has_the_card() {
    for wants in [true, false] {
        let world = Shared::new();
        if wants {
            world.get().end_net();
        } else {
            world.net().wants = false;
        }
        let mut program = Program::start(&world).unwrap();
        program.pass(300 * MS).unwrap();
        world.card().plug(false);
        program.pass(300 * MS).unwrap();
        world.get().start_net();
        world.net().wants = true;
        program.pass(2 * SECOND).unwrap();
        // The last offer names the cable, so nothing has to follow.
        assert!(!cable(&world));
        assert_eq!(world.net().count_of(CABLE), 0);
        assert_eq!(
            world
                .net()
                .asked
                .iter()
                .rfind(|asked| asked.label == ARRIVED)
                .unwrap()
                .words[1],
            0
        );
    }
}

/// It is pulled out or comes back at every step of the start and of the first requests.
#[test]
fn it_changes_at_every_step() {
    let steps = {
        let world = Shared::new();
        Program::start(&world).unwrap();
        world.get().steps
    };
    for step in 1..=steps + 2 {
        for has_cable in [true, false] {
            let world = Shared::new();
            world.card().has_cable = !has_cable;
            world.get().at_step.push((step, Event::Plug(has_cable)));
            let mut program = Program::start(&world).unwrap();
            // Before the card is ready, it does not tell anybody of a change.
            program.settle().unwrap();
            world.get().at_step.clear();
            assert_eq!(
                cable(&world),
                world.card().has_cable,
                "step {step} of {steps}"
            );
        }
    }
}

/// Packets still go in both directions, as long as the card takes them.
#[test]
fn packets_without_a_cable() {
    let world = Shared::new();
    world.card().has_cable = false;
    let mut program = Program::start(&world).unwrap();
    program.check_traffic(1);
}
