//! Which of the two servers for devices gets a stick, in which order, and under which number.

use protocol::usb_devices::{Ending, Task};
use usb::Service::{self, Devices, Disks};

use crate::bus::{Device, MS, Reply, Speed, Step};
use crate::controller::Shape;
use crate::devices::type_for;
use crate::offers::{SPEEDS, check_stick, port_for};
use crate::orders::{stick, task};
use crate::server::News;
use crate::stick::{Upset, Way, pattern};
use crate::world::{Computer, World};

/// A computer with both servers and a keyboard at port 1. Whatever was there at the start is
/// offered, and the driver has said so.
pub fn with_both() -> Computer {
    let mut computer = Computer::new(Shape::default());
    computer.get().settings.disks = true;
    computer.get().disks.start();
    computer.service = Disks;
    computer.plug(&[1], Device::keyboard());
    computer.start().unwrap();
    computer.run(3_000);
    assert_eq!(computer.news(), [News::Looked]);
    computer.check_keyboard(&[1]);
    computer.lines();
    computer
}

/// Plugs in a stick, and lets this server have it.
pub fn give(computer: &mut Computer, service: Service, port: u8, speed: Speed, model: u16) {
    if service == Devices {
        computer.get().disks.refused.push(model);
    }
    computer.service = service;
    computer.plug_stick(&[port], Device::stick(speed, model));
}

/// Checks that the stick works with this server.
pub fn check_at(computer: &mut Computer, service: Service, place: &[u8], model: u16) {
    computer.service = service;
    check_stick(computer, place, model);
}

/// Takes the news of this server.
pub fn news_of(computer: &mut Computer, service: Service) -> Vec<News> {
    computer.service = service;
    computer.news()
}

/// All offers so far: to which server, under which number, and which model.
pub fn offers(world: &World) -> Vec<(Service, u64, u16)> {
    let offers = world.watch.offers.iter();
    offers
        .map(|offer| (offer.who.0, offer.number, offer.model))
        .collect()
}

pub fn resets(computer: &Computer, place: &[u8]) -> usize {
    computer.get().controller.bus.device(place).resets
}

fn arrived(device: u64, model: u16, is_wanted: bool) -> News {
    News::Arrived {
        device,
        ids: (0x0781, model),
        is_wanted,
    }
}

/// "A device belongs to one server at a time. `usb` offers it to the first one."
#[test]
fn the_first_one_wants_it() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_both();
        computer.plug_stick(&[port], Device::stick(speed, 7));
        type_for(&mut computer, 20_000);
        assert_eq!(news_of(&mut computer, Disks), [arrived(1, 7, true)]);
        assert_eq!(news_of(&mut computer, Devices), []);
        assert_eq!(computer.get().server.attempts, [], "nobody needs that one");
        check_at(&mut computer, Disks, &[port], 7);
        computer.news();
        computer.pull(&[port]);
        computer.run(300);
        assert_eq!(news_of(&mut computer, Disks), [News::Gone(1)]);
        assert_eq!(computer.get().controller.used_slots(), 1);
    }
}

/// "If the answer of `usb-disks` is 0, it offers the device to `usb-devices` at once, under a new
/// number."
#[test]
fn the_first_one_does_not_want_it() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_both();
        give(&mut computer, Devices, port, speed, 7);
        assert_eq!(offers(&computer.get()), [(Disks, 1, 7), (Devices, 2, 7)]);
        let time = {
            let offers = &computer.get().watch.offers;
            offers[1].at - offers[0].at
        };
        assert!(time < 5 * MS, "at once, and not after {time} microseconds");
        assert_eq!(resets(&computer, &[port]), 1, "it needs no reset");
        check_at(&mut computer, Devices, &[port], 7);
        type_for(&mut computer, 5_000);
        computer.news();
        computer.pull(&[port]);
        computer.run(300);
        // "`usb` does not call it for a device that the server did not want".
        assert_eq!(news_of(&mut computer, Disks), [arrived(1, 7, false)]);
        assert_eq!(news_of(&mut computer, Devices), [News::Gone(2)]);
    }
}

