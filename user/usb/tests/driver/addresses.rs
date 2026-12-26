//! "Only when the port is off, or the device is gone, does `usb` let the controller forget a device
//! that has an address." (`docs/spec/usb.md`). The paper checks that at each such command. These
//! tests check that nothing waits for ever because of it.

use crate::bus::{Device, Speed, Trick};
use crate::paper::{Build, CommandTrick, LEAVE_SLOT, SET_ADDRESS, STOP_ENDPOINT, TAKE_SLOT};
use crate::world::Computer;

/// A computer with a keyboard at port 8, and a fast hub at port 5 with a hub at its port 3. Both
/// hubs have a stick at port 2.
fn computer(build: Build) -> Computer {
    let mut computer = Computer::with(build, |world| world.server.start());
    computer.plug(&[8], Device::keyboard());
    computer.plug(&[5], Device::hub(Speed::High, 4));
    computer.plug(&[5, 3], Device::hub(Speed::High, 4));
    computer.plug(&[5, 2], Device::stick_with(Speed::Full, [1, 2], 0));
    computer.plug(&[5, 3, 2], Device::stick_with(Speed::Full, [1, 2], 0));
    computer.wait(3_000);
    assert_eq!(computer.world.get().server.known.len(), 2);
    assert_eq!(computer.world.get().paper.count_slots(), 5);
    computer.log();
    computer
}

/// Lets the server end, and another one starts. So all sticks lose their places, but are still
/// there.
fn lose_server(computer: &mut Computer) {
    let mut world = computer.world.get();
    world.server.end();
    world.server.start();
}

/// Checks that everything works in the end.
#[track_caller]
fn check(computer: &mut Computer, sticks: usize, slots: usize, context: &str) {
    assert_eq!(computer.end, None, "{context}");
    let known = computer.world.get().server.known.len();
    let log = computer.log();
    assert_eq!(known, sticks, "{context}: {log:?}");
    let count = computer.world.get().paper.count_slots();
    assert_eq!(count, slots, "{context}: {log:?}");
    assert!(
        log.iter().all(|line| !line.contains("there are 16")),
        "{context}: {log:?}"
    );
    computer.try_keyboard(&[8]);
}

/// The hub in between fails once or always at each of the next requests, or says nothing.
#[test]
fn a_hub_can_fail_while_a_place_waits() {
    for hub in [&[5][..], &[5, 3]] {
        for trick in [Trick::Stall, Trick::Error(4), Trick::Never] {
            for after in 0..8 {
                for count in [1, 3] {
                    let context = format!("{hub:?} {trick:?} {after} {count}");
                    let mut computer = computer(Build::default());
                    // Another device is in the middle of its attempt, and would get the address.
                    computer.plug(&[6], Device::stick());
                    computer.wait(145);
                    {
                        let mut world = computer.world.get();
                        let device = world.paper.device(hub).unwrap();
                        for number in 0..count {
                            let number = device.asked + after + number;
                            device.tricks.insert(number, trick.clone());
                        }
                    }
                    lose_server(&mut computer);
                    computer.wait(12_000);
                    check(&mut computer, 3, 6, &context);
                }
            }
        }
    }
}

/// A hub that never answers again is ignored in the end, with all that is behind it.
#[test]
fn a_hub_can_be_silent_for_ever() {
    for (hub, slots) in [(&[5][..], 2), (&[5, 3], 4)] {
        for trick in [Trick::Stall, Trick::Never] {
            let mut computer = computer(Build::default());
            computer.plug(&[6], Device::stick());
            computer.wait(145);
            computer.world.get().paper.device(hub).unwrap().always = Some(trick);
            lose_server(&mut computer);
            computer.wait(40_000);
            check(&mut computer, slots / 2, slots, &format!("{hub:?}"));
        }
    }
}

