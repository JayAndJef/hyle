//! The codes at the end, and the reset alone.

use protocol::Error;
use virtio_net::{End, reset};

use crate::card::{ACCESS_PLATFORM, Layout, MAC, VERSION_1};
use crate::world::{MS, Program, SECOND, Shared, packet};

#[test]
fn the_codes() {
    let codes = [End::Done, End::Broken, End::Unusable, End::CannotStart].map(End::code);
    assert_eq!(codes, [0, 1, 2, 3]);
}

/// The reset touches nothing else: the card stays switched off, and no interrupt is needed.
#[test]
fn only_a_reset() {
    for (takes, expected) in [
        (Some(0), End::Done),
        (Some(700 * MS), End::Done),
        (Some(4_900 * MS), End::Done),
        (Some(5_200 * MS), End::Broken),
        (None, End::Broken),
    ] {
        for layout in [Layout::usual(), Layout::small()] {
            let world = Shared::with(layout);
            world.card().reset_takes = takes;
            let before = world.get().now;
            assert_eq!(reset(world.clone()), expected, "{takes:?}");
            let time = world.get().now - before;
            assert!(time <= 5_100 * MS, "after {time}");
            let world = world.get();
            assert_eq!(world.card.is_reset(), expected == End::Done);
            assert_eq!(world.card.resets, 1);
            assert_eq!((world.switched_on, world.messages), (0, 0));
            assert_eq!((world.attempts.len(), world.alarm), (0, None));
            assert!(world.root.server().requests().is_empty(), "it needs no RAM");
        }
    }
}

/// A card that the driver could not use can still write to RAM, so the reset must work.
#[test]
fn a_reset_of_a_card_that_cannot_be_used() {
    for is_limited in [true, false] {
        let world = Shared::new();
        world.get().is_limited = is_limited;
        let mut card = world.card();
        card.offers = 0;
        card.sizes = [0, 0];
        card.refuses_vectors = true;
        drop(card);
        assert_eq!(reset(world.clone()), End::Done);
        assert!(world.card().is_reset());
    }
}

#[test]
fn a_reset_that_cannot_work() {
    let world = Shared::new();
    world.card().is_gone = true;
    assert_ne!(reset(world), End::Done);
    let world = Shared::new();
    world.get().has_pci = false;
    assert_eq!(reset(world), End::CannotStart);
    let mut layout = Layout::usual();
    layout.settings[0x34] = 0;
    assert_ne!(reset(Shared::with(layout)), End::Done);
}

/// The driver crashes with packets on their way in both directions. `init` starts it
/// for a reset, and then as a new program.
#[test]
fn a_new_driver_after_a_crash() {
    for is_limited in [true, false] {
        for number in 41..60 {
            let world = Shared::new();
            world.get().is_limited = is_limited;
            world.get().root.server().limit_devices(is_limited);
            world.card().offers |= ACCESS_PLATFORM;
            let mut program = Program::start(&world).unwrap();
            world.card().sends_at_once = false;
            for index in 0..80 {
                world.net().send(&packet(100, index));
            }
            program.settle().unwrap();
            world.card().arrive(&packet(100, 1));
            drop(program);
            world.get().restart();
            assert_eq!(reset(world.clone()), End::Done);
            assert!(world.card().is_reset());
            world.get().restart();
            world.card().sends_at_once = true;
            world.net().waiting.clear();
            let mut program = Program::with_number(&world, number).unwrap();
            program.settle().unwrap();
            assert!(world.net().got.is_empty(), "a packet for the old driver");
            program.check_traffic(2);
        }
    }
}

#[test]
fn pci_does_not_answer() {
    let world = Shared::new();
    world.get().has_pci = false;
    assert_eq!(Program::new(&world).err(), Some(End::CannotStart));
}

#[test]
fn pci_does_not_switch_it_on() {
    for error in [
        Error::Gone,
        Error::NotAllowed,
        Error::InvalidArgument(protocol::Argument::Word1),
    ] {
        let world = Shared::new();
        world.get().switch_on = Err(error.into());
        assert_eq!(Program::new(&world).err(), Some(End::CannotStart));
        assert!(!world.card().is_live());
    }
}

/// Without the registers, there is no way to reset the card. The page does not say whether this
/// is 2 or 3.
#[test]
fn registers_that_the_program_may_not_use() {
    for page in Layout::usual().pages {
        let world = Shared::new();
        world.get().forbidden.insert(page);
        match Program::new(&world).err() {
            // The Page of the status of the interrupt is not needed.
            None => assert_eq!(page, Layout::usual().interrupt_status.start),
            Some(end) => assert!(matches!(end, End::Unusable | End::CannotStart)),
        }
    }
}

/// Every request for RAM fails once.
#[test]
fn no_ram() {
    let count = {
        let world = Shared::new();
        Program::start(&world).unwrap();
        world.get().root.server().requests().len()
    };
    assert!((1..=63).contains(&count), "{count} ranges");
    for after in 0..count {
        for error in [Error::OutOfMemory, Error::LimitReached, Error::NotAllowed] {
            let world = Shared::new();
            world.get().root.server().refuse_after(after, error);
            assert_eq!(Program::new(&world).err(), Some(End::CannotStart));
            assert!(!world.card().is_live());
        }
    }
}

/// Which code counts if a card is of no use, and does not finish its reset either: it may still
/// write to RAM, so it cannot be 2.
#[test]
fn a_card_of_no_use_that_does_not_reset() {
    for offers in [0, VERSION_1, MAC] {
        let world = Shared::new();
        world.card().offers = offers;
        world.card().reset_takes = None;
        assert_eq!(Program::new(&world).err(), Some(End::Broken));
        assert!(world.get().now >= 1_234 * SECOND + 5 * SECOND);
    }
}