/// "If the answer of `usb-devices` is 0, it lets the controller forget the device, and ignores it
/// until somebody pulls it out." After that, it is a new device, and the first server comes first.
#[test]
fn nobody_wants_it() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_both();
        computer.get().disks.refused = vec![7];
        computer.get().server.refused = vec![7];
        computer.plug(&[port], Device::stick(speed, 7));
        type_for(&mut computer, 3_000);
        computer.run(30_000);
        let both = [(Disks, 1, 7), (Devices, 2, 7)];
        assert_eq!(offers(&computer.get()), both, "once each");
        assert_eq!(computer.get().controller.used_slots(), 1);
        assert_eq!(resets(&computer, &[port]), 1);
        // An end of the first server changes nothing for a device that is ignored.
        computer.get().disks.end();
        computer.run(5_000);
        assert_eq!(offers(&computer.get()), both);
        computer.pull(&[port]);
        computer.run(500);
        assert_eq!(news_of(&mut computer, Devices), [arrived(2, 7, false)]);
        computer.get().server.refused.clear();
        computer.plug_stick(&[port], Device::stick(speed, 7));
        check_at(&mut computer, Devices, &[port], 7);
    }
}

/// "It never goes back", but somebody can pull it out and plug it in again.
#[test]
fn a_stick_that_comes_again() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_both();
        let mut expected = Vec::new();
        for round in 0..4 {
            computer.get().disks.refused = vec![7; round % 2];
            computer.service = if round % 2 == 0 { Disks } else { Devices };
            computer.plug_stick(&[port], Device::stick(speed, 7));
            let number = expected.len() as u64 + 1;
            expected.push((Disks, number, 7));
            if round % 2 == 1 {
                expected.push((Devices, number + 1, 7));
            }
            check_stick(&mut computer, &[port], 7);
            computer.pull(&[port]);
            computer.run(500);
        }
        assert_eq!(offers(&computer.get()), expected);
    }
}

/// The order "pass on": "`usb` resets the port of the device, gets it ready like a new one, and
/// offers it to `usb-devices`, under a new number. […] The order is over as soon as it is fetched,
/// and needs no `done`."
#[test]
fn passing_on() {
    for speed in SPEEDS {
        for has_worked in [false, true] {
            let port = port_for(speed);
            let mut computer = with_both();
            give(&mut computer, Disks, port, speed, 7);
            if has_worked {
                check_at(&mut computer, Disks, &[port], 7);
            }
            computer.news();
            computer.get().disks.order(7, Task::PassOn, &[], 1_000);
            type_for(&mut computer, 3_000);
            let news = news_of(&mut computer, Disks);
            assert!(
                matches!(news.as_slice(), [News::Fetched(order)] if order.task == Task::PassOn),
                "{news:?}"
            );
            assert_eq!(news_of(&mut computer, Devices), [arrived(2, 7, true)]);
            assert_eq!(resets(&computer, &[port]), 2, "one more");
            check_at(&mut computer, Devices, &[port], 7);
            // The first server can go on with others.
            give(&mut computer, Disks, 2, Speed::High, 9);
            check_at(&mut computer, Disks, &[2], 9);
            computer.news();
            computer.pull(&[port]);
            computer.run(500);
            assert_eq!(news_of(&mut computer, Disks), []);
            let news = news_of(&mut computer, Devices);
            assert_eq!(news.last(), Some(&News::Gone(2)));
        }
    }
}

/// "When `stick-disk` passes it on, the attempts are counted anew."
#[test]
fn attempts_after_passing_on() {
    for speed in SPEEDS {
        for step in [
            Step::Address,
            Step::First8,
            Step::Configuration,
            Step::Configure,
        ] {
            for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
                for (first, second) in [(0, 2), (2, 2), (2, 3), (0, 3)] {
                    let name = format!("{speed:?}, {step:?}, {reply:?}, {first}, {second}");
                    let port = port_for(speed);
                    let mut computer = with_both();
                    let stick = Device::stick(speed, 7).fails(step, first, reply.clone());
                    computer.plug_stick_within(&[port], stick, 9_000);
                    computer.lines();
                    let more = crate::bus::Fault {
                        step,
                        skip: 0,
                        count: second,
                        reply: reply.clone(),
                    };
                    computer
                        .get()
                        .controller
                        .bus
                        .device(&[port])
                        .faults
                        .push(more);
                    computer.get().disks.order(7, Task::PassOn, &[], 1_000);
                    type_for(&mut computer, 9_000);
                    computer.run(10_000);
                    let lines = computer.lines();
                    if second < 3 {
                        assert_eq!(computer.get().server.models(), [7], "{name}: {lines:?}");
                        check_at(&mut computer, Devices, &[port], 7);
                    } else {
                        assert_eq!(offers(&computer.get()).len(), 1, "{name}");
                        let start = format!("WARN usb/1: port {port}: the device does not work: ");
                        let count = lines.iter().filter(|line| line.starts_with(&start));
                        assert_eq!(count.count(), 1, "{name}: {lines:?}");
                        assert_eq!(computer.get().controller.used_slots(), 1, "{name}");
                    }
                }
            }
        }
    }
}

