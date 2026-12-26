//! New devices: which steps they go through, and all that goes wrong there.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use crate::bus::{Device, MS, Reply, Speed, Step, configuration, endpoint, human, interface};
use crate::controller::{
    ADDRESS_DEVICE, CONFIGURE, DISABLE_SLOT, ENABLE_SLOT, EVALUATE, RESET_ENDPOINT, SET_DEQUEUE,
    STOP_ENDPOINT, Shape, Trouble, Wrong,
};
use crate::world::Computer;

/// The line for a device after 3 attempts begins so.
const BROKEN: &str = "WARN usb/1: port 3: the device does not work: ";

/// A computer whose keyboard at port 1 works already.
pub fn with_keyboard() -> Computer {
    with_keyboard_at(Shape::default())
}

fn with_keyboard_at(shape: Shape) -> Computer {
    let mut computer = Computer::new(shape);
    computer.plug(&[1], Device::keyboard());
    computer.start().unwrap();
    computer.run(1_000);
    computer.check_keyboard(&[1]);
    computer.lines();
    computer
}

/// Lets time pass while somebody types on the keyboard at port 1. "Meanwhile it goes on with all
/// others, so no device can make another one wait for its keys."
pub fn type_for(computer: &mut Computer, milliseconds: u64) {
    for _ in 0..milliseconds / 100 {
        computer.keys();
        let pressed = computer.get().now;
        computer.get().report(&[1], &[0, 0, 9, 0, 0, 0, 0, 0]);
        computer.run(50);
        computer.get().report(&[1], &[0; 8]);
        computer.run(50);
        let keys = computer.get().keys.clone();
        let own: Vec<_> = keys.iter().filter(|key| key.usage == 9).collect();
        assert_eq!(own.len(), 2, "{keys:?}");
        assert!(own[0].at - pressed < 15 * MS, "the keyboard has to wait");
    }
}

fn resets(computer: &Computer, place: &[u8]) -> usize {
    computer.get().controller.bus.device(place).resets
}

/// Every step that can go wrong, and whether the device sends something then.
const STEPS: [(Step, bool); 6] = [
    (Step::Address, false),
    (Step::First8, true),
    (Step::Description, true),
    (Step::Configuration, true),
    (Step::Configure, false),
    (Step::Protocol, false),
];

/// "If a step fails, or takes too long, the attempt has failed. After 3 attempts, `usb` ignores
/// the device until somebody pulls it out."
#[test]
fn a_step_that_fails() {
    for (step, has_data) in STEPS {
        let late = Reply::Late(1_300 * MS, Box::new(Reply::Data(Vec::new())));
        let mut replies = vec![Reply::Stall, Reply::Silent, Reply::Hang, late];
        if has_data {
            replies.push(Reply::Data(Vec::new()));
            replies.push(Reply::Data(vec![0; 3]));
        }
        for reply in replies {
            for speed in [Speed::Low, Speed::Full, Speed::High] {
                let packet = if speed == Speed::High { 64 } else { 8 };
                let new = || Device::keyboard_with(speed, packet, 8, 10);
                // It works at the third attempt.
                let mut computer = with_keyboard();
                computer.plug(&[3], new().fails(step, 2, reply.clone()));
                type_for(&mut computer, 8_000);
                let name = format!("{step:?}, {reply:?}, {speed:?}");
                assert_eq!(resets(&computer, &[3]), 3, "{name}");
                assert_eq!(
                    computer.lines(),
                    ["usb/1: port 3: a keyboard, 046d:c31c"],
                    "{name}"
                );
                computer.check_keyboard(&[3]);
                computer.pull(&[3]);
                computer.run(300);
                assert_eq!(computer.lines(), ["usb/1: port 3: gone"], "{name}");

                // It never works.
                computer.plug(&[3], new().fails(step, 1_000, reply.clone()));
                type_for(&mut computer, 8_000);
                computer.run(20_000);
                assert_eq!(resets(&computer, &[3]), 3, "{name}");
                let lines = computer.lines();
                assert!(
                    lines.len() == 1
                        && lines[0].starts_with(BROKEN)
                        && lines[0].len() > BROKEN.len(),
                    "{name}: {lines:?}"
                );
                assert_eq!(computer.get().controller.used_slots(), 1, "{name}");
                // Somebody else comes.
                computer.pull(&[3]);
                computer.run(200);
                computer.plug(&[3], new());
                type_for(&mut computer, 1_500);
                computer.check_keyboard(&[3]);
                assert_eq!(computer.lines(), ["usb/1: port 3: a keyboard, 046d:c31c"]);
            }
        }
    }
}

