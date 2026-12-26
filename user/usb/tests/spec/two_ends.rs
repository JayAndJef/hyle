//! What the driver does if one of the two servers for devices is not there, ends, says nothing, or
//! breaks the rules of the page.

use std::num::NonZeroU64;

use protocol::Error;
use protocol::usb_devices::{ARRIVED, DONE, Ending, GONE, LOOKED, NEXT, Order, Task};
use usb::Service::{self, Devices, Disks};

use crate::bus::{Device, MS, Speed};
use crate::controller::{CONFIGURE, RESET_ENDPOINT, SET_DEQUEUE, STOP_ENDPOINT, Shape, Wrong};
use crate::devices::type_for;
use crate::offers::{SPEEDS, port_for};
use crate::orders::{stick, task};
use crate::server::{Crash, Lie, News};
use crate::stick::{Store, Upset, Way, command, pattern};
use crate::two_offers::{check_at, give, news_of, offers, resets, with_both};
use crate::world::Computer;

/// How often the log says that the server has ended twice with the device at this port.
fn ignored(computer: &Computer, port: u8) -> usize {
    let line =
        format!("WARN usb/1: port {port}: ignored, the server for sticks has ended twice with it");
    computer
        .lines()
        .iter()
        .filter(|other| **other == line)
        .count()
}

/// How often a stick that was there before the start was reset by itself: at USB 3, the training
/// before the controller was reset counts too.
fn trained(speed: Speed) -> usize {
    usize::from(matches!(speed, Speed::Super(_)))
}

/// Lets `usb-devices` end, and another one start.
fn restart(computer: &mut Computer) {
    computer.get().server.end();
    computer.run(100);
    computer.get().server.start();
    computer.run(3_000);
}

/// "If `usb-disks` is not there […], `usb` does not ask for it again, and offers its devices to
/// `usb-devices` from then on." The server on paper stops the test at a second question.
#[test]
fn a_first_server_that_is_never_there() {
    for refuses in [None, Some(Error::LimitReached), Some(Error::NotAllowed)] {
        for speed in SPEEDS {
            let port = port_for(speed);
            let mut computer = Computer::new(Shape::default());
            {
                let mut world = computer.get();
                world.settings.disks = true;
                if refuses.is_some() {
                    world.disks.start();
                    world.disks.refuses = refuses;
                }
            }
            computer.plug(&[1], Device::keyboard());
            computer.plug(&[port], Device::stick(speed, 7));
            computer.start().unwrap();
            computer.service = Devices;
            computer.wait_for(7);
            assert_eq!(
                resets(&computer, &[port]),
                1 + trained(speed),
                "nobody had it before"
            );
            check_at(&mut computer, Devices, &[port], 7);
            // One that comes later is too late.
            {
                let mut world = computer.get();
                world.disks.refuses = None;
                if !world.disks.is_there {
                    world.disks.start();
                }
            }
            computer.run(1_000);
            type_for(&mut computer, 5_000);
            computer.plug_stick(&[2], Device::stick(Speed::High, 9));
            check_at(&mut computer, Devices, &[2], 9);
            computer.run(30_000);
            assert_eq!(computer.get().disks.attempts.len(), 1);
            assert_eq!(computer.get().disks.news, []);
        }
    }
}

/// None of the two is there. "`usb` keeps the devices ready. It […] tries to connect again every
/// second", but only to `usb-devices`.
#[test]
fn no_server_at_all() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = Computer::new(Shape::default());
        computer.get().settings.disks = true;
        computer.get().server.end();
        computer.plug(&[1], Device::keyboard());
        computer.plug(&[port], Device::stick(speed, 7));
        computer.start().unwrap();
        computer.run(1_500);
        type_for(&mut computer, 10_000);
        assert_eq!(computer.get().disks.attempts.len(), 1);
        let attempts = computer.get().server.attempts.len();
        assert!((5..=12).contains(&attempts), "{attempts} times");
        computer.get().server.start();
        computer.service = Devices;
        computer.wait_for(7);
        assert_eq!(
            resets(&computer, &[port]),
            1 + trained(speed),
            "nobody had it before"
        );
        check_at(&mut computer, Devices, &[port], 7);
    }
}

