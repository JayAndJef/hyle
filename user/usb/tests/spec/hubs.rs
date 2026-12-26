//! Hubs, and the devices behind them.

use crate::bus::{Device, MS, Packet, Reply, Speed, Step};
use crate::controller::Shape;
use crate::world::Computer;

const SPEEDS: [Speed; 3] = [Speed::Low, Speed::Full, Speed::High];

fn keyboard(speed: Speed) -> Device {
    let packet = if speed == Speed::High { 64 } else { 8 };
    Device::keyboard_with(speed, packet, 8, 4)
}

/// A computer with this hub at port 3 that works.
fn with(hub: Device) -> Computer {
    let mut computer = Computer::started();
    computer.plug(&[3], hub);
    computer.run(1_500);
    assert!(computer.is_in_use(&[3]), "{:?}", computer.lines());
    computer
}

fn count(computer: &Computer, place: &[u8], step: Step) -> usize {
    computer.get().controller.bus.device(place).count(step)
}

/// "`3.2` is port 2 of the hub at port 3."
#[test]
fn a_keyboard_behind_a_hub() {
    let mut computer = with(Device::hub(Speed::High, 4));
    computer.plug(&[3, 2], Device::keyboard());
    computer.run(1_500);
    computer.check_keyboard(&[3, 2]);
    assert_eq!(
        computer.lines(),
        [
            "usb/1: port 3: a hub with 4 ports, 05e3:0608",
            "usb/1: port 3.2: a keyboard, 046d:c31c"
        ]
    );
    computer.report(&[3, 2], &[1, 0, 4, 0, 0, 0, 0, 0]);
    computer.keys();
    computer.pull(&[3, 2]);
    computer.run(600);
    let mut keys = computer.keys();
    keys.sort_unstable();
    assert_eq!(keys, [(4, false), (0xe0, false)]);
    assert_eq!(computer.lines(), ["usb/1: port 3.2: gone"]);
}

/// "If a slow device is behind a fast hub, the controller must know which hub and which port that
/// is." The controller checks that, also for hubs with a translator for each port.
#[test]
fn all_speeds_behind_all_hubs() {
    let hubs: [fn() -> Device; 3] = [
        || Device::hub(Speed::Full, 4),
        || Device::hub(Speed::High, 7),
        || Device::multi_hub(4),
    ];
    for hub in hubs {
        for speed in SPEEDS {
            for wide in [false, true] {
                let mut computer = Computer::running(Shape {
                    has_wide_contexts: wide,
                    ..Shape::default()
                });
                // A hub slows down what is behind it, so it is never faster.
                if hub().speed == Speed::Full && speed == Speed::High {
                    continue;
                }
                computer.plug(&[2], hub());
                computer.run(1_500);
                for port in [1, 4] {
                    computer.plug(&[2, port], keyboard(speed));
                    computer.run(1_500);
                }
                computer.check_keyboard(&[2, 1]);
                computer.check_keyboard(&[2, 4]);
            }
        }
    }
}

/// "There can be up to 5 hubs one behind the other, as the specification allows. A device behind
/// more is ignored."
#[test]
fn five_hubs_one_behind_the_other() {
    for kinds in [
        [Speed::High; 5],
        [Speed::Full; 5],
        [
            Speed::High,
            Speed::High,
            Speed::Full,
            Speed::Full,
            Speed::Full,
        ],
        [
            Speed::High,
            Speed::Full,
            Speed::Full,
            Speed::Full,
            Speed::Full,
        ],
    ] {
        let mut computer = Computer::started();
        let mut place = vec![4];
        for (port, speed) in (2..).zip(kinds) {
            computer.plug(&place, Device::hub(speed, 7));
            computer.run(1_500);
            place.push(port);
        }
        computer.plug(&place, Device::keyboard());
        let other = [4, 2, 1];
        computer.plug(&other, Device::keyboard());
        computer.run(2_000);
        computer.check_keyboard(&place);
        computer.check_keyboard(&other);
        let name = "usb/1: port 4.2.3.4.5.6: a keyboard, 046d:c31c";
        let lines = computer.lines();
        assert!(lines.contains(&name.to_owned()), "{lines:?}");
        assert_eq!(computer.get().controller.used_slots(), 7);

        // A sixth hub is one too many.
        computer.pull(&place);
        computer.run(1_000);
        computer.plug(&place, Device::hub(Speed::Full, 4));
        computer.run(2_000);
        place.push(1);
        computer.plug(&place, Device::keyboard());
        computer.run(20_000);
        assert_eq!(computer.get().controller.bus.device(&place).resets, 0);
        computer.check_keyboard(&other);

        // "If a hub is gone, all devices behind it are gone too, also if nobody reports them."
        computer.run(60_000);
        computer.lines();
        computer.pull(&[4]);
        computer.run(500);
        let lines = computer.lines();
        for name in ["4", "4.2", "4.2.3", "4.2.3.4", "4.2.3.4.5", "4.2.1"] {
            let line = format!("usb/1: port {name}: gone");
            assert!(lines.contains(&line), "{line} is not in {lines:?}");
        }
        assert_eq!(computer.get().controller.used_slots(), 0);
    }
}