/// A request may take nearly 1 second. "One attempt has 5 seconds for everything together."
#[test]
fn slow_steps() {
    let late = |time: u64| Reply::Late(time * MS, Box::new(Reply::Data(Vec::new())));
    for (step, _) in STEPS {
        let mut computer = with_keyboard();
        computer.plug(&[3], Device::keyboard().fails(step, 100, late(800)));
        type_for(&mut computer, 3_500);
        assert_eq!(resets(&computer, &[3]), 1, "{step:?}");
        computer.check_keyboard(&[3]);
    }
    // Every step alone is fast enough.
    let mut slow = Device::keyboard();
    for (step, _) in STEPS {
        slow = slow.fails(step, 1_000, late(950));
    }
    let mut computer = with_keyboard();
    computer.plug(&[3], slow);
    let begin = computer.get().now;
    while resets(&computer, &[3]) < 2 {
        computer.run(10);
        assert!(computer.get().now - begin < 7_000 * MS);
    }
    let time = (computer.get().now - begin) / MS;
    assert!((5_000..=6_300).contains(&time), "{time} ms");
    computer.run(15_000);
    assert_eq!(resets(&computer, &[3]), 3);
    assert!(computer.lines()[0].starts_with(BROKEN));
}

/// "The device must stay connected without a break for 100 ms. That runs for all new devices at
/// the same time."
#[test]
fn a_loose_plug() {
    let mut computer = with_keyboard();
    for time in [1, 5, 50, 80, 95, 99] {
        computer.plug(&[3], Device::keyboard());
        computer.run(time);
        assert_eq!(resets(&computer, &[3]), 0);
        computer.pull(&[3]);
        computer.run(3);
    }
    computer.plug(&[3], Device::keyboard());
    computer.run(1_000);
    computer.check_keyboard(&[3]);

    // All ports together, which must not take 100 ms for each.
    let shape = Shape {
        ports: 16,
        usb2: vec![(1, 16)],
        usb3: Vec::new(),
        ..Shape::default()
    };
    let mut computer = Computer::running(shape);
    for port in 1..=16 {
        computer.plug(&[port], Device::keyboard());
    }
    let mut time = 0;
    while !computer.is_in_use(&[16]) {
        computer.run(10);
        time += 10;
        assert!(time < 16 * 200 + 100, "{time} ms are too long");
    }
}

/// "Devices wait in the order in which they came. One that has failed, or that comes again, goes
/// to the end."
#[test]
fn the_order_of_devices() {
    let mut computer = with_keyboard();
    let bad = Device::keyboard().fails(Step::First8, 2, Reply::Hang);
    computer.plug(&[4], bad);
    computer.run(10);
    computer.plug(
        &[3],
        Device::keyboard().fails(Step::Configure, 1, Reply::Hang),
    );
    computer.run(10);
    computer.plug(&[2], Device::keyboard());
    let mut order = Vec::new();
    for _ in 0..1_000 {
        computer.run(10);
        for port in [2, 3, 4] {
            let count = resets(&computer, &[port]);
            for _ in order.iter().filter(|other| **other == port).count()..count {
                order.push(port);
            }
        }
    }
    assert_eq!(order, [4, 3, 2, 4, 3, 4]);
    for port in [2, 3, 4] {
        computer.check_keyboard(&[port]);
    }
    assert_eq!(
        computer.lines(),
        [2, 3, 4].map(|port| format!("usb/1: port {port}: a keyboard, 046d:c31c"))
    );
}