/// `usb-disks` ends at each operation, before or after it has answered. All its devices go to the
/// other server, after a reset and under new numbers. That one has a transfer meanwhile, and gets
/// all bytes of it.
#[test]
fn the_first_one_ends_at_each_step() {
    for speed in SPEEDS {
        for operation in [ARRIVED, NEXT, DONE, GONE] {
            for skip in 0..5 {
                for has_answered in [false, true] {
                    let name = format!("{operation}, {skip}, {has_answered}, {speed:?}");
                    let port = port_for(speed);
                    let mut computer = with_both();
                    give(&mut computer, Disks, 2, Speed::High, 9);
                    give(&mut computer, Devices, 4, Speed::High, 11);
                    let bytes = pattern(1, 2_000);
                    let long = pattern(2, 60_000);
                    {
                        let world = &mut *computer.get();
                        world.disks.crashes = vec![Crash {
                            operation,
                            skip: if operation == ARRIVED { 0 } else { skip },
                            has_answered,
                        }];
                        for _ in 0..4 {
                            let send = task(Way::Send, 2_000);
                            world.disks.order(9, send, &bytes, 1_000);
                        }
                        let slow = stick(world, &[4]);
                        slow.pause = 900 * MS * 512 / 60_000;
                        slow.take();
                        let send = task(Way::Send, 60_000);
                        world.server.order(11, send, &long, 5_000);
                    }
                    computer.plug(&[port], Device::stick(speed, 7));
                    computer.run(700);
                    if operation == GONE {
                        computer.pull(&[port]);
                        computer.run(300);
                    }
                    let has_ended = !computer.get().disks.is_there;
                    assert!(has_ended || skip > 0, "{name}");
                    if has_ended {
                        // The driver must not ask that one.
                        computer.get().disks.start();
                    }
                    type_for(&mut computer, 2_000);
                    assert!(stick(&mut computer.get(), &[4]).take() == long, "{name}");
                    assert_eq!(resets(&computer, &[4]), 1, "{name}");
                    let (home, count) = if has_ended { (Devices, 2) } else { (Disks, 1) };
                    computer.get().disks.drop_plans();
                    check_at(&mut computer, home, &[2], 9);
                    assert_eq!(resets(&computer, &[2]), count, "{name}");
                    if operation != GONE {
                        check_at(&mut computer, home, &[port], 7);
                    } else {
                        let models = computer.get().server.models();
                        assert!(!models.contains(&7), "{name}");
                    }
                    check_at(&mut computer, Devices, &[4], 11);
                    computer.check_keyboard(&[1]);
                }
            }
        }
    }
}

/// `usb-disks` ends at any moment of a transfer, or in silence. The other server gives an order for
/// the stick at once, and gets its own bytes.
#[test]
fn the_first_one_ends_during_an_order() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for hangs in [false, true] {
                for time in [0, 50, 170, 300, 700, 1_300, 2_100, 40_000] {
                    let name = format!("{speed:?}, {way:?}, {hangs}, after {time}");
                    let port = port_for(speed);
                    let mut computer = with_both();
                    give(&mut computer, Disks, port, speed, 7);
                    let old = pattern(1, 40_000);
                    let new = pattern(2, 700);
                    {
                        let world = &mut *computer.get();
                        let stick = stick(world, &[port]);
                        if way == Way::Receive {
                            stick.give(&old, false);
                        }
                        if hangs {
                            stick.upset(way, 9, Upset::Hang);
                        }
                        let data = if way == Way::Send { &old[..] } else { &[] };
                        world.disks.order(7, task(way, 40_000), data, 20_000);
                        // It waits for the stick.
                        world.server.order(7, task(Way::Send, 700), &new, 1_000);
                        let now = world.now;
                        world.at(now + time, move |world| {
                            world.disks.end();
                            // Only the first transfer was to go wrong.
                            crate::orders::stick(world, &[port]).calm();
                        });
                    }
                    type_for(&mut computer, 1_500);
                    assert_eq!(resets(&computer, &[port]), 2, "{name}");
                    computer.service = Devices;
                    let done = computer.finish_order(1_000);
                    assert_eq!((done.ending, done.bytes), (Ending::Worked, 700), "{name}");
                    let taken = stick(&mut computer.get(), &[port]).take();
                    assert!(taken.ends_with(&new), "{name}");
                    stick(&mut computer.get(), &[port]).calm();
                    check_at(&mut computer, Devices, &[port], 7);
                }
            }
        }
    }
}