/// "Only the first 15 ports of a hub count."
#[test]
fn hubs_with_many_ports() {
    for ports in [1, 8, 15, 16, 31] {
        let mut computer = with(Device::hub(Speed::High, ports));
        assert_eq!(
            computer.lines(),
            [format!(
                "usb/1: port 3: a hub with {ports} ports, 05e3:0608"
            )]
        );
        if ports > 15 {
            for port in [16, ports] {
                if computer
                    .get()
                    .controller
                    .bus
                    .devices
                    .contains_key(&vec![3, port])
                {
                    continue;
                }
                computer.plug(&[3, port], Device::keyboard());
                computer.run(5_000);
                assert_eq!(computer.get().controller.bus.device(&[3, port]).resets, 0);
            }
        }
        for port in [1, ports.min(15)] {
            if computer
                .get()
                .controller
                .bus
                .devices
                .contains_key(&vec![3, port])
            {
                continue;
            }
            computer.plug(&[3, port], Device::keyboard());
            computer.run(1_500);
            computer.check_keyboard(&[3, port]);
        }
    }
}

/// All keys behind a hub are let go with it, and everything works again afterwards.
#[test]
fn a_hub_goes_with_its_keyboards() {
    for is_quiet in [false, true] {
        let mut computer = with(Device::hub(Speed::High, 4));
        computer.get().controller.trouble.is_quiet = is_quiet;
        for round in 0..5 {
            for port in 1..=3 {
                computer.plug(&[3, port], keyboard(SPEEDS[usize::from(port) - 1]));
            }
            computer.run(3_000);
            for port in 1..=3 {
                computer.report(&[3, port], &[0, 0, 3 + port, 0, 0, 0, 0, 0]);
                computer.run(50);
            }
            computer.run(700);
            computer.keys();
            computer.pull(&[3]);
            computer.run(300);
            let mut keys = computer.keys();
            keys.retain(|key| !key.1);
            keys.sort_unstable();
            assert_eq!(keys, [(4, false), (5, false), (6, false)], "{round}");
            computer.run(1_000);
            assert_eq!(computer.keys(), []);
            assert_eq!(computer.get().controller.used_slots(), 0);
            computer.plug(&[3], Device::multi_hub(4));
            computer.run(1_500);
        }
    }
}

/// "`usb` switches on the power of all its ports, waits as long as the hub asks for".
#[test]
fn a_hub_that_needs_time_for_its_power() {
    for power_good in [0, 1, 50, 250, 255] {
        let mut hub = Device::hub(Speed::High, 4);
        hub.as_hub().power_good = power_good;
        let mut computer = Computer::started();
        computer.plug(&[3], hub);
        // The devices are there already.
        for port in 1..=4 {
            computer.plug(&[3, port], keyboard(SPEEDS[usize::from(port) % 3]));
        }
        computer.run(6_000);
        for port in 1..=4 {
            computer.check_keyboard(&[3, port]);
        }
        assert_eq!(count(&computer, &[3], Step::PortPower), 4);
    }
}

