//! What the driver does while the server for devices is missing, or when it ends.

use protocol::usb_devices::{ARRIVED, DONE, Ending, GONE, NEXT, Task};

use crate::bus::{Device, MS, Speed};
use crate::controller::Shape;
use crate::devices::{type_for, with_keyboard};
use crate::offers::{SPEEDS, check_stick, port_for, with_stick};
use crate::orders::{stick, task};
use crate::server::{Crash, News};
use crate::stick::{Store, Upset, Way, command, pattern};
use crate::world::Computer;

fn arrivals(news: &[News]) -> Vec<u16> {
    let arrivals = news.iter().filter_map(|news| match news {
        News::Arrived { ids, .. } => Some(ids.1),
        _ => None,
    });
    arrivals.collect()
}

fn resets(computer: &Computer, port: u8) -> usize {
    computer.get().controller.bus.device(&[port]).resets
}

/// "`usb` keeps the devices ready. It […] tries to connect again every second as long as it has such
/// a device."
#[test]
fn a_server_that_is_missing() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_keyboard();
        computer.get().server.end();
        computer.plug(&[port], Device::stick(speed, 7));
        type_for(&mut computer, 20_000);
        let attempts = std::mem::take(&mut computer.get().server.attempts);
        // "A pause always has its full time, and never more than twice that."
        assert!(attempts.len() >= 9, "{attempts:?}");
        for pair in attempts.windows(2) {
            let time = (pair[1] - pair[0]) / MS;
            assert!((999..=2_010).contains(&time), "{time} ms");
        }
        assert_eq!(resets(&computer, port), 1, "it stays ready");
        computer.get().server.start();
        computer.run(2_100);
        assert_eq!(arrivals(&computer.news()), [7]);
        check_stick(&mut computer, &[port], 7);

        // Nobody looks for a server without a stick.
        computer.get().server.end();
        computer.run(3_000);
        computer.pull(&[port]);
        computer.run(2_500);
        computer.get().server.attempts.clear();
        computer.run(10_000);
        assert_eq!(computer.get().server.attempts, []);
        assert_eq!(computer.get().controller.used_slots(), 1);
    }
}

/// The server ends at each operation, before or after it has answered. "So before `usb` calls
/// `arrived` for a device again, it gives up the order in progress, resets the port of the device,
/// and gets it ready like a new one, under a new number."
#[test]
fn a_server_that_ends_at_each_step() {
    for speed in SPEEDS {
        for operation in [ARRIVED, NEXT, DONE, GONE] {
            for skip in 0..5 {
                for has_answered in [false, true] {
                    let port = port_for(speed);
                    let mut computer = with_keyboard();
                    computer.plug_stick(&[2], Device::stick(Speed::High, 9));
                    let before = resets(&computer, 2);
                    let skip = if operation == ARRIVED { 0 } else { skip };
                    computer.get().server.crashes = vec![Crash {
                        operation,
                        skip,
                        has_answered,
                    }];
                    let bytes = pattern(1, 2_000);
                    for _ in 0..4 {
                        let mut world = computer.get();
                        world.server.order(9, task(Way::Send, 2_000), &bytes, 1_000);
                    }
                    computer.plug(&[port], Device::stick(speed, 7));
                    computer.run(700);
                    if operation == GONE {
                        computer.pull(&[port]);
                        computer.run(300);
                    }
                    let name = format!("{operation}, {skip}, {has_answered}, {speed:?}");
                    let has_ended = !computer.get().server.is_there;
                    if has_ended {
                        computer.get().server.drop_plans();
                        computer.run(300);
                        computer.get().server.start();
                    }
                    computer.run(4_000);
                    if operation != GONE {
                        assert_eq!(computer.get().server.models(), [7, 9], "{name}");
                        computer.get().server.drop_plans();
                        computer.run(100);
                        check_stick(&mut computer, &[port], 7);
                    } else {
                        assert_eq!(computer.get().server.models(), [9], "{name}");
                    }
                    check_stick(&mut computer, &[2], 9);
                    let after = resets(&computer, 2);
                    assert_eq!(after > before, has_ended, "{name}: {before}, {after}");
                    computer.check_keyboard(&[1]);
                }
            }
        }
    }
}