/// "The old server can have ended in the middle of a command", or have passed the stick on there. This
/// stick would store the next command as data. It must not.
#[test]
fn a_stick_that_still_waits_for_data() {
    for speed in SPEEDS {
        for ends in [false, true] {
            // Before the data, in the middle of it, and after half of it.
            for step in 0..3 {
                let name = format!("{speed:?}, {ends}, step {step}");
                let port = port_for(speed);
                let mut computer = with_both();
                give(&mut computer, Disks, port, speed, 7);
                stick(&mut computer.get(), &[port]).store = Some(Store::new(64));
                // It is to write 8 blocks, from the block 2 on.
                let done = computer.send(7, &command(0x2a, 2, 8));
                assert_eq!(done.ending, Ending::Worked);
                if step == 1 {
                    stick(&mut computer.get(), &[port]).upset(Way::Send, 1, Upset::Hang);
                }
                if step > 0 {
                    let limit = if ends { 9_000 } else { 300 };
                    let mut world = computer.get();
                    let send = task(Way::Send, 2_048);
                    world.disks.order(7, send, &[0; 2_048], limit);
                }
                computer.run(50);
                assert!(stick(&mut computer.get(), &[port]).is_waiting(), "{name}");
                if ends {
                    computer.get().disks.end();
                } else {
                    computer.get().disks.order(7, Task::PassOn, &[], 1_000);
                }
                // The new server asks at once, as soon as it has the stick.
                {
                    let mut world = computer.get();
                    let read = command(0x28, 0, 16);
                    world.server.order(7, task(Way::Send, 31), &read, 1_000);
                    let receive = task(Way::Receive, 16 * 512);
                    world.server.order(7, receive, &[], 1_000);
                    world.server.order(7, task(Way::Receive, 13), &[], 1_000);
                }
                type_for(&mut computer, 2_500);
                let news = news_of(&mut computer, Devices);
                let dones = news.iter().filter_map(|news| match news {
                    News::Done(done) => Some((done.ending, done.data.clone())),
                    _ => None,
                });
                let dones: Vec<_> = dones.collect();
                assert_eq!(dones.len(), 3, "{name}: {news:?}");
                assert!(
                    dones.iter().all(|(ending, _)| *ending == Ending::Worked),
                    "{name}"
                );
                assert!(dones[1].1 == [0; 16 * 512], "{name}: it was stored");
                let mut world = computer.get();
                let stick = stick(&mut world, &[port]);
                let store = stick.store.as_ref().unwrap();
                assert_eq!(store.commands, [0x2a, 0x28], "{name}");
            }
        }
    }
}

/// Only ends of `usb-devices` count: "If `usb-devices` ends twice while it has the same device,
/// […] `usb` ignores this device until somebody pulls it out, and the log says so."
#[test]
fn which_ends_count() {
    for speed in SPEEDS {
        for operation in [None, Some(ARRIVED), Some(NEXT), Some(DONE)] {
            for has_answered in [false, true] {
                let name = format!("{speed:?}, {operation:?}, {has_answered}");
                let port = port_for(speed);
                let mut computer = with_both();
                if let Some(operation) = operation {
                    let skip = 0;
                    computer.get().disks.crashes = vec![Crash {
                        operation,
                        skip,
                        has_answered,
                    }];
                }
                let send = task(Way::Send, 31);
                computer.get().disks.order(7, send, &[1; 31], 1_000);
                computer.plug(&[port], Device::stick(speed, 7));
                computer.run(1_000);
                if operation.is_none() {
                    computer.get().disks.end();
                }
                assert!(!computer.get().disks.is_there, "{name}");
                computer.service = Devices;
                computer.wait_for(7);
                // The first end of `usb-devices`, and the second one of all.
                restart(&mut computer);
                assert_eq!(computer.get().server.models(), [7], "{name}");
                assert_eq!(ignored(&computer, port), 0, "{name}");
                check_at(&mut computer, Devices, &[port], 7);
                restart(&mut computer);
                computer.run(10_000);
                assert!(computer.get().server.models().is_empty(), "{name}");
                assert_eq!(ignored(&computer, port), 1, "{name}");
                assert_eq!(computer.get().controller.used_slots(), 1, "{name}");
                computer.pull(&[port]);
                computer.run(500);
                computer.plug_stick(&[port], Device::stick(speed, 7));
                check_at(&mut computer, Devices, &[port], 7);
            }
        }
    }
}

