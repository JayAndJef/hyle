//! Ports of USB 3. What such a port shows and does comes from the sections 4.19.1.2, 4.19.5.1 and
//! 5.4.8 of xHCI 1.2, and what the driver has to do from "Ports of USB 3" in `docs/spec/usb.md`.

use crate::bus::Training::{Compliance, Inactive, Unfinished, Works};
use crate::bus::{Device, MS, Speed, Training};
use crate::controller::{Shape, Trouble};
use crate::devices::{type_for, with_keyboard};
use crate::offers::check_stick;
use crate::world::Computer;

const SUPER: Speed = Speed::Super(4);

/// When each reset at this port began, and whether it was a warm one.
fn resets(computer: &Computer, port: u8) -> Vec<(u64, bool)> {
    computer.get().controller.bus.ports[&vec![port]]
        .resets
        .clone()
}

fn has_power(computer: &Computer, port: u8) -> bool {
    computer.get().controller.bus.ports[&vec![port]].has_power()
}

/// "The port trains the connection by itself." So the driver does not touch it. "In the log, the port
/// has the number that the controller gives it."
#[test]
fn a_connection_that_works() {
    // "Every speed is accepted, also those above 5 Gbit/s, which have numbers above 4."
    for number in 4..=15 {
        for is_early in [false, true] {
            let mut computer = Computer::new(Shape::default());
            let stick = Device::stick(Speed::Super(number), 7);
            if is_early {
                computer.plug(&[6], stick);
                computer.start().unwrap();
                computer.wait_for(7);
            } else {
                computer.start().unwrap();
                computer.run(2_000);
                computer.plug_stick(&[6], stick);
            }
            check_stick(&mut computer, &[6], 7);
            assert_eq!(resets(&computer, 6), [], "speed {number}");
            assert_eq!(computer.lines(), ["usb/1: port 6: a stick, 0781:0007"]);
        }
    }
}

/// Ports whose power is off after the reset, other numbers, and contexts of 64 bytes.
#[test]
fn other_controllers() {
    for (has_power, usb2, usb3, port) in [
        (false, vec![(1, 4)], vec![(5, 4)], 8),
        (true, vec![(5, 4)], vec![(1, 4)], 2),
        (false, vec![(1, 2), (6, 2)], vec![(3, 3)], 5),
    ] {
        let mut computer = Computer::running(Shape {
            has_power,
            usb2,
            usb3,
            has_wide_contexts: true,
            ..Shape::default()
        });
        computer.run(1_500);
        computer.plug_stick(&[port], Device::stick(SUPER, 7));
        check_stick(&mut computer, &[port], 7);
    }
}

/// "`usb` waits until the port says that it is enabled, and resets it only if it is not after 1
/// second."
#[test]
fn a_port_that_is_not_enabled() {
    for works in [true, false] {
        let mut computer = with_keyboard();
        let first = [Unfinished, if works { Works } else { Unfinished }];
        computer.plug(&[6], Device::stick(SUPER, 7).trains(&first));
        let begin = computer.get().now;
        type_for(&mut computer, 4_000);
        if !works {
            type_for(&mut computer, 6_000);
        }
        assert_eq!(computer.get().server.models(), [7]);
        let resets = resets(&computer, 6);
        let time = (resets[0].0 - begin) / MS;
        assert!((1_000..=2_200).contains(&time), "after {time} ms");
        assert!(resets.len() <= 2, "{resets:?}");
        check_stick(&mut computer, &[6], 7);
    }
}

/// "If that has failed, the port says that nothing is connected. Only the state of its link shows it
/// […], and for the first of these there is not even an event. So `usb` looks at the link of every
/// such port 1 second after the start."
#[test]
fn a_connection_that_fails_before_the_start() {
    for failure in [Compliance, Inactive] {
        for count in 1..=3 {
            let mut computer = Computer::new(Shape::default());
            let trainings = vec![failure; count];
            computer.plug(&[6], Device::stick(SUPER, 7).trains(&trainings));
            computer.start().unwrap();
            let begin = computer.get().now;
            computer.run(900);
            assert_eq!(resets(&computer, 6), [], "it can still work by itself");
            computer.run(8_000);
            let resets = resets(&computer, 6);
            assert_eq!(resets.len(), count, "{failure:?}: {resets:?}");
            assert!(resets.iter().all(|(_, is_warm)| *is_warm));
            let time = (resets[0].0 - begin) / MS;
            assert!((900..=2_100).contains(&time), "after {time} ms");
            assert_eq!(computer.get().server.models(), [7], "{failure:?}, {count}");
            check_stick(&mut computer, &[6], 7);
        }
    }
}

