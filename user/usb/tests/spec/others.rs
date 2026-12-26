//! What a stick may not do to all others: "While it runs, `usb` goes on with all other devices, so a
//! slow stick holds up no key."

use protocol::usb_devices::{Ending, Task};

use crate::bus::{Device, MS, Reply, Speed, Step};
use crate::devices::type_for;
use crate::offers::{SPEEDS, check_stick, with_stick};
use crate::orders::{stick, task};
use crate::server::News;
use crate::stick::{Upset, Way, pattern};
use crate::world::Computer;

/// Plugs in a hub, a keyboard behind it and a second stick, while somebody types and an order of
/// the first stick goes on. All of them work before that order is over.
fn everybody_else_works(computer: &mut Computer, name: &str) {
    computer.plug(&[4], Device::hub(Speed::High, 4));
    computer.plug(&[2], Device::stick(Speed::High, 9));
    type_for(computer, 1_200);
    computer.plug(&[4, 3], Device::keyboard());
    type_for(computer, 900);
    computer.check_keyboard(&[4, 3]);
    let world = computer.get();
    assert_eq!(world.server.models(), [7, 9], "{name}");
    let order = world.server.working().map(|order| order.device);
    assert_eq!(order, world.server.number(7), "{name}: the order goes on");
}

#[test]
fn a_stick_that_hangs() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for after in [0, 5] {
                let (mut computer, port) = with_stick(speed);
                let bytes = pattern(1, 60_000);
                {
                    let mut world = computer.get();
                    let stick = stick(&mut world, &[port]);
                    stick.upset(way, after, Upset::Hang);
                    stick.give(&bytes, false);
                }
                let data = if way == Way::Send { &bytes[..] } else { &[] };
                let mut world = computer.get();
                world.server.order(7, task(way, 60_000), data, 5_000);
                // "The next one comes only after `done`", so this order has to wait.
                let send = Task::Send { bytes: 20 };
                world.server.order(9, send, &bytes[..20], 1_000);
                drop(world);
                let name = format!("{way:?} after {after} at {speed:?}");
                everybody_else_works(&mut computer, &name);
                type_for(&mut computer, 9_000);
                let news = computer.news();
                let results: Vec<_> = news
                    .iter()
                    .filter_map(|news| match news {
                        News::Done(done) => Some((done.order.device, done.ending)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    results,
                    [(1, Ending::TookTooLong), (2, Ending::Worked)],
                    "{name}"
                );
                check_stick(&mut computer, &[2], 9);
            }
        }
    }
}

/// The control requests of the other orders can hang too.
#[test]
fn a_request_that_hangs() {
    for (task, step) in [
        (Task::Reset, Step::MassReset),
        (Task::Reset, Step::ClearHalt),
        (Task::ClearSending, Step::ClearHalt),
        (Task::ClearReceiving, Step::ClearHalt),
    ] {
        let (mut computer, port) = with_stick(Speed::High);
        {
            let mut world = computer.get();
            let device = world.controller.bus.device(&[port]);
            device.faults.push(crate::bus::Fault {
                step,
                skip: 0,
                count: 9,
                reply: Reply::Hang,
            });
        }
        computer.get().server.order(7, task, &[], 3_000);
        computer.plug(&[2], Device::stick(Speed::High, 9));
        type_for(&mut computer, 1_500);
        assert_eq!(computer.get().server.models(), [7, 9]);
        type_for(&mut computer, 6_000);
        assert!(computer.get().server.is_idle(), "{task:?}, {step:?}");
        check_stick(&mut computer, &[2], 9);
    }
}

/// A stick that needs a long time for each packet, but goes on.
#[test]
fn a_slow_stick() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            let (mut computer, port) = with_stick(speed);
            let bytes = pattern(1, 65_536);
            {
                let mut world = computer.get();
                let stick = stick(&mut world, &[port]);
                // 65,536 bytes need 4 seconds.
                stick.pause = 4_000 * MS / (65_536 / stick.sending.packet as u64);
                stick.give(&bytes, false);
            }
            let data = if way == Way::Send { &bytes[..] } else { &[] };
            let order = task(way, 65_536);
            computer.get().server.order(7, order, data, 10_000);
            let name = format!("{way:?} at {speed:?}");
            everybody_else_works(&mut computer, &name);
            type_for(&mut computer, 2_500);
            let done = computer.finish_order(1);
            assert_eq!(
                (done.ending, done.bytes),
                (Ending::Worked, 65_536),
                "{name}"
            );
            if way == Way::Send {
                assert!(stick(&mut computer.get(), &[port]).take() == bytes);
            } else {
                assert!(done.data == bytes);
            }
        }
    }
}

/// A server that wants more all the time. There is always something to do, and still each key comes
/// in time.
#[test]
fn a_busy_stick() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        let bytes = pattern(1, 65_536);
        for _ in 0..60 {
            let mut world = computer.get();
            stick(&mut world, &[port]).give(&bytes, false);
            world
                .server
                .order(7, task(Way::Send, 65_536), &bytes, 1_000);
            world
                .server
                .order(7, task(Way::Receive, 65_536), &[], 1_000);
        }
        computer.plug(&[2], Device::keyboard());
        type_for(&mut computer, 1_000);
        computer.check_keyboard(&[2]);
        computer.run_until(9_000, |world| world.server.is_idle());
        let news = computer.news();
        let worked = news.iter().filter(|news| {
            matches!(news, News::Done(done)
                if done.ending == Ending::Worked && done.bytes == 65_536
                    && (done.data.is_empty() || done.data == bytes))
        });
        assert_eq!(worked.count(), 120, "{speed:?}");
    }
}

/// The other way round: a device that nobody can get ready does not hold up the orders.
#[test]
fn orders_while_another_device_hangs() {
    for step in [Step::Address, Step::First8, Step::Configure] {
        let (mut computer, port) = with_stick(Speed::High);
        computer.plug(&[2], Device::keyboard().fails(step, 9, Reply::Hang));
        computer.run(300);
        for round in 0..20 {
            let done = computer.send(7, &pattern(round, 3_000));
            assert_eq!(done.ending, Ending::Worked);
            assert!(done.time < 100 * MS, "{step:?}: {} µs", done.time);
        }
        check_stick(&mut computer, &[port], 7);
    }
}
