//! Getting the card ready.

use protocol::Error;
use protocol::pci::NO_MESSAGES;
use runtime::root::Root;
use virtio_net::{End, reset};

use crate::card::{self, ACCESS_PLATFORM, MAC, MTU, STATUS, VERSION_1};
use crate::packet;
use crate::world::{Program, SECOND, Shared};

/// Starts the driver after a change, and returns why it ends.
fn fails(change: impl FnOnce(&Shared)) -> End {
    let world = Shared::new();
    change(&world);
    let Err(end) = Program::start(&world, 12) else {
        panic!("it starts");
    };
    let log = &world.get().log;
    assert_eq!(log.len(), 1);
    assert!(log[0].starts_with("ERROR virtio-net: "), "{log:?}");
    end
}

#[test]
fn features() {
    let world = Shared::new();
    Program::start(&world, 12).unwrap();
    assert_eq!(world.card().accepted, VERSION_1 | MAC | STATUS);

    // Also without an IOMMU: the card could refuse a driver that leaves this one out.
    for is_limited in [true, false] {
        let world = Shared::new();
        world.card().features |= ACCESS_PLATFORM;
        world.get().is_limited = is_limited;
        Program::start(&world, 12).unwrap();
        let wanted = VERSION_1 | MAC | STATUS | ACCESS_PLATFORM;
        assert_eq!(world.card().accepted, wanted);
    }
}

#[test]
fn cards_that_it_cannot_use() {
    let without = |features: u64| fails(|world| world.card().features &= !features);
    assert_eq!(without(VERSION_1), End::Unusable);
    assert_eq!(without(MAC), End::Unusable);
    assert_eq!(fails(|world| world.get().is_limited = true), End::Unusable);
    assert_eq!(fails(|world| world.card().refuses = true), End::Unusable);
    let messages = |world: &Shared| world.card().refuses_messages = true;
    assert_eq!(fails(messages), End::Unusable);
    let refuses = |world: &Shared| world.get().switch_on = Err(NO_MESSAGES.into());
    assert_eq!(fails(refuses), End::Unusable);
    for number in [[0; 6], [0xff; 6], [1, 0, 0, 0, 0, 1]] {
        assert_eq!(fails(|world| world.card().number = number), End::Unusable);
    }
    for queue in [0, 1] {
        assert_eq!(fails(|world| world.card().sizes[queue] = 0), End::Unusable);
    }
    // A disk, and a card without a list of its registers.
    let disk = |world: &Shared| world.card().settings[2] = 0x42;
    assert_eq!(fails(disk), End::Unusable);
    let bare = |world: &Shared| world.card().settings[6] = 0;
    assert_eq!(fails(bare), End::Unusable);
}

#[test]
fn a_card_that_it_cannot_use_is_quiet_afterwards() {
    let world = Shared::new();
    world.card().sizes[1] = 0;
    assert_eq!(Program::start(&world, 12).err(), Some(End::Unusable));
    assert_eq!(world.card().resets, 2);
}

#[test]
fn what_keeps_the_program_from_starting() {
    let no_pci = |world: &Shared| world.get().has_pci = false;
    assert_eq!(fails(no_pci), End::CannotStart);
    let refuses = |world: &Shared| world.get().switch_on = Err(Error::Gone.into());
    assert_eq!(fails(refuses), End::CannotStart);
    let no_memory = |world: &Shared| {
        let root = world.get().root;
        root.server().refuse_after(5, Error::OutOfMemory);
    };
    assert_eq!(fails(no_memory), End::CannotStart);
}

#[test]
fn cards_that_are_broken() {
    let slow = |world: &Shared| world.card().reset_takes = 6 * SECOND;
    assert_eq!(fails(slow), End::Broken);
    let restless = |world: &Shared| world.card().is_restless = true;
    assert_eq!(fails(restless), End::Broken);
    // A reset can take a while.
    let world = Shared::new();
    world.card().reset_takes = 4 * SECOND;
    Program::start(&world, 12).unwrap();
}

