//! Commands and requests that fail, hang, or lie.

use usb::End;

use crate::bus::{Device, PortTrick, Speed, Trick};
use crate::paper::{
    ADD_ENDPOINT, Build, CHANGE_DEVICE, CommandTrick, LEAVE_SLOT, MOVE_ENDPOINT, REQUEST,
    RESET_ENDPOINT, SET_ADDRESS, STOP_ENDPOINT, TAKE_SLOT,
};
use crate::world::Computer;

/// A computer with a keyboard at port 8, which must always work. All others can fail.
fn computer() -> Computer {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[8], Device::keyboard());
    computer.wait(500);
    computer.log();
    computer
}

/// Waits, and checks all the time that the keyboard at port 8 works.
#[track_caller]
fn wait_and_type(computer: &mut Computer, times: usize) {
    for _ in 0..times {
        computer.try_keyboard(&[8]);
    }
}

/// The devices that are tried, and where they are.
fn devices() -> [(Vec<u8>, Device); 5] {
    [
        (vec![5], Device::keyboard()),
        // The first packets have another length than it thinks.
        (vec![5], Device::keyboard_with(Speed::Full, 64, 8, 4)),
        (vec![5], Device::hub(Speed::High, 4)),
        (vec![6, 1], Device::keyboard()),
        (vec![7, 1], Device::keyboard()),
    ]
}

/// A computer with two hubs for them: a fast and a slow one.
fn computer_with_hubs() -> Computer {
    let mut computer = computer();
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.plug(&[7], Device::hub(Speed::Full, 4));
    computer.wait(1_000);
    assert_eq!(computer.log().len(), 2);
    computer
}

#[test]
fn a_device_can_misbehave_at_each_request() {
    let tricks = [
        Trick::Never,
        Trick::Stall,
        Trick::Error(4),
        Trick::Error(3),
        Trick::Lie(vec![]),
        Trick::Lie(vec![0; 1_024]),
        Trick::Lie(vec![0xff; 1_024]),
    ];
    for (way, device) in devices() {
        for number in 0..10 {
            for trick in &tricks {
                let mut computer = computer_with_hubs();
                let mut device = device.clone();
                device.tricks.insert(number, trick.clone());
                computer.plug(&way, device);
                wait_and_type(&mut computer, 30);
                let log = computer.log();
                assert_eq!(log.len(), 1, "{way:?}, {number}, {trick:?}: {log:?}");
                let is_used = log[0].contains("a keyboard") || log[0].contains("a hub");
                assert!(is_used, "{way:?}, {number}, {trick:?}: {log:?}");
                computer.pull(&way);
                computer.wait(200);
                assert_eq!(computer.world.get().paper.count_slots(), 3);
                assert_eq!(computer.end, None);
            }
        }
    }
}

#[test]
fn a_device_that_never_works_is_ignored() {
    let reasons = [
        (Trick::Never, "it does not answer in time"),
        (Trick::Stall, "it refuses a request that it must know"),
        (Trick::Error(4), "the controller reports the error 4"),
    ];
    for (way, mut device) in devices() {
        for (trick, reason) in &reasons {
            let mut computer = computer_with_hubs();
            device.always = Some(trick.clone());
            computer.plug(&way, device.clone());
            // This one waits until the driver has given up.
            computer.plug(&[6, 3], Device::keyboard());
            wait_and_type(&mut computer, 60);
            let log = computer.log();
            let ports: Vec<_> = way.iter().map(u8::to_string).collect();
            let expected = format!(
                "WARN usb/1: port {}: the device does not work: {reason}",
                ports.join(".")
            );
            assert!(log.contains(&expected), "{way:?}: {log:?}");
            assert_eq!(log.len(), 2, "{log:?}");
            computer.try_keyboard(&[6, 3]);
            // Nobody asks it for anything any more.
            let resets = computer.world.get().paper.device(&way).unwrap().resets;
            computer.wait(20_000);
            assert_eq!(
                computer.world.get().paper.device(&way).unwrap().resets,
                resets
            );
            // After that, another one works there.
            computer.pull(&way);
            computer.wait(50);
            computer.plug(&way, Device::keyboard());
            computer.wait(1_000);
            computer.try_keyboard(&way);
        }
    }
}