/// A device goes at any moment while the driver gets it ready, and another one comes.
#[test]
fn devices_that_come_and_go_at_each_step() {
    for time in (0..450).step_by(3) {
        for is_quiet in [false, true] {
            let mut computer = with_keyboard();
            computer.get().controller.trouble.is_quiet = is_quiet;
            computer.plug(&[3], Device::keyboard());
            let now = computer.get().now;
            let at = now + time * MS + time % 7 * 131;
            computer.get().at(at, |world| {
                world.pull(&[3]);
            });
            computer.run(time + 10);
            computer.plug(&[3], Device::keyboard_with(Speed::Full, 64, 16, 8));
            type_for(&mut computer, 2_500);
            computer.check_keyboard(&[3]);
            assert_eq!(computer.get().controller.used_slots(), 2, "{time} ms");
            let lines = computer.lines();
            let count = |end: &str| lines.iter().filter(|line| line.ends_with(end)).count();
            let warnings = lines.iter().filter(|line| line.starts_with("WARN")).count();
            assert_eq!(warnings, 0, "{lines:?}");
            assert_eq!(
                count("a keyboard, 046d:c31c"),
                1 + count("gone"),
                "{lines:?}"
            );
        }
    }
}

/// The same, but faster than the driver can see. The port says only that something has changed.
#[test]
fn devices_that_are_exchanged_at_each_step() {
    for time in (0..450).step_by(3) {
        let mut computer = with_keyboard();
        computer.plug(&[3], Device::keyboard());
        let now = computer.get().now;
        let at = now + time * MS + time % 5 * 171;
        computer.get().at(at, move |world| {
            let new = Device::keyboard_with(Speed::Full, 16, 9, 8);
            world.swap(&[3], new);
        });
        computer.run(time + 10);
        type_for(&mut computer, 2_500);
        computer.check_keyboard(&[3]);
        assert_eq!(computer.get().controller.used_slots(), 2, "{time} ms");
    }
}

/// The keys of a keyboard that goes are let go.
#[test]
fn a_keyboard_goes() {
    for is_quiet in [false, true] {
        let mut computer = with_keyboard();
        computer.get().controller.trouble.is_quiet = is_quiet;
        computer.plug(&[3], Device::keyboard());
        computer.run(1_000);
        computer.lines();
        computer.report(&[3], &[5, 0, 4, 5, 0, 0, 0, 0]);
        computer.keys();
        computer.pull(&[3]);
        computer.run(100);
        let mut keys = computer.keys();
        keys.sort_unstable();
        assert_eq!(keys, [(4, false), (5, false), (0xe0, false), (0xe2, false)]);
        assert_eq!(computer.lines(), ["usb/1: port 3: gone"]);
        computer.run(2_000);
        assert_eq!(computer.keys(), []);
        computer.check_keyboard(&[1]);
    }
}

/// "A command that hangs is usually the fault of the device […]. So after 1 second, `usb` tells
/// the controller to give the command up, and the attempt has failed."
#[test]
fn commands_that_fail_or_hang() {
    // 4: no answer. 5: a wrong TRB. 7: no memory. 8: no room on the bus. 9: no slot. 17: a wrong
    // context. 22: an incompatible device. 28: no room in a hub.
    for command in [ENABLE_SLOT, ADDRESS_DEVICE, EVALUATE, CONFIGURE] {
        for code in [
            None,
            Some(4),
            Some(5),
            Some(7),
            Some(8),
            Some(9),
            Some(17),
            Some(22),
        ] {
            for (count, works) in [(1, true), (2, true), (3, false)] {
                let mut computer = with_keyboard();
                computer.get().controller.trouble.wrong = vec![Wrong {
                    command,
                    skip: 0,
                    count,
                    code,
                }];
                // The packets are longer than 8 bytes, so all four commands are needed.
                computer.plug(&[3], Device::keyboard_with(Speed::Full, 32, 8, 10));
                type_for(&mut computer, 6_000);
                let name = format!("{count} times {command} with {code:?}");
                assert_eq!(computer.is_in_use(&[3]), works, "{name}");
                assert_eq!(
                    computer.get().controller.used_slots(),
                    1 + usize::from(works)
                );
                if works {
                    computer.check_keyboard(&[3]);
                } else {
                    assert!(computer.lines()[0].starts_with(BROKEN), "{name}");
                }
                // Another one works.
                computer.plug(&[2], Device::keyboard());
                type_for(&mut computer, 1_000);
                computer.check_keyboard(&[2]);
            }
        }
    }
}