/// A hub, or the stick itself, is pulled out or exchanged while the place waits for the port.
#[test]
fn a_device_can_go_while_its_place_waits() {
    let new = |way: &[u8]| match way {
        [5] | [5, 3] => Device::hub(Speed::High, 4),
        _ => Device::stick_with(Speed::Full, [1, 2], 0),
    };
    for (way, sticks, slots) in [
        (&[5][..], 1, 2),
        (&[5, 3], 2, 4),
        (&[5, 2], 2, 5),
        (&[5, 3, 2], 2, 5),
    ] {
        for time in (0..6_000)
            .step_by(233)
            .chain((6_000..160_000).step_by(9_001))
        {
            for is_exchanged in [false, true] {
                let context = format!("{way:?} {time} {is_exchanged}");
                let mut computer = computer(Build::default());
                computer.plug(&[6], Device::stick());
                computer.wait(145);
                lose_server(&mut computer);
                let place = way.to_vec();
                let device = is_exchanged.then(|| new(way));
                computer.world.get().after(time, move |world| {
                    assert!(world.paper.plug(&place, None).is_some());
                    if device.is_some() {
                        world.paper.plug(&place, device);
                    }
                });
                computer.wait(4_000);
                let is_stick = is_exchanged && matches!(way, [5, 2] | [5, 3, 2]);
                let sticks = sticks + usize::from(is_stick);
                let slots = slots + usize::from(is_exchanged);
                check(&mut computer, sticks, slots, &context);
            }
        }
    }
}

/// 16 sticks lose their places at once, and the controller has room for hardly more. Nobody is
/// ignored, and every one gets its turn.
#[test]
fn a_full_computer_gets_all_devices_back() {
    for slots in [16, 17, 64] {
        for trick in [None, Some(Trick::Never)] {
            let build = Build {
                slots,
                ..Build::default()
            };
            let mut computer = Computer::with(build, |world| world.server.start());
            computer.plug(&[8], Device::keyboard());
            for hub in [5, 6] {
                computer.plug(&[hub], Device::hub(Speed::High, 7));
            }
            computer.wait(1_000);
            for port in 1..=7 {
                computer.plug(&[5, port], Device::stick());
                if port < 7 {
                    computer.plug(&[6, port], Device::stick());
                }
            }
            computer.wait(6_000);
            check(&mut computer, 13, 16, "before");
            if let Some(trick) = trick {
                let mut world = computer.world.get();
                let hub = world.paper.device(&[5]).unwrap();
                hub.tricks.insert(hub.asked + 1, trick);
            }
            lose_server(&mut computer);
            computer.wait(12_000);
            check(&mut computer, 13, 16, "after");
            // Nobody has lost an attempt, because the driver waits until there is room.
            let done = &computer.world.get().paper.commands_done;
            assert!(
                !done
                    .iter()
                    .any(|(kind, _, code)| (*kind, *code) == (TAKE_SLOT, 9))
            );
        }
    }
}

/// While the place waits, its endpoint does not stop, or a command must be given up.
#[test]
fn a_command_can_fail_while_a_place_waits() {
    let tricks = [
        (STOP_ENDPOINT, CommandTrick::Code(5)),
        (STOP_ENDPOINT, CommandTrick::Hangs),
        (STOP_ENDPOINT, CommandTrick::HangsAndWorks),
        (LEAVE_SLOT, CommandTrick::Hangs),
        (LEAVE_SLOT, CommandTrick::HangsAndWorks),
        (SET_ADDRESS, CommandTrick::Hangs),
        (SET_ADDRESS, CommandTrick::HangsAndWorks),
        (SET_ADDRESS, CommandTrick::WorksWithCode(4)),
    ];
    for (kind, trick) in tricks {
        for time in [100, 145, 170, 300] {
            let context = format!("{kind} {trick:?} {time}");
            let mut computer = computer(Build::default());
            // This stick is in the middle of a transfer.
            computer.stick(&[5, 2], |stick| {
                stick.faults[0].push_back((0, Trick::Never));
                stick.replies.push_back(vec![7; 9_000]);
            });
            {
                let mut world = computer.world.get();
                let (device, ..) = world.server.known[0];
                let task = protocol::usb_devices::Task::Receive { bytes: 9_000 };
                world.server.give(device, task, 5_000, &[]);
            }
            computer.wait(100);
            computer.plug(&[6], Device::stick());
            computer.wait(time);
            computer.world.get().paper.command_tricks = vec![(kind, 0, trick)];
            lose_server(&mut computer);
            computer.wait(12_000);
            check(&mut computer, 3, 6, &context);
        }
    }
}