/// The server ends at any moment of a transfer. The new one gives an order at once, and gets its
/// bytes and no others.
#[test]
fn a_server_that_ends_during_an_order() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for (hangs, pause) in [(false, 0), (true, 0), (false, 400), (true, 1_500)] {
                for time in [50, 170, 300, 700, 1_300, 2_100, 40_000] {
                    let (mut computer, port) = with_stick(speed);
                    let bytes = pattern(1, 40_000);
                    {
                        let mut world = computer.get();
                        let stick = stick(&mut world, &[port]);
                        stick.give(&bytes, false);
                        if hangs {
                            stick.upset(way, 9, Upset::Hang);
                        }
                    }
                    let data = if way == Way::Send { &bytes[..] } else { &[] };
                    computer
                        .get()
                        .server
                        .order(7, task(way, 40_000), data, 20_000);
                    let now = computer.get().now;
                    computer.get().at(now + time, |world| world.server.end());
                    computer.get().at(now + time + pause * MS, |world| {
                        world.server.start();
                    });
                    computer.run(100 + pause);
                    computer.wait_for(7);
                    assert_eq!(resets(&computer, port), 2);
                    stick(&mut computer.get(), &[port]).calm();
                    check_stick(&mut computer, &[port], 7);
                }
            }
        }
    }
}

/// "Otherwise a device that still waits for the data of a write would take the next command for this
/// data, and store it." This stick would.
#[test]
fn a_stick_that_waits_for_data() {
    for speed in SPEEDS {
        // Before the data, in the middle of it, and after half of it.
        for step in 0..3 {
            let (mut computer, port) = with_stick(speed);
            stick(&mut computer.get(), &[port]).store = Some(Store::new(64));
            // It is to write 8 blocks, from the block 2 on.
            let done = computer.send(7, &command(0x2a, 2, 8));
            assert_eq!(done.ending, Ending::Worked);
            let half = vec![0; 2_048];
            if step > 0 {
                if step == 1 {
                    stick(&mut computer.get(), &[port]).upset(Way::Send, 1, Upset::Hang);
                }
                let mut world = computer.get();
                world.server.order(7, task(Way::Send, 2_048), &half, 9_000);
            }
            computer.run(50);
            computer.get().server.end();
            computer.run(200);
            computer.get().server.start();
            computer.run(20);
            computer.wait_for(7);
            // The new server asks what it is: a command of 31 bytes, and one that reads.
            stick(&mut computer.get(), &[port]).calm();
            let done = computer.send(7, &command(0x28, 0, 16));
            assert_eq!(done.ending, Ending::Worked);
            let done = computer.receive(7, 16 * 512);
            assert_eq!(done.ending, Ending::Worked);
            assert!(
                done.data == vec![0; 16 * 512],
                "step {step} at {speed:?}: the command was stored as data"
            );
            let status = computer.receive(7, 13);
            assert_eq!((status.ending, status.bytes), (Ending::Worked, 13));
            let mut world = computer.get();
            let stick = stick(&mut world, &[port]);
            let store = stick.store.as_ref().unwrap();
            assert_eq!(store.commands, [0x2a, 0x28], "step {step}");
        }
    }
}

