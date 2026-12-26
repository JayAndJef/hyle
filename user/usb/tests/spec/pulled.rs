//! Sticks that somebody pulls out while the driver works on them.

use protocol::usb_devices::{Ending, Task};

use crate::bus::{Device, MS, Reply, Speed, Step};
use crate::devices::{type_for, with_keyboard};
use crate::offers::{SPEEDS, check_stick, port_for, with_stick};
use crate::orders::{stick, task};
use crate::server::News;
use crate::stick::{Upset, Way, pattern};
use crate::world::Computer;

/// "An order for this device has ended with that too, and needs no `done`." So `gone` comes last,
/// and once. The server on paper stops the test at a `done` after it.
fn check_gone(computer: &mut Computer, name: &str) {
    let news = computer.news();
    let gone = news
        .iter()
        .filter(|news| matches!(news, News::Gone(_)))
        .count();
    assert_eq!(gone, 1, "{name}: {news:?}");
    assert!(
        matches!(news.last(), Some(News::Gone(1))),
        "{name}: {news:?}"
    );
    assert_eq!(computer.get().controller.used_slots(), 1, "{name}");
}

/// Pulled out at every moment of every order.
#[test]
fn at_every_step_of_an_order() {
    let bytes = pattern(1, 30_000);
    for speed in SPEEDS {
        for (order, length) in [
            (task(Way::Send, 30_000), 700),
            (task(Way::Receive, 30_000), 700),
            (Task::ClearSending, 2_200),
            (Task::ClearReceiving, 2_200),
            (Task::Reset, 5_000),
        ] {
            for is_quiet in [false, true] {
                // The times until an order is over differ, so these meet all steps.
                for part in 0..24 {
                    let time = part * length / 20;
                    let (mut computer, port) = with_stick(speed);
                    computer.get().controller.trouble.is_quiet = is_quiet;
                    stick(&mut computer.get(), &[port]).give(&bytes, false);
                    let data = match order {
                        Task::Send { .. } => &bytes[..],
                        _ => &[],
                    };
                    let now = computer.get().now;
                    computer.get().server.order(7, order, data, 1_000);
                    computer.get().at(now + time, move |world| {
                        world.pull(&[port]);
                    });
                    computer.run(1_800);
                    let name = format!("{order:?} at {speed:?}, after {time} µs");
                    check_gone(&mut computer, &name);
                }
            }
        }
    }
}

/// The same while the stick is late, or the driver gives up already.
#[test]
fn while_nothing_moves() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for is_quiet in [false, true] {
                for time in (0..260).step_by(20).chain(195..206) {
                    for delay in [0, 4] {
                        let (mut computer, port) = with_stick(speed);
                        computer.get().controller.trouble.is_quiet = is_quiet;
                        computer.get().controller.trouble.delay = delay * MS;
                        stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                        let bytes = pattern(1, 5_000);
                        stick(&mut computer.get(), &[port]).give(&bytes, false);
                        let data = if way == Way::Send { &bytes[..] } else { &[] };
                        let now = computer.get().now;
                        computer.get().server.order(7, task(way, 5_000), data, 200);
                        computer.get().at(now + time * MS + 300, move |world| {
                            world.pull(&[port]);
                        });
                        computer.run(2_500);
                        check_gone(&mut computer, &format!("{way:?} after {time} ms"));
                    }
                }
            }
        }
    }
}

/// The server gives the next order for another stick at once. The controller may still use the RAM of
/// the first one then, because it does not notice by itself that a device is gone.
#[test]
fn with_an_order_for_another_stick() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for next in [Way::Send, Way::Receive] {
                for is_quiet in [false, true] {
                    let (mut computer, port) = with_stick(speed);
                    computer.get().controller.trouble.is_quiet = is_quiet;
                    computer.plug_stick(&[2], Device::stick(Speed::High, 9));
                    computer.news();
                    let bytes = pattern(1, 65_536);
                    let mut world = computer.get();
                    stick(&mut world, &[port]).upset(way, 3, Upset::Hang);
                    stick(&mut world, &[port]).give(&bytes, false);
                    stick(&mut world, &[2]).give(&bytes, false);
                    for (model, way) in [(7, way), (9, next)] {
                        let data = if way == Way::Send { &bytes[..] } else { &[] };
                        world.server.order(model, task(way, 65_536), data, 20_000);
                    }
                    drop(world);
                    computer.run(50);
                    computer.pull(&[port]);
                    computer.run_until(1_500, |world| world.server.is_idle());
                    let news = computer.news();
                    let Some(News::Done(done)) = news.last() else {
                        panic!("{news:?}");
                    };
                    let has_worked = done.ending == Ending::Worked && done.bytes == 65_536;
                    assert!(done.order.device == 2 && has_worked, "{:?}", done.ending);
                    if next == Way::Send {
                        assert!(stick(&mut computer.get(), &[2]).take() == bytes);
                    } else {
                        assert!(done.data == bytes);
                    }
                    stick(&mut computer.get(), &[2]).calm();
                    check_stick(&mut computer, &[2], 9);
                }
            }
        }
    }
}