/// "… and 1 second after each event of a port." The failure itself has an event only if the link is
/// inactive. Otherwise that of another port helps.
#[test]
fn a_connection_that_fails_later() {
    for failure in [Compliance, Inactive] {
        let mut computer = with_keyboard();
        computer.run(3_000);
        computer.plug(&[6], Device::stick(SUPER, 7).trains(&[failure]));
        let mut begin = computer.get().now;
        computer.run(500);
        if failure == Compliance {
            computer.run(3_000);
            assert_eq!(resets(&computer, 6), [], "nobody can know");
            computer.plug(&[2], Device::keyboard());
            begin = computer.get().now;
        }
        computer.run(3_500);
        let resets = resets(&computer, 6);
        assert_eq!(resets.len(), 1);
        assert!(resets[0].1, "it is a warm one");
        let time = (resets[0].0 - begin) / MS;
        assert!((1_000..=2_500).contains(&time), "after {time} ms");
        assert_eq!(computer.get().server.models(), [7], "{failure:?}");
        check_stick(&mut computer, &[6], 7);
    }
}

/// "The port gets a "warm reset". After three of them, it gets another one only every 10 seconds,
/// until something is connected there."
#[test]
fn a_connection_that_never_works() {
    for failure in [Compliance, Inactive] {
        let mut computer = with_keyboard();
        let bad = || Device::stick(SUPER, 7).trains(&[failure; 50]);
        // "A pause always has its full time, and never more than twice that."
        let check = |resets: &[(u64, bool)], least: usize| {
            assert!(resets.len() >= least, "{failure:?}: {resets:?}");
            for (number, pair) in (1..).zip(resets.windows(2)) {
                let time = (pair[1].0 - pair[0].0) / MS;
                let limits = if number < 3 {
                    999..=2_300
                } else {
                    9_999..=20_010
                };
                assert!(limits.contains(&time), "{failure:?}: {time} ms");
            }
        };
        computer.plug(&[6], bad());
        computer.plug(&[3], Device::keyboard());
        type_for(&mut computer, 15_000);
        // Events of other ports change nothing.
        for _ in 0..12 {
            computer.plug(&[2], Device::keyboard());
            computer.run(1_500);
            computer.pull(&[2]);
            computer.run(1_500);
        }
        let first = resets(&computer, 6);
        check(&first, 5);
        computer.check_keyboard(&[3]);
        // Something is connected, so the next one gets 3 again.
        computer.pull(&[6]);
        computer.run(500);
        computer.plug_stick_within(&[6], Device::stick(SUPER, 8), 21_000);
        check_stick(&mut computer, &[6], 8);
        let before = resets(&computer, 6).len();
        computer.pull(&[6]);
        computer.run(500);
        computer.plug(&[6], bad());
        computer.plug(&[2], Device::keyboard());
        type_for(&mut computer, 30_000);
        check(&resets(&computer, 6)[before..], 4);
        assert_eq!(computer.get().controller.used_slots(), 3);
    }
}

/// "`usb` never gives up, because somebody can have exchanged the device, and the port does not
/// tell."
#[test]
fn one_bad_connection_after_the_other() {
    for failure in [Compliance, Inactive] {
        for pause in [0, 1, 50, 3_000] {
            let mut computer = with_keyboard();
            for _ in 0..4 {
                computer.plug(&[6], Device::stick(SUPER, 7).trains(&[failure; 50]));
                computer.plug(&[2], Device::keyboard());
                computer.run(2_500);
                computer.pull(&[2]);
                computer.pull(&[6]);
                computer.run(pause);
            }
            computer.plug(&[6], Device::stick(SUPER, 8).trains(&[failure]));
            // "For the first of these there is not even an event", so another port must have one.
            computer.run(500);
            computer.plug(&[2], Device::keyboard());
            computer.run(41_000);
            check_stick(&mut computer, &[6], 8);
        }
    }
}

/// A stick at USB 3 that nobody wants is ignored like any other. But the port still has to tell when
/// somebody pulls it out. A port of USB 3 that is disabled does not (xHCI 4.19.1.2.1 and .3).
#[test]
fn a_device_that_is_not_used() {
    for number in 0..3 {
        let mut computer = with_keyboard();
        let mut device = Device::stick(SUPER, 7);
        match number {
            0 => computer.get().server.refused = vec![7],
            // A camera, and a stick whose first configuration cannot be read.
            1 => device.configuration[14] = 14,
            _ => {
                device = device.fails(
                    crate::bus::Step::Configuration,
                    50,
                    crate::bus::Reply::Stall,
                )
            }
        }
        computer.plug(&[6], device);
        type_for(&mut computer, 9_000);
        assert_eq!(computer.get().controller.used_slots(), 1);
        computer.pull(&[6]);
        computer.run(1_000);
        computer.plug_stick(&[6], Device::stick(SUPER, 8));
        check_stick(&mut computer, &[6], 8);
    }
}