/// Ends of `usb-devices` before a device has come to it do not count for this device.
#[test]
fn ends_before_the_second_one_has_it() {
    let mut computer = with_both();
    give(&mut computer, Disks, 3, Speed::High, 7);
    give(&mut computer, Devices, 2, Speed::High, 9);
    restart(&mut computer);
    assert_eq!(computer.get().server.models(), [9]);
    restart(&mut computer);
    assert_eq!(computer.get().server.models(), []);
    assert_eq!(ignored(&computer, 2), 1);
    check_at(&mut computer, Disks, &[3], 7);
    computer.get().disks.order(7, Task::PassOn, &[], 1_000);
    computer.service = Devices;
    computer.wait_for(7);
    restart(&mut computer);
    check_at(&mut computer, Devices, &[3], 7);
    restart(&mut computer);
    assert_eq!(ignored(&computer, 3), 1);
}

/// `usb-devices` ends and starts again, twice, while `usb-disks` works. That one notices nothing.
#[test]
fn the_second_one_ends_while_the_first_one_works() {
    for way in [Way::Send, Way::Receive] {
        for time in (0..900).step_by(90) {
            let mut computer = with_both();
            give(&mut computer, Disks, 3, Speed::High, 7);
            give(&mut computer, Devices, 2, Speed::High, 9);
            let bytes = pattern(1, 65_536);
            {
                let world = &mut *computer.get();
                for port in [2, 3] {
                    let stick = stick(world, &[port]);
                    stick.pause = 1_000 * MS / 128;
                    stick.take();
                    if way == Way::Receive {
                        stick.give(&bytes, false);
                    }
                }
                let data = if way == Way::Send { &bytes[..] } else { &[] };
                world.disks.order(7, task(way, 65_536), data, 4_000);
                world.server.order(9, task(way, 65_536), data, 4_000);
                let now = world.now;
                world.at(now + time * MS, |world| world.server.end());
                world.at(now + (time + 5) * MS, |world| world.server.start());
            }
            type_for(&mut computer, 1_300);
            computer.service = Disks;
            let done = computer.finish_order(1);
            assert_eq!((done.ending, done.bytes), (Ending::Worked, 65_536));
            if way == Way::Send {
                assert!(stick(&mut computer.get(), &[3]).take() == bytes);
            } else {
                assert!(done.data == bytes);
            }
            assert_eq!(resets(&computer, &[3]), 1);
            computer.service = Devices;
            computer.wait_for(9);
            computer.run_until(9_000, |world| world.server.is_idle());
            for port in [2, 3] {
                let world = &mut *computer.get();
                stick(world, &[port]).pause = 0;
                stick(world, &[port]).calm();
            }
            // The new server can have asked for bytes that the reset has dropped.
            let done = computer.order(9, Task::Reset, &[], 1_000);
            assert_eq!(done.ending, Ending::Worked);
            check_at(&mut computer, Devices, &[2], 9);
            check_at(&mut computer, Disks, &[3], 7);
        }
    }
}