/// Somebody pulls it out while a control request hangs. `gone` does not have to wait for the limit
/// of the order.
#[test]
fn while_a_request_hangs() {
    for (task, step) in [
        (Task::Reset, Step::MassReset),
        (Task::Reset, Step::ClearHalt),
        (Task::ClearSending, Step::ClearHalt),
    ] {
        for time in [1, 100, 900, 1_100] {
            let mut computer = with_keyboard();
            let new = Device::stick(Speed::High, 7).fails(step, 9, Reply::Hang);
            computer.plug_stick(&[3], new);
            computer.news();
            computer.get().server.order(7, task, &[], 20_000);
            computer.run(time);
            computer.pull(&[3]);
            computer.run(1_800);
            check_gone(&mut computer, &format!("{task:?} after {time} ms"));
        }
    }
}

/// A device goes at any moment while the driver gets it ready or offers it. The server hears `gone`
/// only of devices that it knows.
#[test]
fn before_the_server_has_it() {
    for speed in SPEEDS {
        for time in (0..420).step_by(6) {
            let mut computer = with_keyboard();
            let place = [port_for(speed)];
            computer.plug(&place, Device::stick(speed, 7));
            let now = computer.get().now;
            computer
                .get()
                .at(now + time * MS + time % 7 * 131, move |world| {
                    world.pull(&place);
                });
            computer.run(time + 2_500);
            let news = computer.news();
            let is_known = matches!(news.as_slice(), [News::Arrived { .. }, News::Gone(1)]);
            assert!(news.is_empty() || is_known, "{news:?}");
            assert_eq!(computer.get().controller.used_slots(), 1);
            computer.plug_stick(&place, Device::stick(speed, 8));
            check_stick(&mut computer, &place, 8);
        }
    }
}

/// Exchanged so fast that the port never looks empty. No order for the one goes to the other.
#[test]
fn exchanged_during_an_order() {
    for speed in SPEEDS {
        for time in (0..1_500).step_by(130) {
            let (mut computer, port) = with_stick(speed);
            let bytes = pattern(1, 30_000);
            stick(&mut computer.get(), &[port]).upset(Way::Send, 20, Upset::Hang);
            let now = computer.get().now;
            let send = task(Way::Send, 30_000);
            computer.get().server.order(7, send, &bytes, 2_000);
            computer.get().at(now + time, move |world| {
                world.swap(&[port], Device::stick(speed, 8));
            });
            computer.run(20);
            computer.wait_for(8);
            let news = computer.news();
            assert!(news.contains(&News::Gone(1)), "{news:?}");
            assert_eq!(
                stick(&mut computer.get(), &[port]).taken.len(),
                0,
                "after {time} µs"
            );
            check_stick(&mut computer, &[port], 8);
        }
    }
}

/// "If a hub is gone, all devices behind it are gone too, also if nobody reports them."
#[test]
fn with_the_hub_in_front() {
    for is_quiet in [false, true] {
        for upset in [None, Some(Upset::Hang)] {
            let mut computer = with_keyboard();
            computer.get().controller.trouble.is_quiet = is_quiet;
            computer.plug(&[3], Device::hub(Speed::High, 4));
            computer.run(1_500);
            computer.plug_stick(&[3, 1], Device::stick(Speed::High, 7));
            computer.plug_stick(&[3, 4], Device::stick(Speed::Full, 8));
            computer.news();
            if let Some(upset) = upset {
                stick(&mut computer.get(), &[3, 4]).upset(Way::Send, 2, upset);
            }
            let bytes = pattern(1, 60_000);
            let send = task(Way::Send, 60_000);
            computer.get().server.order(8, send, &bytes, 5_000);
            computer.run(3);
            computer.pull(&[3]);
            type_for(&mut computer, 1_500);
            let mut gone: Vec<News> = computer.news();
            gone.retain(|news| matches!(news, News::Gone(_)));
            assert_eq!(gone.len(), 2, "{gone:?}");
            assert_eq!(computer.get().server.models(), []);
            assert_eq!(computer.get().controller.used_slots(), 1);
        }
    }
}

/// Somebody plugs a stick in and out for a long time. Nothing is used up.
#[test]
fn many_times() {
    for speed in SPEEDS {
        let mut computer = with_keyboard();
        let place = [port_for(speed)];
        for round in 0..120 {
            computer.plug_stick(&place, Device::stick(speed, 7));
            let bytes = pattern(round, 9_000);
            let way = [Way::Send, Way::Receive][round % 2];
            if round % 3 == 0 {
                stick(&mut computer.get(), &place).upset(way, round % 5, Upset::Hang);
            }
            stick(&mut computer.get(), &place).give(&bytes, false);
            let data = if way == Way::Send { &bytes[..] } else { &[] };
            computer.get().server.order(7, task(way, 9_000), data, 100);
            computer.run(round as u64 % 7);
            computer.pull(&place);
            computer.run(700);
            assert_eq!(computer.get().server.models(), []);
            assert_eq!(computer.get().controller.used_slots(), 1);
        }
        computer.plug_stick(&place, Device::stick(speed, 7));
        check_stick(&mut computer, &place, 7);
    }
}
