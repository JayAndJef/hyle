//! Disks, registers and settings with random contents. Whatever they hold, the driver must not
//! panic, must come to an end, and must keep to the promises that the disk on paper checks.

use nvme::Outcome;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::paper::Act;
use crate::world::{CLIENT, Job, Parts, World};

/// Starts the program, and then writes and reads. Returns the outcome.
fn try_out(change: impl FnOnce(&mut World)) -> Outcome {
    let mut parts = Parts::new(16, true, change);
    let outcome = parts.start();
    if outcome == Outcome::Serve {
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        let _ = computer.ask(Job::Write(0, 16));
        let _ = computer.ask(Job::Read(0, 16));
    }
    outcome
}

/// Places in a description that the driver looks at, and any others.
fn place(known: &'static [usize]) -> impl Strategy<Value = usize> {
    prop_oneof![4 => prop::sample::select(known), 1 => 0..4_096_usize]
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        8 => (0..1_000_u64).prop_map(Act::Work),
        1 => any::<u8>().prop_map(|code| Act::Status(0, code)),
        1 => (1..=u16::MAX).prop_map(Act::Id),
        1 => (1..=u16::MAX).prop_map(Act::Queue),
        1 => any::<u16>().prop_map(Act::Head),
        1 => Just(Act::Twice),
        1 => Just(Act::Stop),
        1 => Just(Act::Forget),
        1 => Just(Act::Vanish),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn registers_can_show_anything(
        values in vec(prop_oneof![any::<u32>(), 0..4_u32, Just(0x0046_0001), Just(u32::MAX)], 0..60),
        is_look in any::<bool>(),
    ) {
        let outcome = try_out(|world| {
            world.settings.look = is_look;
            world.junk = Some(values.into());
        });
        // Nobody answers, so it cannot work.
        prop_assert_ne!(outcome, Outcome::Serve);
        prop_assert_ne!(outcome, Outcome::Done);
    }

    #[test]
    fn settings_can_hold_anything(
        changes in vec((prop_oneof![0..0x100_usize, 0x10..0x28_usize, 0x34..0x54_usize, 0xb0..0xbc_usize], any::<u8>()), 1..6),
    ) {
        try_out(|world| {
            let before = world.disk.settings.clone();
            for (place, value) in changes {
                world.disk.settings[place] = value;
            }
            // Another address, or another list of capabilities, can lead the driver to registers
            // that the disk on paper does not have. Then none answers.
            let has_moved = |place: std::ops::Range<usize>| {
                world.disk.settings[place.clone()] != before[place]
            };
            world.disk.is_gone = has_moved(0x10..0x28) || has_moved(0x34..0xbc);
        });
    }

    #[test]
    fn descriptions_can_hold_anything(
        controller in vec((place(&[77, 111, 512, 513, 516, 525]), any::<u8>()), 0..3),
        namespace in vec(
            (place(&[0, 1, 7, 25, 26, 29, 82, 99, 132, 134, 136, 138]), any::<u8>()),
            0..3,
        ),
    ) {
        try_out(|world| {
            for (place, value) in controller {
                world.disk.controller[place] = value;
            }
            for (place, value) in namespace {
                world.disk.namespaces.get_mut(&1).unwrap()[place] = value;
            }
            // The highest number of a namespace is below 256 on paper.
            world.disk.controller[517..520].fill(0);
        });
    }

    #[test]
    fn the_first_answers_can_hold_anything(
        admin in vec(act(), 0..8),
        table in vec(act(), 0..12),
        blocks in vec(act(), 0..3),
        is_look in any::<bool>(),
    ) {
        try_out(|world| {
            world.settings.look = is_look;
            world.disk.admin_acts = admin.into();
            world.disk.table_acts = table.into();
            world.disk.acts = blocks.into();
        });
    }
}