/// "If a slow device is behind a fast hub, the hub gets the request `CLEAR_TT_BUFFER` after an
/// error in a control request." Otherwise the translator of this hub waits for ever.
#[test]
fn errors_behind_a_translator() {
    let hubs: [fn() -> Device; 3] = [
        || Device::hub(Speed::High, 4),
        || Device::multi_hub(4),
        || Device::hub(Speed::Full, 4),
    ];
    for hub in hubs {
        for speed in [Speed::Low, Speed::Full] {
            for step in [
                Step::First8,
                Step::Description,
                Step::Configure,
                Step::Protocol,
            ] {
                for reply in [Reply::Silent, Reply::Hang, Reply::Stall] {
                    let is_silent = reply == Reply::Silent;
                    let mut computer = with(hub());
                    computer.plug(&[3, 4], keyboard(speed).fails(step, 2, reply));
                    computer.run(8_000);
                    let name = format!("{step:?} at {speed:?}");
                    assert!(
                        computer.is_in_use(&[3, 4]),
                        "{name}: {:?}",
                        computer.lines()
                    );
                    computer.check_keyboard(&[3, 4]);
                    let clears = count(&computer, &[3], Step::ClearTt);
                    let is_fast = hub().speed == Speed::High;
                    assert!(is_fast || clears == 0, "this hub has no translator");
                    assert!(!is_fast || !is_silent || clears >= 2, "{name}");
                }
            }
        }
    }
}

/// Requests to the hub itself that fail. If that ends, the hub works again, and nobody else has
/// noticed anything.
#[test]
fn a_hub_that_refuses_something() {
    for step in [
        Step::HubDescription,
        Step::PortPower,
        Step::PortStatus,
        Step::PortReset,
        Step::PortClear,
        Step::ClearHalt,
    ] {
        for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
            for count in [1, 1_000] {
                let mut computer = Computer::started();
                computer.plug(&[1], Device::keyboard());
                computer.run(1_000);
                let hub = Device::hub(Speed::High, 4).fails(step, count, reply.clone());
                computer.plug(&[3], hub);
                computer.plug(&[3, 1], Device::keyboard());
                for _ in 0..10 {
                    computer.run(1_000);
                    computer.check_keyboard(&[1]);
                }
                if count == 1 {
                    // Whoever failed because of that works after it was pulled out.
                    computer.pull(&[3, 1]);
                    computer.run(1_000);
                    computer.plug(&[3, 1], Device::keyboard());
                    computer.run(4_000);
                    assert!(
                        computer.is_in_use(&[3, 1]),
                        "{step:?}, {reply:?}: {:?}",
                        computer.lines()
                    );
                    computer.check_keyboard(&[3, 1]);
                }
            }
        }
    }
}

/// An error at the endpoint where a hub reports changes.
#[test]
fn errors_in_the_reports_of_a_hub() {
    for error in [Packet::Stall, Packet::Silent] {
        for errors in [1, 2, 3, 5] {
            let mut computer = with(Device::hub(Speed::High, 4));
            for _ in 0..errors {
                let mut world = computer.get();
                let queue = &mut world.controller.bus.device(&[3]).queue;
                queue.push_back(error.clone());
            }
            computer.run(3_000);
            assert!(computer.is_in_use(&[3]), "{errors} times {error:?}");
            computer.plug(&[3, 1], Device::keyboard());
            computer.run(1_500);
            computer.check_keyboard(&[3, 1]);
        }
    }
}