#[test]
fn a_port_can_fail() {
    let cases = [
        (PortTrick::Never, "its port stays off after a reset"),
        (PortTrick::Off, "its port stays off after a reset"),
        (PortTrick::Speed, "its speed is unknown"),
    ];
    for way in [vec![5], vec![6, 1]] {
        for (trick, reason) in cases {
            for count in [1, 2, 3] {
                let mut computer = computer_with_hubs();
                let mut device = Device::keyboard();
                device.port_tricks = vec![trick; count].into();
                computer.plug(&way, device);
                wait_and_type(&mut computer, 50);
                let log = computer.log();
                assert_eq!(log.len(), 1, "{log:?}");
                let has_failed = log[0].contains(reason) && log[0].starts_with("WARN");
                assert_eq!(has_failed, count == 3, "{way:?}, {trick:?}: {log:?}");
            }
        }
    }
}

#[test]
fn a_command_can_fail_or_hang_once() {
    use CommandTrick::{Code, Hangs, HangsAndWorks, IsNotSeen};
    let kinds = [
        TAKE_SLOT,
        LEAVE_SLOT,
        SET_ADDRESS,
        ADD_ENDPOINT,
        CHANGE_DEVICE,
    ];
    let endpoints = [RESET_ENDPOINT, STOP_ENDPOINT, MOVE_ENDPOINT];
    for (way, device) in devices() {
        for kind in kinds.into_iter().chain(endpoints) {
            for trick in [Code(5), Code(19), Hangs, HangsAndWorks, IsNotSeen] {
                // These end the program, and have a test of their own.
                if let Code(code) = trick
                    && (kind == LEAVE_SLOT || kind == STOP_ENDPOINT && code == 5)
                {
                    continue;
                }
                let mut computer = computer_with_hubs();
                let mut device = device.clone();
                if endpoints.contains(&kind) {
                    // Only an error leads to these commands.
                    let trick = if kind == STOP_ENDPOINT {
                        Trick::Never
                    } else {
                        Trick::Stall
                    };
                    device.tricks.insert(3, trick);
                }
                computer
                    .world
                    .get()
                    .paper
                    .command_tricks
                    .push((kind, 0, trick));
                computer.plug(&way, device);
                // The driver never waits for more than a second and a bit.
                computer.wait(4_000);
                if kind == LEAVE_SLOT {
                    computer.pull(&way);
                    computer.wait(1_500);
                    computer.plug(&way, Device::keyboard());
                    computer.wait(1_000);
                    computer.log().remove(0);
                }
                let context = format!("{way:?}, {kind}, {trick:?}");
                let log = computer.log();
                assert_eq!(computer.end, None, "{context}: {log:?}");
                assert!(
                    log.iter().all(|line| !line.starts_with("WARN")),
                    "{context}: {log:?}"
                );
                wait_and_type(&mut computer, 3);
                let paper = &computer.world.get().paper;
                assert_eq!(paper.count_slots(), 4, "{context}: {log:?}");
            }
        }
    }
}

#[test]
fn a_controller_that_hangs_ends_the_program() {
    for kind in [TAKE_SLOT, SET_ADDRESS, ADD_ENDPOINT] {
        let mut computer = computer();
        computer.world.get().paper.command_tricks = vec![(kind, 0, CommandTrick::HangsForEver)];
        computer.plug(&[5], Device::keyboard());
        // The others work until the end.
        wait_and_type(&mut computer, 55);
        assert_eq!(computer.end, None);
        computer.wait(1_500);
        assert_eq!(computer.end, Some(End::Broken));
        let log = computer.log();
        assert_eq!(
            log,
            ["ERROR usb/1: the controller does not give up a command"]
        );
    }
}

#[test]
fn a_controller_must_forget_a_device() {
    // A refusal is the end. A command that was given up gets three attempts.
    let (refusal, hangs) = (CommandTrick::Code(5), CommandTrick::Hangs);
    let broken = Some(End::Broken);
    for (trick, count, end) in [(refusal, 1, broken), (hangs, 2, None), (hangs, 3, broken)] {
        let mut computer = computer();
        computer.world.get().paper.command_tricks = vec![(LEAVE_SLOT, 0, trick); count];
        computer.pull(&[8]);
        computer.wait(4_000);
        assert_eq!(computer.end, end);
        let line = "ERROR usb/1: the controller does not forget a device";
        assert_eq!(computer.log().contains(&line.into()), end.is_some());
    }
}

#[test]
fn a_controller_can_have_forgotten_a_device_already() {
    let mut computer = computer();
    computer.world.get().paper.command_tricks =
        vec![(LEAVE_SLOT, 0, CommandTrick::WorksWithCode(11))];
    computer.pull(&[8]);
    computer.wait(100);
    computer.plug(&[8], Device::keyboard());
    computer.wait(500);
    computer.try_keyboard(&[8]);
}