#[test]
fn the_largest_packet() {
    let largest = |mtu| {
        let world = Shared::new();
        world.card().features |= MTU;
        world.card().mtu = mtu;
        Program::start(&world, 12).unwrap();
        let has_taken = world.card().accepted & MTU != 0;
        (world.net().card.unwrap().1, has_taken)
    };
    assert_eq!(largest(576), (590, true));
    assert_eq!(largest(1_400), (1_414, true));
    assert_eq!(largest(1_500), (1_514, true));
    assert_eq!(largest(1_501), (1_514, false));
    assert_eq!(largest(65_535), (1_514, false));
    for mtu in [0, 575] {
        let end = fails(|world| {
            world.card().features |= MTU;
            world.card().mtu = mtu;
        });
        assert_eq!(end, End::Unusable);
    }
}

#[test]
fn packets_that_are_larger_than_the_network_takes() {
    let world = Shared::new();
    world.card().features |= MTU;
    world.card().mtu = 576;
    let mut program = Program::start(&world, 12).unwrap();
    for size in [591, 590, 1_514] {
        world.net().send(&packet(size, size));
        world.card().receive(&packet(size, size));
    }
    program.settle().unwrap();
    assert_eq!(world.card().sent, [packet(590, 590)]);
    // One that has arrived is there already, so `net` gets it.
    assert_eq!(world.net().arrived.len(), 3);
}

#[test]
fn a_card_without_a_word_about_its_cable() {
    for is_offered in [false, true] {
        let world = Shared::new();
        if is_offered {
            // It has no register for that, and none for the size either.
            world.card().features |= MTU;
            card::set_own_size(&mut world.card().settings, 6);
        } else {
            world.card().features &= !STATUS;
        }
        world.card().has_cable = false;
        let mut program = Program::start(&world, 12).unwrap();
        assert_eq!(world.card().accepted, VERSION_1 | MAC);
        assert_eq!(world.net().card.unwrap().1, 1_514);
        assert!(world.net().has_cable);
        world.card().plug(true);
        program.settle().unwrap();
    }
}

#[test]
fn small_queues() {
    for (size, places) in [(1, 1), (2, 2), (8, 8), (48, 32), (32_768, 64)] {
        let world = Shared::new();
        world.card().sizes = [size; 2];
        let mut program = Program::start(&world, 12).unwrap();
        world.card().is_slow = true;
        let packets: Vec<_> = (0..70).map(|number| packet(number, 99)).collect();
        for packet in &packets {
            world.net().send(packet);
        }
        let mut arrived = 0;
        while world.card().receive(&packets[arrived]) {
            arrived += 1;
        }
        assert_eq!(arrived, places);
        program.settle().unwrap();
        assert_eq!(world.net().arrived, packets[..places]);
        assert_eq!(world.card().waiting(), places);
        while world.card().send(1) > 0 {
            program.settle().unwrap();
        }
        assert_eq!(world.card().sent, packets);
    }
}

#[test]
fn only_a_reset() {
    let world = Shared::new();
    world.card().reset_takes = SECOND;
    assert_eq!(reset(world.clone()), End::Done);
    assert_eq!(world.card().resets, 1);
    assert!(!world.card().is_on);
    assert!(world.get().attempts.is_empty());

    for change in [
        |world: &Shared| world.card().reset_takes = 6 * SECOND,
        |world: &Shared| world.card().is_gone = true,
        // Nobody has reset it then.
        |world: &Shared| world.card().settings[6] = 0,
    ] {
        let world = Shared::new();
        change(&world);
        assert_eq!(reset(world.clone()), End::Broken);
    }
}

#[test]
fn memory() {
    let world = Shared::new();
    let _program = Program::start(&world, 12).unwrap();
    let used = |number| {
        let stand_in = world.get().root;
        let root = Root::with_calls(stand_in.client(number));
        root.usage().unwrap().used
    };
    // As `docs/design/virtio-net.md` says. Program 99 has nothing.
    assert_eq!(used(12) - used(99), 66);
}