/// What a hub says about itself can be wrong.
#[test]
fn hubs_that_say_anything() {
    let descriptions: [&[u8]; 8] = [
        &[9, 0x29, 0, 0, 0, 50, 0, 0, 0xff],
        &[9, 0x29, 255, 0, 0, 255, 0, 0, 0xff],
        &[9, 0x29, 4],
        &[9, 0x29, 4, 0, 0, 50],
        &[0, 0x29, 4, 0, 0, 50, 0],
        &[9, 0x2a, 4, 0, 0, 50, 0],
        &[],
        &[255; 8],
    ];
    for bytes in descriptions {
        let mut computer = Computer::started();
        computer.plug(&[1], Device::keyboard());
        let reply = Reply::Data(bytes.to_vec());
        let mut hub = Device::hub(Speed::High, 4);
        hub.is_honest = false;
        computer.plug(&[3], hub.fails(Step::HubDescription, 1_000, reply));
        computer.plug(&[3, 1], Device::keyboard());
        computer.run(10_000);
        computer.check_keyboard(&[1]);
    }
    // Any status of a port.
    for bytes in [[0xff; 4], [0; 4], [3, 1, 0, 0], [3, 5, 0x1f, 0]] {
        let mut computer = Computer::started();
        computer.plug(&[1], Device::keyboard());
        let reply = Reply::Data(bytes.to_vec());
        let mut hub = Device::hub(Speed::High, 4);
        hub.is_honest = false;
        computer.plug(&[3], hub.fails(Step::PortStatus, 30, reply));
        computer.plug(&[3, 1], Device::keyboard());
        for _ in 0..10 {
            computer.run(1_000);
            computer.check_keyboard(&[1]);
        }
    }
}

/// A device behind a hub, or the hub itself, goes at any moment.
#[test]
fn devices_that_come_and_go_behind_a_hub() {
    for time in (0..900).step_by(7) {
        for gone in [vec![3], vec![3, 2]] {
            let mut computer = Computer::started();
            computer.plug(&[1], Device::keyboard());
            computer.run(1_000);
            computer.plug(&[3], Device::hub(Speed::High, 4));
            computer.plug(&[3, 2], Device::keyboard());
            let now = computer.get().now;
            let at = now + time * MS + time % 11 * 97;
            let place = gone.clone();
            computer.get().at(at, move |world| {
                world.pull(&place);
            });
            computer.run(time + 30);
            if gone.len() == 1 {
                computer.plug(&[3], Device::multi_hub(3));
            }
            computer.plug(&[3, 2], keyboard(Speed::Full));
            computer.run(3_500);
            assert!(
                computer.is_in_use(&[3, 2]),
                "{time} ms, {gone:?}: {:?}",
                computer.lines()
            );
            computer.check_keyboard(&[3, 2]);
            computer.check_keyboard(&[1]);
            assert_eq!(computer.get().controller.used_slots(), 3);
        }
    }
}

/// "every new one answers at the address 0 first", so there must never be two of them. Here one
/// behind a hub is exchanged while the driver gets it ready, and another one comes elsewhere.
#[test]
fn only_one_device_at_the_address_0() {
    for time in (0..320).step_by(3) {
        let mut computer = with(Device::hub(Speed::Full, 4));
        computer.plug(&[3, 2], Device::keyboard());
        let now = computer.get().now;
        computer.get().at(now + time * MS, |world| {
            world.swap(&[3, 2], Device::keyboard());
            world.plug(&[1], Device::keyboard());
        });
        computer.run(3_000);
        computer.check_keyboard(&[1]);
        computer.check_keyboard(&[3, 2]);
    }
}

/// Hubs count towards the 16, and a full computer goes on with all of them.
#[test]
fn a_full_computer() {
    let mut computer = Computer::started();
    let mut all = Vec::new();
    for port in 1..=3 {
        computer.plug(&[port], Device::hub(Speed::High, 7));
        for behind in 1..=4 {
            computer.plug(&[port, behind], keyboard(SPEEDS[usize::from(behind) % 3]));
            all.push(vec![port, behind]);
        }
    }
    computer.plug(&[4], Device::keyboard());
    all.push(vec![4]);
    computer.run(12_000);
    for place in &all {
        computer.check_keyboard(place);
    }
    assert_eq!(computer.get().controller.used_slots(), 16);
    computer.run(60_000);
    computer.lines();
    computer.plug(&[1, 7], Device::keyboard());
    computer.run(2_000);
    assert_eq!(
        computer.lines(),
        ["WARN usb/1: port 1.7: there are 16 keyboards, hubs and sticks already"]
    );
    computer.pull(&[2]);
    computer.run(3_000);
    computer.check_keyboard(&[1, 7]);
}