/// The device takes its address, but the controller does not hear that, or it gives the command up.
/// So the driver cannot know whether the device has it, and switches the port off first.
#[test]
fn an_address_can_be_there_although_the_command_has_failed() {
    for way in [&[7][..], &[5, 1], &[5, 3, 1]] {
        for speed in [Speed::Full, Speed::High] {
            for is_lost in [false, true] {
                let mut computer = computer(Build::default());
                let mut device = Device::stick_with(speed, [1, 2], 0);
                if is_lost {
                    device.tricks.insert(0, Trick::Lost);
                } else {
                    let trick = (SET_ADDRESS, 0, CommandTrick::WorksWithCode(4));
                    computer.world.get().paper.command_tricks = vec![trick];
                }
                computer.plug(way, device);
                computer.plug(&[6], Device::stick());
                computer.wait(4_000);
                check(&mut computer, 4, 7, &format!("{way:?} {speed:?} {is_lost}"));
            }
        }
    }
}

/// "There may be a delay in disabling … a port" (section 5.4.8), and no event tells its end. The
/// second stick can be pulled out in the middle of that.
#[test]
fn a_port_of_the_controller_can_need_time_to_go_off() {
    for off_time in [0, 700, 15_000, 400_000] {
        for time in [0, 50, 145, 200, 1_000] {
            for is_pulled in [false, true] {
                let context = format!("{off_time} {time} {is_pulled}");
                let build = Build {
                    off_time,
                    ..Build::default()
                };
                let mut computer = computer(build);
                computer.plug(&[7], Device::stick());
                computer.wait(3_000);
                computer.plug(&[6], Device::stick());
                computer.wait(time);
                lose_server(&mut computer);
                if is_pulled {
                    computer.wait(1);
                    computer.pull(&[7]);
                }
                computer.wait(8_000);
                let gone = usize::from(is_pulled);
                check(&mut computer, 4 - gone, 7 - gone, &context);
            }
        }
    }
}

/// The driver looks soon whether the port is off, and not only when something else happens.
#[test]
fn a_slow_port_holds_up_nobody_for_long() {
    let build = Build {
        off_time: 15_000,
        ..Build::default()
    };
    let mut computer = Computer::new(build);
    computer.plug(&[7], Device::printer());
    computer.plug(&[8], Device::keyboard());
    computer.wait(600);
    computer.try_keyboard(&[8]);
}

/// A port that never goes off holds up the others for 1 second, and not for ever. The paper does not
/// look at addresses then, because nobody can help it.
#[test]
fn a_port_of_the_controller_can_stay_on() {
    let build = Build {
        off_time: 1_000_000_000,
        ..Build::default()
    };
    let mut computer = Computer::new(build);
    computer.plug(&[7], Device::printer());
    computer.plug(&[8], Device::keyboard());
    computer.world.get().paper.has_lying_hub = true;
    computer.wait(1_100);
    computer.world.get().keys.clear();
    computer.wait(1_500);
    computer.try_keyboard(&[8]);
}

/// The controller has no room, and does not forget a device at once. The next one waits for that, and
/// does not lose its attempt.
#[test]
fn a_device_waits_until_a_full_controller_has_room() {
    for trick in [CommandTrick::Hangs, CommandTrick::HangsAndWorks] {
        for count in 1..3 {
            let build = Build {
                slots: 3,
                ..Build::default()
            };
            let mut computer = Computer::with(build, |world| world.server.start());
            computer.plug(&[8], Device::keyboard());
            computer.plug(&[7], Device::stick());
            computer.plug(&[6], Device::stick());
            computer.wait(3_000);
            check(&mut computer, 2, 3, "before");
            computer.world.get().paper.command_tricks = vec![(LEAVE_SLOT, 0, trick); count];
            computer.plug(&[5], Device::stick());
            computer.pull(&[6]);
            computer.wait(12_000);
            let log = computer.log();
            let done = computer.world.get().paper.commands_done.clone();
            assert!(
                !done
                    .iter()
                    .any(|(kind, _, code)| (*kind, *code) == (TAKE_SLOT, 9)),
                "{trick:?} {count}: {log:?}"
            );
            check(&mut computer, 2, 3, "after");
        }
    }
}