/// Plugs in both halves of a hub, one of them later.
fn plug_hub(computer: &mut Computer, port: u8, first: u64) {
    let other = computer.get().controller.shape.other_half(port).unwrap();
    computer.plug(&[port], Device::hub(Speed::High, 4));
    let now = computer.get().now;
    computer.get().at(now + first * MS, move |world| {
        world.plug(&[other], Device::super_hub());
    });
}

/// "If a hub is at the half for USB 3, `usb` switches this port off. The hub then works through its
/// other half, and what is behind it should connect there too, at the speed of USB 2. […] The port is
/// switched on again when its other half says that the hub is gone."
#[test]
fn a_hub_of_usb3() {
    for later in [0, 90, 400, 2_000] {
        let mut computer = with_keyboard();
        plug_hub(&mut computer, 2, later);
        type_for(&mut computer, later + 2_000);
        assert!(!has_power(&computer, 6), "{later} ms later");
        assert_eq!(computer.get().controller.used_slots(), 2);
        computer.plug_stick(&[2, 3], Device::stick(Speed::High, 7));
        computer.plug(&[2, 1], Device::keyboard());
        type_for(&mut computer, 1_000);
        check_stick(&mut computer, &[2, 3], 7);
        computer.check_keyboard(&[2, 1]);
        // It stays off.
        computer.run(20_000);
        assert!(!has_power(&computer, 6));
        // The other ports still work.
        computer.plug_stick(&[7], Device::stick(SUPER, 8));
        check_stick(&mut computer, &[7], 8);

        computer.pull(&[2]);
        computer.pull(&[6]);
        type_for(&mut computer, 1_000);
        assert!(has_power(&computer, 6), "the hub is gone");
        assert_eq!(computer.get().server.models(), [8]);
        computer.plug_stick(&[6], Device::stick(SUPER, 9));
        check_stick(&mut computer, &[6], 9);
        assert_eq!(resets(&computer, 6), []);
    }
}

/// The hub is there before the start, and somebody pulls it out at any moment. After that, the hole
/// in the case works for everything.
#[test]
fn a_hub_of_usb3_that_comes_and_goes() {
    for time in (0..900).step_by(15) {
        let mut computer = Computer::new(Shape::default());
        computer.plug(&[2], Device::hub(Speed::High, 4));
        computer.plug(&[6], Device::super_hub());
        computer.start().unwrap();
        computer.run(time);
        computer.pull(&[2]);
        computer.pull(&[6]);
        computer.run(3_500);
        assert_eq!(computer.get().controller.used_slots(), 0, "{time} ms");
        assert!(has_power(&computer, 6), "after {time} ms");
        computer.plug_stick(&[6], Device::stick(SUPER, 7));
        check_stick(&mut computer, &[6], 7);
        computer.pull(&[6]);
        computer.run(300);
        // The same hub again.
        plug_hub(&mut computer, 2, 20);
        computer.run(2_000);
        assert!(!has_power(&computer, 6), "after {time} ms");
        assert!(computer.is_in_use(&[2]));
    }
}

/// All kinds of failures at several ports, next to sticks that work.
#[test]
fn several_ports_at_once() {
    let endings: [&[Training]; 4] = [&[], &[Compliance], &[Inactive, Compliance], &[Unfinished]];
    for port_delay in [0, 25] {
        let mut computer = Computer::new(Shape::default());
        computer.get().controller.trouble = Trouble {
            port_delay: port_delay * MS,
            ..Trouble::default()
        };
        for (port, trainings) in (5..=8).zip(endings) {
            let stick = Device::stick(Speed::Super(port), u16::from(port));
            computer.plug(&[port], stick.trains(trainings));
            computer.plug(&[port - 4], Device::keyboard());
        }
        computer.start().unwrap();
        computer.run(9_000);
        assert_eq!(computer.get().server.models(), [5, 6, 7, 8]);
        for port in 5..=8 {
            check_stick(&mut computer, &[port], u16::from(port));
            computer.check_keyboard(&[port - 4]);
        }
    }
}