/// The order "forget" from `usb-disks`: "Lets the controller forget the device, and ignores it until
/// somebody pulls it out." So the other server never hears of it, also if the first one ends.
#[test]
fn the_first_one_lets_it_forget() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = with_both();
        give(&mut computer, Disks, port, speed, 7);
        computer.get().disks.order(7, Task::Forget, &[], 1_000);
        type_for(&mut computer, 5_000);
        assert_eq!(computer.get().controller.used_slots(), 1);
        computer.run(20_000);
        computer.get().disks.end();
        computer.run(20_000);
        assert_eq!(offers(&computer.get()), [(Disks, 1, 7)]);
        assert_eq!(resets(&computer, &[port]), 1);
        computer.pull(&[port]);
        computer.run(500);
        computer.service = Devices;
        computer.plug_stick(&[port], Device::stick(speed, 8));
        check_at(&mut computer, Devices, &[port], 8);
    }
}

/// "From `usb-devices`, it means the same as 6", with and without the other server.
#[test]
fn the_second_one_cannot_pass_on() {
    for speed in SPEEDS {
        for has_disks in [false, true] {
            for order in [Task::PassOn, Task::Forget] {
                let port = port_for(speed);
                let mut computer = if has_disks {
                    with_both()
                } else {
                    crate::devices::with_keyboard()
                };
                give(&mut computer, Devices, port, speed, 7);
                let before = offers(&computer.get());
                computer.get().server.order(7, order, &[], 1_000);
                type_for(&mut computer, 5_000);
                computer.run(20_000);
                assert_eq!(offers(&computer.get()), before, "{order:?}");
                assert_eq!(computer.get().controller.used_slots(), 1);
                assert_eq!(resets(&computer, &[port]), 1);
                assert!(!news_of(&mut computer, Devices).contains(&News::Gone(1)));
                computer.pull(&[port]);
                computer.run(500);
                give(&mut computer, Devices, port, speed, 8);
                check_at(&mut computer, Devices, &[port], 8);
            }
        }
    }
}

/// "Pass on" and "forget" of one server, while a transfer of the other one goes on, and at every
/// moment of it. That one gets all its bytes, and its stick is left alone.
#[test]
fn while_the_other_one_works() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for order in [Task::PassOn, Task::Forget] {
            for way in [Way::Send, Way::Receive] {
                for time in [0, 3, 40, 200] {
                    let name = format!("{order:?} of {service:?}, {way:?}, after {time} ms");
                    let mut computer = with_both();
                    give(&mut computer, service, 3, Speed::High, 7);
                    give(&mut computer, other, 6, Speed::Super(4), 9);
                    computer.news();
                    let bytes = pattern(5, 60_000);
                    {
                        let mut world = computer.get();
                        let stick = stick(&mut world, &[6]);
                        // It needs about a second.
                        stick.pause = 1_000 * MS / 60;
                        stick.take();
                        if way == Way::Receive {
                            stick.give(&bytes, false);
                        }
                        let data = if way == Way::Send { &bytes[..] } else { &[] };
                        let server = world.server_of(other);
                        server.order(9, task(way, 60_000), data, 5_000);
                    }
                    computer.run(time);
                    computer.get().server_of(service).order(7, order, &[], 100);
                    type_for(&mut computer, 600);
                    let is_idle = computer.get().server_of(service).is_idle();
                    assert!(is_idle, "{name}: it is fetched");
                    let running = computer.get().server_of(other).working();
                    assert!(running.is_some(), "{name}: the other one is slow");
                    computer.service = other;
                    let done = computer.finish_order(5_000);
                    assert_eq!(
                        (done.ending, done.bytes),
                        (Ending::Worked, 60_000),
                        "{name}"
                    );
                    if way == Way::Send {
                        assert!(stick(&mut computer.get(), &[6]).take() == bytes, "{name}");
                    } else {
                        assert!(done.data == bytes, "{name}");
                    }
                    assert_eq!(resets(&computer, &[6]), 1, "{name}");
                    computer.run(1_000);
                    let is_passed = service == Disks && order == Task::PassOn;
                    let models = computer.get().server.models();
                    let own = if other == Devices { vec![9] } else { vec![] };
                    let expected = if is_passed {
                        [vec![7], own].concat()
                    } else {
                        own
                    };
                    assert_eq!(models, expected, "{name}");
                    check_at(&mut computer, other, &[6], 9);
                    if is_passed {
                        check_at(&mut computer, Devices, &[3], 7);
                    }
                    computer.check_keyboard(&[1]);
                }
            }
        }
    }
}

