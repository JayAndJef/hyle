//! Handing devices over, switching them on and off, and drivers that end at any point.

use runtime::stand_in::StandIn;

use super::machine::{Bar, Function, MASTER, MEMORY, NO_LINE};
use super::*;

/// A device that the firmware has left on in every way.
fn left_on() -> Function {
    let mut device = Function::new(0x1af4, 0x1042, 0x01_0000)
        .with_command(MEMORY | MASTER)
        .with_bar(1, Bar::Short(0xfebd_1000, 4_096))
        .with_express(0x40, 0x70)
        .with_messages(0x70, 0, 4);
    // Its messages are on too.
    device.set(0x72, &0x8003_u16.to_le_bytes());
    assert!(device.sends_messages() && !device.is_off());
    device
}

#[test]
fn hand_over_switches_off_first() {
    let root = StandIn::root();
    let world = World::new(&root, [(DISK, left_on())]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    let device = world.function(DISK);
    assert!(device.is_off());
    assert!(device.answers());
}

#[test]
fn hand_over_lets_the_registers_answer() {
    let root = StandIn::root();
    let world = World::new(&root, [(DISK, disk().with_command(0))]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    let device = world.function(DISK);
    assert!(device.answers());
    assert!(device.is_off());
}

#[test]
fn a_driver_that_never_switches_on() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    for first in 0..64 {
        assert_eq!(world.ask(7, READ_SETTING, [first * 4, 4]).0, 0);
    }
    assert!(world.function(DISK).is_off());
}

#[test]
fn switch_on_twice() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    let once = world.function(DISK);
    assert!(once.uses_ram() && once.sends_messages() && once.answers());
    assert!(!once.interrupts_otherwise());
    assert_ne!(once.command() & NO_LINE, 0, "the old line is off");
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert_eq!(world.function(DISK).all(), once.all());
}

#[test]
fn switch_on_opens_messages_that_were_held_back() {
    let root = StandIn::root();
    let mut device = disk();
    // The firmware has told the device to hold all messages back.
    device.set(0x9a, &0x4001_u16.to_le_bytes());
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert!(world.function(DISK).sends_messages());
}

#[test]
fn a_device_without_a_table_for_messages() {
    let root = StandIn::root();
    let none = Function::new(1, 2, 0x02_0000);
    let others = Function::new(1, 2, 0x02_0000)
        .with_express(0x40, 0x60)
        .with_capability(0x60, 0x09, 0, &[0x10, 1]);
    // There is something that looks like a table, but the status says that there is no list.
    let mut unlisted = Function::new(1, 2, 0x02_0000).with_messages(0x50, 0, 4);
    unlisted.set(0x06, &[0]);
    // Behind the list. In the first 64 bytes, there is no place for a capability.
    let mut low = Function::new(1, 2, 0x02_0000);
    low.set(0x06, &[0x10]);
    low.set(0x34, &[0x30]);
    low.set(0x30, &[0x11, 0, 1, 0]);
    for (name, device) in [
        ("none", none),
        ("others", others),
        ("unlisted", unlisted),
        ("low", low),
    ] {
        let world = World::new(&root, [(DISK, device.with_command(MASTER))]);
        // The programs of the stand-in live on, so the number can be the same.
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
        for _ in 0..2 {
            let answer = world.ask(7, SWITCH_ON, []);
            assert_eq!(answer, failure(NO_MESSAGES), "{name}");
            assert!(!world.function(DISK).uses_ram(), "{name}");
        }
        // It still belongs to the driver.
        assert_eq!(world.ask(7, READ_SETTING, [0, 2]), success([1]));
    }
}

#[test]
fn broken_lists_of_capabilities() {
    let root = StandIn::root();
    let device = || Function::new(1, 2, 0x02_0000);
    let circle = device()
        .with_capability(0x40, 0x09, 0x50, &[])
        .with_capability(0x50, 0x09, 0x40, &[]);
    let itself = device().with_capability(0x40, 0x09, 0x40, &[]);
    // After 0x40, the list goes on inside the first 64 bytes, where the table is a trap.
    let mut into_the_header = device().with_capability(0x40, 0x09, 0x10, &[]);
    into_the_header.set(0x10, &[0x11, 0x40, 1, 0]);
    let ones = {
        let mut device = device();
        device.set(0x06, &[0x10]);
        device.set(0x34, &[0xff]);
        device.set(0x40, &[0xff; 192]);
        device
    };
    for (name, device) in [
        ("circle", circle),
        ("itself", itself),
        ("into the header", into_the_header),
        ("ones", ones),
    ] {
        let world = World::new(&root, [(DISK, device)]);
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
        assert_eq!(world.ask(7, SWITCH_ON, []), failure(NO_MESSAGES), "{name}");
        assert!(world.machine().reads < 10_000, "{name}");
        assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
        assert!(world.machine().waited <= 101, "{name}");
        assert!(!world.function(DISK).uses_ram(), "{name}");
    }
}

#[test]
fn a_circle_behind_the_table() {
    let root = StandIn::root();
    // The lowest two bits of a pointer are kept for later, and mean nothing.
    let device = Function::new(1, 2, 0x02_0000)
        .with_capability(0x40, 0x09, 0x63, &[])
        .with_messages(0x60, 0x40, 8);
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert!(world.function(DISK).sends_messages());
}

#[test]
fn the_longest_list() {
    let root = StandIn::root();
    // 48 capabilities fit, and the table is the last one.
    let mut device = Function::new(1, 2, 0x02_0000);
    for number in 16..63 {
        device = device.with_capability(number * 4, 0x09, number * 4 + 4, &[]);
    }
    let device = device.with_messages(0xfc, 0, 1);
    // What is behind the first 256 bytes belongs to other lists, but the bytes exist.
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
}