/// The commands that are needed after an error can fail and hang too. "That is a command too, with
/// the same limits." And "if it only refuses to stop an endpoint, or does not answer that in time,
/// `usb` lets it forget the whole device, and all others go on."
#[test]
fn commands_after_an_error() {
    for command in [STOP_ENDPOINT, RESET_ENDPOINT, SET_DEQUEUE] {
        for reply in [Reply::Hang, Reply::Stall, Reply::Silent] {
            for code in [None, Some(5), Some(19)] {
                for count in [1, 1_000] {
                    let mut computer = with_keyboard();
                    computer.get().controller.trouble.wrong = vec![Wrong {
                        command,
                        skip: 0,
                        count,
                        code,
                    }];
                    let new = Device::keyboard().fails(Step::Description, 2, reply.clone());
                    computer.plug(&[3], new);
                    type_for(&mut computer, 15_000);
                    // The commands work again, and so does another device.
                    computer.get().controller.trouble.wrong.clear();
                    computer.plug(&[2], Device::keyboard());
                    type_for(&mut computer, 8_000);
                    computer.check_keyboard(&[2]);
                }
            }
        }
    }
}

/// "Only if the controller has not done that after 5 more seconds, it is broken, and `usb` ends
/// with the code 1."
#[test]
fn a_command_that_cannot_be_given_up() {
    for command in [
        ENABLE_SLOT,
        ADDRESS_DEVICE,
        EVALUATE,
        CONFIGURE,
        DISABLE_SLOT,
    ] {
        let mut computer = with_keyboard();
        computer.get().controller.trouble = Trouble {
            ignores_abort: true,
            wrong: vec![Wrong {
                command,
                skip: 0,
                count: 1,
                code: None,
            }],
            ..Trouble::default()
        };
        computer.plug(&[3], Device::keyboard_with(Speed::Full, 32, 8, 10));
        if command == DISABLE_SLOT {
            computer.run(1_000);
            computer.pull(&[3]);
        }
        type_for(&mut computer, 5_500);
        assert_eq!(computer.try_run(1_500), Err(usb::End::Broken), "{command}");
    }
}

/// "The same goes if the controller refuses to forget a device, because nobody knows then which RAM
/// it still uses."
#[test]
fn a_controller_that_forgets_no_device() {
    for code in [5, 17] {
        for new in [
            Device::keyboard(),
            Device::stick(Speed::High, 7),
            // One that nobody can use, and one that does not work.
            Device::new(Speed::High, [255, 0, 0], 64, (1, 2)),
            Device::keyboard().fails(Step::Description, 1, Reply::Stall),
        ] {
            let mut computer = with_keyboard();
            computer.get().controller.trouble.wrong = vec![Wrong {
                command: DISABLE_SLOT,
                skip: 0,
                count: 1,
                code: Some(code),
            }];
            computer.plug(&[3], new);
            let mut result = computer.try_run(1_500);
            if result.is_ok() {
                computer.pull(&[3]);
                result = computer.try_run(1_500);
            }
            assert_eq!(result, Err(usb::End::Broken), "code {code}");
        }
    }
}