/// The same while the transfer of the other one hangs. It ends after its own time.
#[test]
fn while_the_other_one_hangs() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for order in [Task::PassOn, Task::Forget] {
            for way in [Way::Send, Way::Receive] {
                let name = format!("{order:?} of {service:?}, {way:?}");
                let mut computer = with_both();
                give(&mut computer, service, 3, Speed::High, 7);
                give(&mut computer, other, 6, Speed::Super(4), 9);
                computer.news();
                let bytes = pattern(5, 9_000);
                {
                    let mut world = computer.get();
                    let stick = stick(&mut world, &[6]);
                    stick.upset(way, 2, Upset::Hang);
                    stick.give(&bytes, false);
                    let data = if way == Way::Send { &bytes[..] } else { &[] };
                    let server = world.server_of(other);
                    server.order(9, task(way, 9_000), data, 2_000);
                }
                computer.run(100);
                computer.get().server_of(service).order(7, order, &[], 100);
                type_for(&mut computer, 1_000);
                assert!(computer.get().server_of(service).is_idle(), "{name}");
                if service == Disks && order == Task::PassOn {
                    // The other server has it already, but works on something else.
                    assert_eq!(computer.get().server.models(), [7, 9], "{name}");
                }
                computer.service = other;
                let done = computer.finish_order(2_000);
                assert_eq!(done.ending, Ending::TookTooLong, "{name}");
                assert!((2_000 * MS..4_100 * MS).contains(&done.time), "{name}");
                let done = computer.order(9, Task::Reset, &[], 2_000);
                assert_eq!(done.ending, Ending::Worked, "{name}");
                stick(&mut computer.get(), &[6]).calm();
                check_at(&mut computer, other, &[6], 9);
                assert_eq!(resets(&computer, &[6]), 1, "{name}");
            }
        }
    }
}

/// "`no`: never connect to that." Whatever happens at the other server, and also if `usb-disks` runs.
#[test]
fn without_the_setting() {
    for speed in SPEEDS {
        let port = port_for(speed);
        let mut computer = crate::devices::with_keyboard();
        computer.get().disks.start();
        for (round, order) in [Task::PassOn, Task::Forget, Task::Reset]
            .into_iter()
            .enumerate()
        {
            computer.service = Devices;
            computer.plug_stick(&[port], Device::stick(speed, 7));
            assert_eq!(resets(&computer, &[port]), 1, "in round {round}");
            check_stick(&mut computer, &[port], 7);
            computer.get().server.order(7, order, &[], 2_000);
            computer.run(3_000);
            computer.get().server.end();
            computer.run(1_500);
            computer.get().server.start();
            computer.run(3_000);
            computer.pull(&[port]);
            computer.run(500);
        }
        computer.get().server.refused = vec![8];
        computer.plug(&[port], Device::stick(speed, 8));
        computer.run(5_000);
        let world = computer.get();
        assert_eq!(world.disks.attempts, []);
        assert_eq!(world.disks.news, []);
        let services = world.watch.offers.iter().map(|offer| offer.who.0);
        assert!(services.eq([Devices; 5]), "{:?}", world.watch.offers);
    }
}