#[test]
fn a_report_cannot_miss_more_than_was_asked_for() {
    let mut computer = computer();
    let slot = computer.world.get().paper.slot(&[8]).unwrap();
    let job = computer.world.get().paper.job(slot, 3).unwrap();
    let control = 32 << 10 | 3 << 16 | u32::from(slot) << 24;
    let event = [job as u32, (job >> 32) as u32, 13 << 24 | 0xffff, control];
    computer.world.get().paper.commands_done.clear();
    computer.world.get().paper.post(event);
    computer.wait(50);
    let first = computer.world.get().paper.commands_done[0];
    assert_eq!(first, (STOP_ENDPOINT, slot, 1));
    computer.try_keyboard(&[8]);
}

#[test]
fn a_device_can_be_too_slow_as_a_whole() {
    let mut computer = computer();
    // Each request is in time, but all of them together are not.
    computer.world.get().paper.request_time = 900_000;
    computer.plug(&[5], Device::keyboard());
    computer.wait(4_900);
    let resets = |computer: &Computer| {
        let mut world = computer.world.get();
        world.paper.device(&[5]).unwrap().resets
    };
    assert_eq!(resets(&computer), 1);
    wait_and_type(&mut computer, 10);
    computer.wait(500);
    assert_eq!(resets(&computer), 2);
}

#[test]
fn a_change_without_an_event_is_noticed_before_the_reset() {
    // The first device keeps the other one waiting. That one is exchanged at some moment.
    for time in (20..1_400).step_by(9) {
        let mut computer = computer();
        let mut first = Device::keyboard();
        first.tricks.insert(0, Trick::Never);
        computer.plug(&[6], first);
        computer.wait(5);
        computer.plug(&[5], Device::keyboard());
        computer.wait(time);
        let device = Device::keyboard();
        let mut world = computer.world.get();
        if world.paper.device(&[5]).unwrap().resets == 0 {
            world.paper.change_in_silence(5, Some(device));
        }
        drop(world);
        // The controller checks that nobody resets the new one too early.
        computer.wait(3_000);
        computer.try_keyboard(&[5]);
        computer.try_keyboard(&[6]);
    }
}

#[test]
fn the_address_of_a_device_that_is_gone_is_awaited() {
    let mut computer = computer();
    computer.world.get().paper.command_tricks = vec![(SET_ADDRESS, 0, CommandTrick::Hangs)];
    computer.plug(&[6], Device::keyboard());
    computer.wait(10);
    computer.plug(&[5], Device::keyboard());
    computer.wait(300);
    computer.pull(&[6]);
    // The controller could still send the address, and the next device would take it.
    computer.wait(500);
    let resets = computer.world.get().paper.device(&[5]).unwrap().resets;
    assert_eq!(resets, 0);
    computer.wait(1_500);
    computer.try_keyboard(&[5]);
}

#[test]
fn a_change_right_before_the_reset_is_not_lost() {
    let try_it = |time: Option<u64>| {
        let mut computer = computer();
        let start = computer.world.get().paper.now;
        computer.world.get().paper.port_resets.clear();
        computer.plug(&[5], Device::keyboard());
        if let Some(time) = time {
            computer.world.get().after(time - start, |world| {
                world
                    .paper
                    .change_in_silence(5, Some(Device::keyboard_with(Speed::Full, 64, 16, 2)));
            });
        }
        computer.wait(2_500);
        computer.try_keyboard(&[5]);
        computer.world.get().paper.port_resets[0]
    };
    let reset = try_it(None);
    for time in reset - 30..reset + 3 {
        try_it(Some(time));
    }
}

#[test]
fn a_port_can_switch_itself_on() {
    let mut computer = computer();
    computer.plug(&[6], Device::keyboard());
    computer.wait(10);
    computer.plug(&[5], Device::keyboard());
    computer.wait(50);
    computer.world.get().paper.change_in_silence(5, None);
    // The ring for events was full, so the driver looks at all ports.
    computer.world.get().paper.post([0, 0, 21 << 24, 37 << 10]);
    // The controller checks that no two devices answer at the address 0.
    computer.wait(1_000);
    computer.try_keyboard(&[5]);
    computer.try_keyboard(&[6]);
}