/// "Every other device is left alone. `usb` writes to the log what it is, and lets the controller
/// forget it." "The class is that of the device, or that of its first interface if the device
/// names none."
#[test]
fn other_devices() {
    let of = |class: [u8; 3], parts: &[Vec<u8>]| {
        let mut device = Device::new(Speed::High, class, 64, (0x0781, 0x5567));
        device.configuration = configuration(1, u8::try_from(parts.len()).unwrap(), parts);
        device
    };
    let stick = interface(0, 2, [8, 6, 80]);
    let mouse = [interface(0, 1, [3, 1, 2]), human(), endpoint(0x81, 4, 10)].concat();
    let tablet = [interface(0, 1, [3, 0, 0]), human(), endpoint(0x81, 8, 10)].concat();
    let vendor = interface(0, 0, [0xff, 0xff, 0xff]);
    for (device, class) in [
        (of([0, 0, 0], std::slice::from_ref(&stick)), 8),
        (of([0, 0, 0], &[mouse]), 3),
        (of([0, 0, 0], &[tablet, stick.clone()]), 3),
        (of([0, 0, 0], std::slice::from_ref(&vendor)), 255),
        (of([0xe0, 1, 1], &[vendor.clone(), stick]), 224),
        (of([0xff, 0, 0], &[vendor]), 255),
    ] {
        let mut computer = with_keyboard();
        computer.plug(&[3], device);
        computer.run(1_000);
        let line = format!("usb/1: port 3: Hyle cannot use this device, 0781:5567, class {class}");
        assert_eq!(computer.lines(), [line]);
        assert_eq!(computer.get().controller.used_slots(), 1);
        assert_eq!(computer.get().controller.bus.device(&[3]).configured, 0);
        // Nobody asks it again, and it goes in silence.
        computer.run(20_000);
        assert_eq!(resets(&computer, &[3]), 1);
        computer.pull(&[3]);
        computer.run(500);
        assert_eq!(computer.lines(), Vec::<String>::new());
        computer.plug(&[3], Device::keyboard());
        computer.run(1_000);
        computer.check_keyboard(&[3]);
    }
}

/// The maker and the model have four digits each.
#[test]
fn short_numbers_in_the_log() {
    let mut computer = Computer::new(Shape::default());
    computer.get().settings.number = 8;
    computer.start().unwrap();
    computer.plug(&[4], Device::new(Speed::Full, [9, 0, 0], 8, (0x1, 0xab)));
    computer.plug(&[1], Device::new(Speed::Full, [2, 0, 0], 8, (0x1, 0xab)));
    computer.run(10_000);
    let lines = computer.lines();
    let line = "usb/8: port 1: Hyle cannot use this device, 0001:00ab, class 2";
    assert!(lines.contains(&line.to_owned()), "{lines:?}");
}

/// "There is room for 16 keyboards, hubs and sticks together. Further ones are ignored until another one
/// is gone, and the log says so."
#[test]
fn too_many_keyboards() {
    let shape = Shape {
        ports: 20,
        usb2: vec![(1, 20)],
        usb3: Vec::new(),
        ..Shape::default()
    };
    let mut computer = Computer::running(shape);
    for port in 1..=16 {
        computer.plug(&[port], Device::keyboard());
        computer.run(400);
    }
    assert_eq!(computer.lines().len(), 16);
    computer.run(60_000);
    computer.plug(&[17], Device::keyboard());
    computer.run(1_000);
    let full = |port: u8| {
        format!("WARN usb/1: port {port}: there are 16 keyboards, hubs and sticks already")
    };
    assert_eq!(computer.lines(), [full(17)]);
    computer.plug(&[18], Device::hub(Speed::High, 4));
    computer.run(1_000);
    assert_eq!(computer.lines(), [full(18)]);
    for port in 1..=16 {
        computer.check_keyboard(&[port]);
    }
    // Other devices need no room.
    computer.plug(&[19], Device::new(Speed::Full, [8, 6, 80], 8, (1, 2)));
    computer.run(1_000);
    let line = "usb/1: port 19: Hyle cannot use this device, 0001:0002, class 8";
    assert_eq!(computer.lines(), [line]);
    computer.pull(&[5]);
    computer.run(3_000);
    computer.check_keyboard(&[17]);
    let lines = computer.lines();
    assert_eq!(
        lines[..2],
        [
            "usb/1: port 5: gone".to_owned(),
            "usb/1: port 17: a keyboard, 046d:c31c".to_owned(),
        ]
    );
}

/// A controller with fewer slots than devices. The page does not name this, so only the others
/// must go on.
#[test]
fn too_few_slots() {
    let mut computer = Computer::running(Shape {
        slots: 2,
        ..Shape::default()
    });
    for port in 1..=4 {
        computer.plug(&[port], Device::keyboard());
        computer.run(500);
    }
    computer.run(5_000);
    computer.check_keyboard(&[1]);
    computer.check_keyboard(&[2]);
    computer.pull(&[1]);
    computer.pull(&[3]);
    computer.run(1_000);
    computer.plug(&[1], Device::keyboard());
    computer.run(6_000);
    computer.check_keyboard(&[1]);
}