#[test]
fn take_back_waits_for_what_is_on_its_way() {
    let root = StandIn::root();
    for (busy, at_least, at_most) in [(0, 0, 1), (1, 1, 2), (40, 40, 42), (u32::MAX, 95, 105)] {
        let mut device = disk();
        device.is_busy_for = busy;
        let world = World::new(&root, [(DISK, device)]);
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
        assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
        world
            .machine()
            .functions
            .get_mut(&DISK)
            .unwrap()
            .is_busy_for = busy;
        assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
        let waited = world.machine().waited;
        assert!((at_least..=at_most).contains(&waited), "{busy}: {waited}");
        assert!(world.function(DISK).is_off());
        assert!(world.function(DISK).answers());
    }
}

#[test]
fn take_back_without_a_driver() {
    let root = StandIn::root();
    let mut device = left_on();
    device.is_busy_for = 5;
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    assert!(world.function(DISK).is_off());
    assert_eq!(world.function(DISK).is_busy_for, 0);
}

#[test]
fn take_back_from_a_driver_that_runs() {
    let root = StandIn::root();
    let world = World::new(&root, [(DISK, disk()), (0x20, card())]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    // The driver has lost it.
    assert_eq!(world.ask(7, SWITCH_ON, []), failure(NOT_ALLOWED));
    assert_eq!(world.ask(7, READ_SETTING, [0, 2]), failure(NOT_ALLOWED));
    assert!(world.function(DISK).is_off());
    // It can get another one, and somebody else this one.
    assert_eq!(world.ask(INIT, HAND_OVER, [0x20, 7]), success([]));
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 8]), success([]));
    assert_eq!(world.ask(7, READ_SETTING, [0, 2]), success([0x10ec]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert_eq!(world.ask(8, SWITCH_ON, []), success([]));
    // The end of program 7 is no reason to switch off what it had before.
    world.end(7);
    assert!(world.function(0x20).is_off());
    assert!(world.function(DISK).sends_messages());
    world.end(8);
    assert!(world.function(DISK).is_off());
}

#[test]
fn the_same_driver_again() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    for _ in 0..5 {
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
        assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
        assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    }
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    world.end(7);
    assert!(world.function(DISK).is_off());
}

/// The driver ends after so many steps, and its last request arrives late.
#[test]
fn a_driver_that_ends_at_any_point() {
    for steps in 0..4 {
        for hears_in_time in [false, true] {
            let root = StandIn::root();
            let world = World::new(&root, example());
            assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
            for step in 1..=steps {
                let answer = match step {
                    2 => world.ask(7, SWITCH_ON, []),
                    _ => world.ask(7, READ_SETTING, [0, 1]),
                };
                assert_eq!(answer.0, 0);
            }
            if hears_in_time {
                world.end(7);
                assert!(world.function(DISK).is_off(), "{steps}");
            } else {
                root.end(7);
            }
            // Somebody has borrowed its capability, or its Thread was waiting already.
            let _ = world.ask(7, SWITCH_ON, []);
            world.server.signal(1);
            assert!(world.function(DISK).is_off(), "{steps}, {hears_in_time}");
            let late = world.ask(7, SWITCH_ON, []);
            assert!([GONE, NOT_ALLOWED].contains(&late.0), "{late:?}");
            assert!(world.function(DISK).is_off());
            // The next one gets a device that works.
            assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
            assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 8]), success([]));
            assert_eq!(world.ask(8, SWITCH_ON, []), success([]));
            assert!(world.function(DISK).sends_messages());
            assert_ne!(world.ask(7, READ_SETTING, [0, 1]).0, 0);
        }
    }
}

#[test]
fn several_drivers_end_at_once() {
    let root = StandIn::root();
    let places = [0x08, 0x10, 0x18, 0x20];
    let world = World::new(&root, places.map(|place| (place, card())));
    for (place, program) in places.into_iter().zip(7..) {
        let words = [place.into(), program];
        assert_eq!(world.ask(INIT, HAND_OVER, words), success([]));
        assert_eq!(world.ask(program, SWITCH_ON, []), success([]));
    }
    for program in [7, 9, 10] {
        root.end(program);
    }
    world.server.signal(1);
    let off = places.map(|place| world.function(place).is_off());
    assert_eq!(off, [true, false, true, true]);
}

/// The server needs nothing new for the most important step.
#[test]
fn switching_off_works_when_nothing_can_be_mapped() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    world.machine().can_open = Some(0);
    world.end(7);
    assert!(world.function(DISK).is_off());
    assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    // This cannot work now, and can later.
    assert_ne!(world.ask(INIT, HAND_OVER, [0x18, 8]).0, 0);
    world.machine().can_open = None;
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 8]), success([]));
}

#[test]
fn nothing_stays_mapped() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    let before = world.machine().open;
    for number in 0..300 {
        assert_eq!(world.ask(INIT, AREA, [0x18, number % 6]).0, 0);
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
        assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 8]).0, ALREADY_EXISTS);
        assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
        assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    }
    assert_eq!(world.machine().open, before);
}

#[test]
fn a_device_that_can_send_messages_in_both_ways() {
    let root = StandIn::root();
    // The firmware has left the older way on, which is forbidden together with the new one.
    let device = Function::new(1, 2, 0x02_0000)
        .with_old_messages(0x40, 0x60)
        .with_messages(0x60, 0, 2);
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert!(world.function(DISK).is_off());
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert!(world.function(DISK).sends_messages());
    assert!(!world.function(DISK).interrupts_otherwise());
}