/// Both end at the same time, or shortly one after the other, with an order in progress each.
#[test]
fn both_end() {
    for pause in [-300, -1, 0, 1, 40, 300_i64] {
        for hangs in [false, true] {
            let mut computer = with_both();
            give(&mut computer, Disks, 3, Speed::High, 7);
            give(&mut computer, Devices, 2, Speed::High, 9);
            let bytes = pattern(1, 60_000);
            {
                let world = &mut *computer.get();
                for (port, service, model) in [(3, Disks, 7), (2, Devices, 9)] {
                    if hangs {
                        stick(world, &[port]).upset(Way::Send, 3, Upset::Hang);
                    }
                    let send = task(Way::Send, 60_000);
                    world.server_of(service).order(model, send, &bytes, 5_000);
                }
                let middle = world.now + 301 * MS;
                let other = middle.saturating_add_signed(pause * 1_000);
                world.at(middle, |world| world.disks.end());
                world.at(other, |world| world.server.end());
                world.at(middle + 900 * MS, |world| world.server.start());
            }
            type_for(&mut computer, 5_000);
            assert_eq!(computer.get().server.models(), [7, 9], "{pause}, {hangs}");
            for port in [2, 3] {
                stick(&mut computer.get(), &[port]).calm();
            }
            check_at(&mut computer, Devices, &[3], 7);
            check_at(&mut computer, Devices, &[2], 9);
        }
    }
}

/// `usb-devices` is missing while it should get a stick from the first one. The stick waits for it.
#[test]
fn passing_on_to_nobody() {
    for speed in SPEEDS {
        for way in 0..3 {
            let port = port_for(speed);
            let mut computer = with_both();
            computer.get().server.end();
            if way == 0 {
                computer.get().disks.refused = vec![7];
            }
            computer.plug(&[port], Device::stick(speed, 7));
            computer.run(1_000);
            match way {
                0 => {}
                1 => computer.get().disks.order(7, Task::PassOn, &[], 1_000),
                _ => computer.get().disks.end(),
            }
            type_for(&mut computer, 5_000);
            assert_eq!(computer.get().controller.used_slots(), 2, "it is ready");
            computer.get().server.start();
            computer.service = Devices;
            computer.wait_for(7);
            check_at(&mut computer, Devices, &[port], 7);
            // The first one still gets new ones, if it runs.
            let home = if way == 2 { Devices } else { Disks };
            computer.service = home;
            computer.plug_stick(&[2], Device::stick(Speed::High, 9));
            check_at(&mut computer, home, &[2], 9);
        }
    }
}

/// A server that has a stick, and never says anything again. The page gives the driver no reason to
/// take the stick away. The other server and the keyboards go on.
#[test]
fn a_server_that_is_silent() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        let mut computer = with_both();
        give(&mut computer, service, 3, Speed::High, 7);
        give(&mut computer, other, 2, Speed::High, 9);
        let before = offers(&computer.get());
        // It thinks for ever before its next order.
        computer
            .get()
            .server_of(service)
            .order(7, Task::Reset, &[], 1);
        computer.get().server_of(service).delay = u64::MAX / 4;
        computer.run(500);
        computer
            .get()
            .server_of(service)
            .order(7, Task::Forget, &[], 1);
        type_for(&mut computer, 60_000);
        check_at(&mut computer, other, &[2], 9);
        assert_eq!(offers(&computer.get()), before);
        assert_eq!(resets(&computer, &[3]), 1);
        computer.pull(&[3]);
        computer.run(500);
        assert!(computer.get().server_of(service).models().is_empty());
    }
}

/// A server names a device of the other one, one that it has had, or one that nobody has. "A client
/// trusts nothing in an answer either." So nothing may reach the stick of the other one. The watch
/// stops the test otherwise.
#[test]
fn orders_for_devices_of_others() {
    let tasks = [
        Task::Send { bytes: 31 },
        Task::Receive { bytes: 512 },
        Task::Reset,
        Task::ClearSending,
        Task::ClearReceiving,
        Task::Forget,
        Task::PassOn,
    ];
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for lie in tasks {
            // The stick of the other server, the own one that is gone, and a number without a device.
            for which in 0..3 {
                for is_busy in [false, true] {
                    let name = format!("{service:?}, {lie:?}, {which}, {is_busy}");
                    let mut computer = with_both();
                    give(&mut computer, service, 4, Speed::High, 5);
                    let gone = computer.get().server_of(service).number(5).unwrap();
                    computer.pull(&[4]);
                    computer.run(300);
                    give(&mut computer, service, 3, Speed::High, 7);
                    give(&mut computer, other, 2, Speed::High, 9);
                    let theirs = computer.get().server_of(other).number(9).unwrap();
                    let bytes = pattern(1, 60_000);
                    {
                        let world = &mut *computer.get();
                        let device = [theirs, gone, 999][which];
                        if is_busy {
                            let stick = stick(world, &[2]);
                            stick.pause = 5 * MS;
                            let send = task(Way::Send, 60_000);
                            world.server_of(other).order(9, send, &bytes, 5_000);
                        }
                        let server = world.server_of(service);
                        server.lies = vec![Lie::Order(Order {
                            number: NonZeroU64::new(77).unwrap(),
                            device,
                            task: lie,
                            milliseconds: 500,
                        })];
                        // Something without a reason.
                        server.has_signalled = true;
                    }
                    type_for(&mut computer, 2_000);
                    assert!(computer.get().server_of(service).lies.is_empty(), "{name}");
                    if is_busy {
                        computer.service = other;
                        let done = computer.finish_order(1);
                        assert_eq!(done.ending, Ending::Worked, "{name}");
                    }
                    stick(&mut computer.get(), &[2]).pause = 0;
                    check_at(&mut computer, other, &[2], 9);
                    assert_eq!(resets(&computer, &[2]), 1, "{name}");
                    computer.check_keyboard(&[1]);
                }
            }
        }
    }
}