#[test]
fn a_device_is_forgotten_if_an_endpoint_does_not_stop() {
    for trick in [CommandTrick::Code(5), CommandTrick::Hangs] {
        let mut computer = computer();
        computer.world.get().paper.command_tricks = vec![(STOP_ENDPOINT, 0, trick)];
        let mut device = Device::keyboard();
        device.tricks.insert(2, Trick::Never);
        computer.plug(&[5], device);
        wait_and_type(&mut computer, 30);
        // The endpoint can still use its RAM until the controller has forgotten the device.
        let done = std::mem::take(&mut computer.world.get().paper.commands_done);
        let stop = done.iter().position(|(kind, ..)| *kind == STOP_ENDPOINT);
        let slot = done[stop.unwrap()].1;
        let mut next = done[stop.unwrap() + 1..].iter();
        let next = next.find(|(_, other, _)| *other == slot);
        assert_eq!(next, Some(&(LEAVE_SLOT, slot, 1)));
        // The next attempt works.
        computer.try_keyboard(&[5]);
        assert_eq!(computer.end, None);
    }
}

#[test]
fn a_controller_can_give_a_wrong_number() {
    // 1 is in use, 0 is none, and the last ones are more than the driver has asked for.
    for slot in [0, 1, 18, 255] {
        let mut computer = computer();
        computer.world.get().paper.command_tricks = vec![(TAKE_SLOT, 0, CommandTrick::Slot(slot))];
        computer.plug(&[5], Device::keyboard());
        computer.wait(500);
        assert_eq!(computer.end, Some(End::Broken));
    }
}

#[test]
fn errors_in_reports() {
    let down = [0, 0, 4, 0, 0, 0, 0, 0];
    for (way, _) in devices() {
        for code in [4, 6, 3, 200] {
            let mut computer = computer_with_hubs();
            computer.plug(&way, Device::keyboard());
            computer.wait(1_000);
            assert_eq!(computer.log().len(), 1);
            computer.press(&way, down);
            computer.wait(50);
            assert_eq!(computer.keys(), [(4, true)]);
            let resets = |computer: &Computer| {
                let mut world = computer.world.get();
                world.paper.device(&way).unwrap().resets
            };
            // Two errors in a row, twice. The report comes anyway.
            for usage in [5, 6] {
                let mut world = computer.world.get();
                let device = world.paper.device(&way).unwrap();
                device.errors = [Some(code), Some(code)].into();
                drop(world);
                computer.press(&way, [0, 0, 4, usage, 0, 0, 0, 0]);
                computer.press(&way, down);
                computer.wait(100);
                assert_eq!(computer.keys(), [(usage, true), (usage, false)]);
            }
            assert_eq!(resets(&computer), 1, "{way:?}, {code}");
            // Three are too many. The driver begins anew, and says nothing.
            let mut world = computer.world.get();
            world.paper.device(&way).unwrap().errors = [Some(code); 3].into();
            drop(world);
            computer.press(&way, [0, 0, 4, 5, 0, 0, 0, 0]);
            computer.wait(500);
            assert_eq!(computer.keys(), [(4, false)]);
            assert_eq!(resets(&computer), 2);
            computer.try_keyboard(&way);
            let log = computer.log();
            assert!(
                log.iter()
                    .all(|line| line.ends_with("a keyboard, 046d:c31c")),
                "{log:?}"
            );
        }
    }
}

#[test]
fn reports_can_be_too_long_or_too_short() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[5], Device::keyboard_with(Speed::High, 64, 64, 4));
    computer.wait(500);
    computer.report(&[5], &[1; 64]);
    computer.report(&[5], &[0, 0, 4, 0, 0, 0, 0, 0, 9]);
    computer.report(&[5], &[0; 7]);
    computer.report(&[5], &[]);
    computer.report(&[5], &[0, 0, 5, 0, 0, 0, 0, 0]);
    // Longer than it has said.
    computer.report(&[5], &[0; 65]);
    computer.report(&[5], &[0; 8]);
    computer.wait(100);
    let expected = [
        (0xe0, true),
        (4, true),
        (0xe0, false),
        (4, false),
        (5, true),
        (5, false),
    ];
    let mut keys = computer.keys();
    keys[1..3].sort_by_key(|key| key.1);
    keys[1..3].reverse();
    assert_eq!(keys, expected);
}