/// A request has 1 second, also if somebody types meanwhile, on a computer whose counter stands
/// still while the processor sleeps.
#[test]
fn a_limit_while_somebody_types() {
    let mut computer = Computer::new(Shape::default());
    computer.get().is_steady = false;
    computer.plug(&[1], Device::keyboard());
    computer.start().unwrap();
    computer.run(1_000);
    computer.plug(
        &[3],
        Device::keyboard().fails(Step::Description, 1, Reply::Hang),
    );
    type_for(&mut computer, 4_000);
    computer.check_keyboard(&[3]);
}

/// A port whose reset never ends.
#[test]
fn a_port_that_hangs() {
    let mut computer = with_keyboard();
    computer.get().controller.bus.is_reset_stuck = true;
    computer.plug(&[3], Device::keyboard());
    type_for(&mut computer, 8_000);
    let lines = computer.lines();
    assert!(
        lines.len() == 1 && lines[0].starts_with(BROKEN),
        "{lines:?}"
    );
    computer.get().controller.bus.is_reset_stuck = false;
    computer.pull(&[3]);
    computer.run(200);
    computer.plug(&[2], Device::keyboard());
    type_for(&mut computer, 1_000);
    computer.check_keyboard(&[2]);
}

/// A full-speed device says only in its first 8 bytes how long its packets are.
#[test]
fn packets_of_the_first_endpoint() {
    for packet in [8, 16, 32, 64] {
        let mut computer = with_keyboard();
        computer.plug(&[3], Device::keyboard_with(Speed::Full, packet, 8, 10));
        computer.run(1_000);
        computer.check_keyboard(&[3]);
        assert_eq!(resets(&computer, &[3]), 1);
    }
    // USB 2.0, table 9-8, permits no others.
    for speed in [Speed::Low, Speed::Full, Speed::High] {
        for packet in [0, 1, 7, 9, 63, 65, 255] {
            let mut computer = with_keyboard();
            let mut device = Device::keyboard_with(speed, 8, 8, 10);
            device.description[7] = packet;
            device.packet = if speed == Speed::High { 64 } else { 8 };
            computer.plug(&[3], device);
            type_for(&mut computer, 3_000);
        }
    }
}

/// Events come late, and those of ports later than all others.
#[test]
fn late_events() {
    for (port_delay, delay) in [(30, 0), (0, 5), (200, 0), (90, 12), (3, 40)] {
        let mut computer = Computer::new(Shape::default());
        computer.get().controller.trouble = Trouble {
            port_delay: port_delay * MS,
            delay: delay * MS,
            ..Trouble::default()
        };
        computer.plug(&[1], Device::keyboard());
        computer.start().unwrap();
        computer.plug(&[2], Device::keyboard_with(Speed::Full, 64, 8, 1));
        computer.run(5_000);
        for port in [1, 2] {
            computer.keys();
            computer.get().report(&[port], &[0, 0, 4, 0, 0, 0, 0, 0]);
            computer.run(100);
            computer.get().report(&[port], &[0; 8]);
            computer.run(100);
            assert_eq!(
                computer.keys(),
                [(4, true), (4, false)],
                "{port_delay}, {delay}"
            );
        }
        computer.pull(&[1]);
        computer.run(50 + port_delay);
        computer.plug(&[1], Device::keyboard());
        computer.run(3_000);
        assert!(computer.is_in_use(&[1]));
    }
}