/// "If the server ends twice while it has the same device, `usb` ignores this device until somebody
/// pulls it out, and the log says so. […] Other devices should still work."
#[test]
fn a_device_that_makes_the_server_crash() {
    for speed in SPEEDS {
        for operation in [ARRIVED, NEXT, DONE] {
            for has_answered in [false, true] {
                let name = format!("{operation}, {has_answered}, {speed:?}");
                let port = port_for(speed);
                let mut computer = with_keyboard();
                computer.plug(&[port], Device::stick(speed, 7));
                for round in 0..2 {
                    computer.get().server.crashes = vec![Crash {
                        operation,
                        skip: 0,
                        has_answered,
                    }];
                    let bytes = pattern(round, 31);
                    let send = task(Way::Send, 31);
                    computer.get().server.order(7, send, &bytes, 1_000);
                    type_for(&mut computer, 2_500);
                    let world = &mut *computer.get();
                    assert!(!world.server.is_there, "{name}, round {round}");
                    world.server.drop_plans();
                    world.server.start();
                }
                computer.news();
                let lines = computer.lines();
                computer.run(10_000);
                assert_eq!(arrivals(&computer.news()), [], "{name}");
                assert_eq!(computer.get().controller.used_slots(), 1, "{name}");
                let start = format!("port {port}: ");
                let says = |line: &&String| {
                    line.contains(&start) && !line.contains("a stick,") && !line.contains("gone")
                };
                let others = computer.lines();
                let count = lines.iter().chain(&others).filter(says).count();
                assert_eq!(count, 1, "{name}: the log says so: {lines:?}, {others:?}");

                // Another one works, and so does this one after somebody has pulled it out.
                computer.plug_stick(&[2], Device::stick(Speed::High, 9));
                check_stick(&mut computer, &[2], 9);
                computer.pull(&[port]);
                computer.run(500);
                computer.plug_stick(&[port], Device::stick(speed, 7));
                check_stick(&mut computer, &[port], 7);
            }
        }
    }
}

/// Only ends while the server has the device count, and only for this device.
#[test]
fn servers_that_end_once_for_each_device() {
    let mut computer = with_keyboard();
    let restart = |computer: &mut Computer| {
        computer.get().server.end();
        computer.run(100);
        computer.get().server.start();
        computer.run(50);
    };
    for round in 0..5 {
        computer.plug_stick(&[3], Device::stick(Speed::High, 7));
        restart(&mut computer);
        computer.wait_for(7);
        // Then somebody pulls it out and plugs it in again.
        computer.pull(&[3]);
        computer.run(300);
        // Without a stick, the server can end as often as it wants.
        restart(&mut computer);
        restart(&mut computer);
        computer.run(1_000 + round);
    }
    computer.plug_stick(&[3], Device::stick(Speed::High, 7));
    // The server ends for the second time for the first one, and for the first time for the other.
    restart(&mut computer);
    computer.wait_for(7);
    computer.plug_stick(&[2], Device::stick(Speed::High, 9));
    computer.run(60_000);
    restart(&mut computer);
    computer.wait_for(9);
    computer.run(5_000);
    assert_eq!(computer.get().server.models(), [9]);
    check_stick(&mut computer, &[2], 9);
}

/// A server that ends while nobody asks it anything. The driver hears of it all the same: "It asks to
/// be told when the server ends".
#[test]
fn a_server_that_ends_in_silence() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        computer.run(20_000);
        computer.get().server.attempts.clear();
        computer.get().server.end();
        computer.get().server.start();
        computer.run(4_000);
        assert_eq!(computer.get().server.attempts.len(), 1);
        assert_eq!(arrivals(&computer.news()), [7]);
        check_stick(&mut computer, &[port], 7);
        let done = computer.order(7, Task::Reset, &[], 1_000);
        assert_eq!(done.ending, Ending::Worked);
        check_stick(&mut computer, &[port], 7);
    }
}

/// "Only when the port is off, or the device is gone, does `usb` let the controller forget a device
/// that has an address." The bus of the test notices it if two devices have the same one.
#[test]
fn an_address_is_free_only_when_its_device_is_silent() {
    for lag in [0, 3, 25] {
        for time in 100..300 {
            let mut computer = Computer::new(Shape::default());
            computer.start().unwrap();
            computer.plug(&[1], Device::hub(Speed::High, 3));
            computer.run(2_000);
            computer.plug_stick(&[1, 2], Device::stick(Speed::Full, 7));
            computer.get().lag = lag * MS;
            // While this one gets ready, the server ends, so the first one loses its place. The hub
            // is busy with another device, and does not switch the port off at once.
            computer.plug(&[2], Device::stick(Speed::Full, 8));
            computer.run(time);
            computer.plug(&[1, 1], Device::keyboard());
            computer.get().server.end();
            computer.get().server.start();
            computer.run(10_000);
            computer.get().lag = 0;
            check_stick(&mut computer, &[1, 2], 7);
            check_stick(&mut computer, &[2], 8);
            computer.check_keyboard(&[1, 1]);
        }
    }
}
