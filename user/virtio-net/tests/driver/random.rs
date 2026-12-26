//! Random sequences: whatever happens, packets arrive whole, once and in order, and everything works
//! again as soon as nobody disturbs it.

use proptest::prelude::*;
use virtio_net::End;

use crate::card::{RECEIVE, SEND};
use crate::packet;
use crate::world::{MS, Program, SECOND, Shared};

#[derive(Clone, Debug)]
enum Step {
    Arrive(usize, usize),
    Send(usize, usize),
    Slow(bool),
    Finish(usize),
    Cable(bool),
    EndNet,
    StartNet,
    EndClock,
    StartClock,
    Crash,
    Pass(u64),
    /// The card writes this about a place into one of its queues.
    Lie(bool, u32, u32),
    /// It adds this to the number of finished places.
    Count(bool, u16),
    Scribble(bool),
    Stop,
    AlwaysMore(bool),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => (1..70_usize, 0..=1_514_usize).prop_map(|(count, size)| Step::Arrive(count, size)),
        8 => (1..150_usize, 0..=1_600_usize).prop_map(|(count, size)| Step::Send(count, size)),
        2 => any::<bool>().prop_map(Step::Slow),
        3 => (1..70_usize).prop_map(Step::Finish),
        3 => any::<bool>().prop_map(Step::Cable),
        2 => Just(Step::EndNet),
        3 => Just(Step::StartNet),
        1 => Just(Step::EndClock),
        2 => Just(Step::StartClock),
        1 => Just(Step::Crash),
        6 => (0..3_000_u64).prop_map(|time| Step::Pass(time * MS)),
        1 => (any::<bool>(), 0..70_u32, 0..1_600_u32).prop_map(|(q, p, l)| Step::Lie(q, p, l)),
        1 => (any::<bool>(), any::<u16>()).prop_map(|(queue, more)| Step::Count(queue, more)),
        1 => any::<bool>().prop_map(Step::Scribble),
        1 => Just(Step::Stop),
        1 => any::<bool>().prop_map(Step::AlwaysMore),
    ]
}

fn queue(is_send: bool) -> usize {
    if is_send { SEND } else { RECEIVE }
}

/// Checks that `some` come from `all`, in the same order and none twice.
fn check_order(some: &[Vec<u8>], all: &[Vec<u8>]) {
    let mut all = all.iter();
    for packet in some {
        assert!(all.any(|other| other == packet), "a wrong packet");
    }
}

/// Returns a packet whose first bytes say which one it is.
fn numbered(number: usize, size: usize) -> Vec<u8> {
    let mut packet = packet(number, size);
    let count = size.min(8);
    packet[..count].copy_from_slice(&(number as u64).to_le_bytes()[..count]);
    packet
}

fn run(steps: Vec<Step>) {
    let world = Shared::new();
    let mut program = Program::start(&world, 12).unwrap();
    let mut programs = 12;
    let (mut from_card, mut from_net) = (Vec::new(), Vec::new());
    let mut arrived = Vec::new();
    // Whether the card has lied. Then what arrives can be anything.
    let mut has_lied = false;
    let mut restart = |world: &Shared| {
        programs += 1;
        world.card().is_slow = false;
        Program::start(world, programs).unwrap()
    };
    for step in steps {
        let mut is_crash = false;
        let mut time = 0;
        match step {
            Step::Arrive(count, size) => {
                for _ in 0..count {
                    let packet = numbered(from_card.len(), size);
                    from_card.push(packet.clone());
                    world.card().receive(&packet);
                }
            }
            Step::Send(count, size) => {
                if let Some(net) = &mut world.get().net {
                    for _ in 0..count {
                        let packet = numbered(from_net.len(), size);
                        from_net.push(packet.clone());
                        net.send(&packet);
                    }
                }
            }
            Step::Slow(is_slow) => world.card().is_slow = is_slow,
            Step::Finish(count) => drop(world.card().send(count)),
            Step::Cable(has_cable) => world.card().plug(has_cable),
            Step::EndNet => {
                if let Some(net) = &mut world.get().net {
                    arrived.append(&mut net.arrived);
                }
                world.get().end_net();
            }
            Step::StartNet => world.get().start_net(),
            Step::EndClock => world.get().end_clock(),
            Step::StartClock => world.get().has_clock = true,
            Step::Crash => is_crash = true,
            Step::Pass(microseconds) => time = microseconds,
            Step::Lie(is_send, place, length) if world.card().is_ready() => {
                has_lied = true;
                world.card().has_lied = true;
                world.card().finish(queue(is_send), place, length);
            }
            Step::Count(is_send, more) if world.card().is_ready() => {
                has_lied = true;
                world.card().has_lied = true;
                world.card().count(queue(is_send), more);
            }
            Step::Scribble(is_send) if world.card().is_ready() => {
                world.card().scribble(queue(is_send));
            }
            Step::Stop => world.card().stop(),
            Step::AlwaysMore(always) => {
                if let Some(net) = &mut world.get().net {
                    net.always_has_more = always;
                }
            }
            Step::Lie(..) | Step::Count(..) | Step::Scribble(..) => {}
        }
        if is_crash {
            program = restart(&world);
        }
        if let Err(end) = program.pass(time) {
            assert_eq!(end, End::Broken);
            program = restart(&world);
        }
        if has_lied {
            // The card itself does not know any more what it has. So begin with a new driver.
            program = restart(&world);
            has_lied = false;
            arrived.clear();
            world.card().sent.clear();
            if let Some(net) = &mut world.get().net {
                net.arrived.clear();
            }
        }
    }
    if let Some(net) = &mut world.get().net {
        arrived.append(&mut net.arrived);
    }
    let possible = |packets: &[Vec<u8>]| {
        let packets = packets.iter();
        let packets = packets.filter(|packet| (14..=1_514).contains(&packet.len()));
        packets.cloned().collect::<Vec<_>>()
    };
    check_order(&arrived, &possible(&from_card));
    check_order(&world.card().sent, &possible(&from_net));

    // Now everything works again.
    world.get().has_clock = true;
    world.get().start_net();
    world.net().always_has_more = false;
    world.card().is_slow = false;
    world.card().send(usize::MAX);
    world.card().plug(true);
    program.pass(3 * SECOND).unwrap();
    world.card().receive(&packet(1, 1_000));
    world.net().send(&packet(2, 1_000));
    program.settle().unwrap();
    assert!(world.net().has_cable && world.net().to_send.is_empty());
    assert_eq!(world.net().arrived.last(), Some(&packet(1, 1_000)));
    assert_eq!(world.card().sent.last(), Some(&packet(2, 1_000)));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

    #[test]
    fn any_sequence(steps in proptest::collection::vec(step(), 1..60)) {
        run(steps);
    }
}