/// Errors while the driver wakes up late, or while the controller tells late what it has done. What
/// is left of one attempt must not harm the next one.
#[test]
fn late_events_after_errors() {
    for lag in [0, 3, 25] {
        for delay in [0, 2, 15] {
            for (step, _) in STEPS {
                for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
                    let mut computer = Computer::started();
                    let mut world = computer.get();
                    world.lag = lag * MS;
                    world.controller.trouble.delay = delay * MS;
                    drop(world);
                    computer.plug(&[3], Device::keyboard().fails(step, 2, reply.clone()));
                    computer.run(15_000);
                    let name = format!("{step:?}, {reply:?}, {lag} and {delay} ms late");
                    assert!(computer.is_in_use(&[3]), "{name}: {:?}", computer.lines());
                    computer.check_keyboard(&[3]);
                }
            }
        }
    }
}

/// So many reports that every ring begins anew many times.
#[test]
fn many_reports() {
    let mut computer = with_keyboard();
    for round in 0..3_000_u16 {
        let key = 4 + (round % 100) as u8;
        computer.get().report(&[1], &[0, 0, key, 0, 0, 0, 0, 0]);
        computer.run(11);
    }
    let keys = computer.keys();
    assert_eq!(keys.iter().filter(|key| key.1).count(), 3_000);
    computer.report(&[1], &[0; 8]);
    computer.check_keyboard(&[1]);
}

/// The same for commands and new devices.
#[test]
fn many_devices_one_after_the_other() {
    let mut computer = with_keyboard();
    for round in 0..300 {
        let speed = [Speed::Low, Speed::Full, Speed::High][round % 3];
        let packet = [8, 32, 64][round % 3];
        computer.plug(&[3], Device::keyboard_with(speed, packet, 8, 10));
        computer.run(700);
        computer.check_keyboard(&[3]);
        computer.pull(&[3]);
        computer.run(100);
    }
    computer.check_keyboard(&[1]);
    assert_eq!(computer.get().controller.used_slots(), 1);
}

/// Bytes that are nearly right.
fn description() -> impl Strategy<Value = Vec<u8>> {
    let right = Device::keyboard_with(Speed::Full, 8, 8, 10);
    let whole = [right.description.clone(), right.configuration.clone()];
    let hub = Device::hub(Speed::Full, 4);
    let bases = [whole.to_vec(), vec![hub.description, hub.configuration]].concat();
    let change = (
        any::<prop::sample::Index>(),
        prop_oneof![any::<u8>(), select(vec![0, 1, 2, 4, 5, 9, 255])],
    );
    let nearly = (
        select(bases),
        vec(change, 0..4),
        any::<prop::sample::Index>(),
        any::<bool>(),
    );
    let nearly = nearly.prop_map(|(mut bytes, changes, length, is_cut)| {
        for (index, value) in changes {
            let index = index.index(bytes.len());
            bytes[index] = value;
        }
        if is_cut {
            bytes.truncate(length.index(bytes.len() + 1));
        }
        bytes
    });
    prop_oneof![4 => nearly, 1 => vec(any::<u8>(), 0..300)]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 150, failure_persistence: None, ..ProptestConfig::default() })]

    /// "It believes nothing that a device or the controller says. […] Every length and number is
    /// checked before it is used, and a wrong one costs only this device."
    #[test]
    fn devices_that_say_anything(
        first in description(),
        second in description(),
        is_hub in any::<bool>(),
        speed in select(vec![Speed::Low, Speed::Full, Speed::High]),
        reports in vec(vec(any::<u8>(), 0..9), 0..5),
    ) {
        let mut computer = with_keyboard();
        let packet = if speed == Speed::High { 64 } else { 8 };
        let mut device = if is_hub {
            Device::hub(speed, 3)
        } else {
            Device::keyboard_with(speed, packet, 8, 10)
        };
        device.description = first;
        device.configuration = second;
        device.packet = usize::from(packet);
        device.is_honest = false;
        computer.plug(&[3], device);
        type_for(&mut computer, 1_000);
        for report in reports {
            let mut world = computer.get();
            world.controller.bus.device(&[3]).queue.push_back(crate::bus::Packet::Data(report));
        }
        type_for(&mut computer, 1_000);
        computer.pull(&[3]);
        computer.run(16_000);
        computer.plug(&[3], Device::keyboard());
        type_for(&mut computer, 1_000);
        computer.check_keyboard(&[3]);
        prop_assert_eq!(computer.get().controller.used_slots(), 2);
    }
}