/// A server refuses an operation that it must not refuse. What becomes of its own stick, the page
/// does not say. The stick of the other server and the keyboards go on, and new sticks too.
#[test]
fn servers_that_refuse() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for operation in [ARRIVED, NEXT, DONE, GONE] {
            for error in [Error::NotAllowed, Error::NotFound, Error::LimitReached] {
                let name = format!("{service:?}, {operation}, {error:?}");
                let mut computer = with_both();
                give(&mut computer, other, 2, Speed::High, 9);
                if service == Devices {
                    computer.get().disks.refused = vec![7];
                }
                {
                    let world = &mut *computer.get();
                    let server = world.server_of(service);
                    server.lies = vec![Lie::Error(operation, error)];
                    let send = task(Way::Send, 31);
                    server.order(7, send, &[5; 31], 500);
                }
                computer.plug(&[3], Device::stick(Speed::High, 7));
                type_for(&mut computer, 2_000);
                check_at(&mut computer, other, &[2], 9);
                computer.pull(&[3]);
                type_for(&mut computer, 1_000);
                check_at(&mut computer, other, &[2], 9);
                assert!(computer.get().server_of(service).lies.is_empty(), "{name}");
                give(&mut computer, other, 4, Speed::Full, 12);
                check_at(&mut computer, other, &[4], 12);
            }
        }
    }
}

/// "A signal can also come without an event." Even thousands of them from one server change nothing
/// for the other one.
#[test]
fn signals_without_a_reason() {
    for service in [Disks, Devices] {
        let mut computer = with_both();
        give(&mut computer, Disks, 3, Speed::High, 7);
        give(&mut computer, Devices, 2, Speed::High, 9);
        for step in 0..3_000 {
            let mut world = computer.get();
            let at = world.now + step * 500;
            world.at(at, move |world| {
                world.server_of(service).has_signalled = true;
            });
        }
        check_at(&mut computer, Disks, &[3], 7);
        check_at(&mut computer, Devices, &[2], 9);
        type_for(&mut computer, 1_000);
        check_at(&mut computer, Disks, &[3], 7);
        check_at(&mut computer, Devices, &[2], 9);
    }
}

/// `usb-disks` ends at `looked`, or while it still looks for its stick.
#[test]
fn the_first_one_ends_at_looked() {
    for has_answered in [false, true] {
        for speed in SPEEDS {
            let port = port_for(speed);
            let mut computer = Computer::new(Shape::default());
            {
                let mut world = computer.get();
                world.settings.disks = true;
                world.disks.start();
                world.disks.crashes = vec![Crash {
                    operation: LOOKED,
                    skip: 0,
                    has_answered,
                }];
            }
            computer.plug(&[1], Device::keyboard());
            computer.plug(&[port], Device::stick(speed, 7));
            computer.start().unwrap();
            computer.run(5_000);
            assert!(!computer.get().disks.is_there);
            assert_eq!(computer.get().server.models(), [7]);
            assert_eq!(resets(&computer, &[port]), 2 + trained(speed));
            check_at(&mut computer, Devices, &[port], 7);
            computer.check_keyboard(&[1]);
        }
    }
}