#[test]
fn events_can_lie() {
    let mut computer = computer();
    computer.press(&[8], [0, 0, 4, 0, 0, 0, 0, 0]);
    computer.wait(50);
    computer.keys();
    let slot = computer.world.get().paper.slot(&[8]).unwrap();
    let job = computer.world.get().paper.job(slot, 3).unwrap();
    let to = |slot: u8, index: u32| 32 << 10 | index << 16 | u32::from(slot) << 24;
    let low = job as u32;
    let events = [
        // Jobs of nobody, of another endpoint, or of another entry.
        [low, 0, 1 << 24, to(0, 3)],
        [low, 0, 1 << 24, to(slot + 1, 3)],
        [low, 0, 1 << 24, to(200, 3)],
        [low, 0, 1 << 24, to(slot, 1)],
        [low, 0, 1 << 24, to(slot, 0)],
        [low, 0, 1 << 24, to(slot, 31)],
        [low + 16, 0, 1 << 24, to(slot, 3)],
        [low - 16, 0, 1 << 24, to(slot, 3)],
        [low, 1, 1 << 24, to(slot, 3)],
        [low, 0, 1 << 24, to(slot, 3) | 1 << 2],
        [0, 0, 1 << 24, to(slot, 3)],
        // Commands that nobody has given.
        [low, 0, 1 << 24, 33 << 10],
        [low, 0, 24 << 24, 33 << 10],
        [low, 0, 25 << 24, 33 << 10],
        // Ports that do not exist, and those of USB 3.
        [0, 0, 1 << 24, 34 << 10],
        [1 << 24, 0, 1 << 24, 34 << 10],
        [255 << 24, 0, 1 << 24, 34 << 10],
        [5 << 24, 0, 1 << 24, 34 << 10],
        // Others, and those of a maker.
        [0, 0, 21 << 24, 37 << 10],
        [0, 0, 1 << 24, 0],
        [u32::MAX; 4],
        [u32::MAX, 0, 0, 48 << 10],
    ];
    for event in events {
        computer.world.get().paper.post(event);
        computer.wait(5);
        assert_eq!(
            (computer.end, computer.keys()),
            (None, vec![]),
            "{event:x?}"
        );
    }
    computer.press(&[8], [0; 8]);
    computer.wait(50);
    assert_eq!(computer.keys(), [(4, false)]);
}

#[test]
fn a_late_event_of_an_old_device_means_nothing() {
    let mut computer = computer();
    let slot = computer.world.get().paper.slot(&[8]).unwrap();
    let job = computer.world.get().paper.job(slot, 3).unwrap();
    computer.pull(&[8]);
    computer.wait(100);
    computer.plug(&[8], Device::keyboard());
    computer.wait(500);
    // The new one has the same slot, and the same endpoint.
    assert_eq!(computer.world.get().paper.slot(&[8]), Some(slot));
    assert_ne!(computer.world.get().paper.job(slot, 3), Some(job));
    let control = 32 << 10 | 3 << 16 | u32::from(slot) << 24;
    computer.world.get().paper.commands_done.clear();
    for code in [1, 4, 13] {
        let event = [job as u32, (job >> 32) as u32, code << 24, control];
        computer.world.get().paper.post(event);
        computer.wait(50);
    }
    assert_eq!(computer.keys(), []);
    assert_eq!(computer.world.get().paper.commands_done, []);
    computer.try_keyboard(&[8]);
    assert_eq!(computer.world.get().paper.device(&[8]).unwrap().resets, 1);
}

/// "The endpoint for reports is cleared on both sides", in the order of "Clearing an endpoint" in
/// `docs/spec/usb-devices.md`. Afterwards, both sides count alike, so no report is lost.
#[test]
fn both_sides_count_from_0_on_after_an_error() {
    /// `ClearFeature`.
    const CLEAR: u32 = REQUEST + 1;
    let cases = [
        (false, vec![CLEAR, RESET_ENDPOINT, MOVE_ENDPOINT]),
        // The controller must stop the endpoint before it can drop it.
        (
            true,
            vec![CLEAR, RESET_ENDPOINT, STOP_ENDPOINT, ADD_ENDPOINT],
        ),
    ];
    for (has_soft_errors, steps) in cases {
        let mut computer = computer();
        computer.world.get().paper.has_soft_errors = has_soft_errors;
        computer.plug(&[5], Device::keyboard());
        computer.wait(500);
        for _ in 0..3 {
            computer.try_keyboard(&[5]);
            let mut world = computer.world.get();
            world.paper.steps.clear();
            let device = world.paper.device(&[5]).unwrap();
            device.errors.push_back(Some(4));
            drop(world);
            computer.try_keyboard(&[5]);
            assert_eq!(computer.world.get().paper.steps, steps);
        }
    }
}