/// The service that nobody asked for keeps its name: only this one is `usb-disks`.
#[test]
fn the_names() {
    assert_eq!(Service::Disks.name(), "usb-disks");
    assert_eq!(Service::Devices.name(), "usb-devices");
}

/// The controller refuses a command, or never carries it out, while `usb-disks` has the stick. The
/// other server has a transfer, which goes on.
#[test]
fn commands_that_fail() {
    for command in [STOP_ENDPOINT, RESET_ENDPOINT, SET_DEQUEUE, CONFIGURE] {
        for code in [None, Some(5), Some(17)] {
            for upset in [Upset::Hang, Upset::Stall] {
                let name = format!("{command} with {code:?}, {upset:?}");
                let mut computer = with_both();
                give(&mut computer, Disks, 3, Speed::High, 7);
                give(&mut computer, Devices, 2, Speed::High, 9);
                let long = pattern(2, 65_536);
                {
                    let world = &mut *computer.get();
                    stick(world, &[3]).upset(Way::Send, 1, upset);
                    // It needs 8 seconds.
                    stick(world, &[2]).pause = 8_000 * MS / 128;
                    world.controller.trouble.wrong = vec![Wrong {
                        command,
                        skip: 0,
                        count: 1,
                        code,
                    }];
                    let bytes = pattern(1, 3_000);
                    let send = task(Way::Send, 3_000);
                    world.disks.order(7, send, &bytes, 300);
                    world.disks.order(7, Task::ClearSending, &[], 1_000);
                    let send = task(Way::Send, 65_536);
                    world.server.order(9, send, &long, 10_000);
                }
                type_for(&mut computer, 9_000);
                computer.service = Devices;
                let done = computer.finish_order(1);
                assert_eq!(done.ending, Ending::Worked, "{name}");
                assert!(stick(&mut computer.get(), &[2]).take() == long, "{name}");
                assert_eq!(resets(&computer, &[2]), 1, "{name}");
                assert!(computer.get().disks.working().is_none(), "{name}");
                computer.get().disks.drop_plans();
                computer.get().controller.trouble.wrong.clear();
                stick(&mut computer.get(), &[2]).pause = 0;
                check_at(&mut computer, Devices, &[2], 9);
                computer.pull(&[3]);
                computer.run(1_000);
                give(&mut computer, Disks, 3, Speed::High, 8);
                check_at(&mut computer, Disks, &[3], 8);
                assert_eq!(computer.get().controller.used_slots(), 3, "{name}");
            }
        }
    }
}

/// "If `usb-devices` ends twice **while it has the same device**, also while it answers `arrived`,
/// `usb` ignores this device […]. What is on it is probably what makes the server crash, and other
/// devices should still work." Two sticks wait for a server. It answers for the first one and ends
/// then, twice. It never had the second one, and was gone before the driver asked it about that.
#[test]
fn a_stick_that_the_server_never_had() {
    for has_disks in [false, true] {
        let mut computer = if has_disks {
            with_both()
        } else {
            crate::devices::with_keyboard()
        };
        computer.get().disks.refused = vec![7, 9];
        computer.get().server.end();
        computer.plug(&[2], Device::stick(Speed::High, 7));
        computer.plug(&[3], Device::stick(Speed::High, 9));
        for _ in 0..2 {
            // Both are ready, and wait for a server.
            computer.run(1_500);
            computer.get().server.crashes = vec![Crash {
                operation: ARRIVED,
                skip: 0,
                has_answered: true,
            }];
            computer.get().server.start();
            computer.run(2_500);
            assert!(!computer.get().server.is_there);
        }
        let offers = offers(&computer.get());
        let had = offers.iter().filter(|(service, ..)| *service == Devices);
        let had: Vec<u16> = had.map(|(.., model)| *model).collect();
        assert_eq!(had, [7, 7], "the server has never had the other one");
        computer.get().server.start();
        computer.run(3_000);
        let lines = computer.lines();
        assert_eq!(computer.get().server.models(), [9], "{lines:?}");
        check_at(&mut computer, Devices, &[3], 9);
    }
}
