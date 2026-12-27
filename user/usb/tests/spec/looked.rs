//! When the driver tells `usb-disks` that it has looked at everything that was there at the start.
//! `Watch::check_looked` stops the test if that comes too early. The tests here lead to the bad
//! moments, and check that it comes at all, once, and not later than it has to.

use protocol::Error;
use protocol::usb_devices::{Ending, Task};
use usb::End;
use usb::Service::{Devices, Disks};

use crate::bus::Training::{Compliance, Inactive, Unfinished};
use crate::bus::{Device, MS, Place, Port, Reply, Speed, Step, configuration, interface};
use crate::controller::{Before, Firmware, Shape, Trouble, Ways};
use crate::devices::type_for;
use crate::offers::SPEEDS;
use crate::orders::{stick, task};
use crate::server::News;
use crate::stick::{Way, pattern};
use crate::two_offers::{check_at, offers};
use crate::world::{Computer, World};

const SECOND: u64 = 1_000 * MS;

/// A computer with both servers that does not run yet.
fn new(shape: Shape) -> Computer {
    let mut computer = Computer::new(shape);
    computer.get().settings.disks = true;
    computer.get().disks.start();
    computer.service = Disks;
    computer
}

/// When the driver has said that it has looked.
fn looked(world: &World) -> Option<u64> {
    let mut news = world
        .disks
        .news
        .iter()
        .filter(|(_, news)| *news == News::Looked);
    let first = news.next().map(|(at, _)| *at);
    assert!(news.next().is_none(), "\"a driver calls it once\"");
    first
}

/// When the second began that has to pass in any case.
fn begun(world: &World) -> u64 {
    let ports = world.controller.bus.ports.values();
    ports.filter_map(Port::begun).max().unwrap()
}

/// Waits for `looked`, and returns when it came.
fn wait(computer: &mut Computer, limit: u64) -> u64 {
    computer.run_until(limit, |world| looked(world).is_some());
    looked(&computer.get()).unwrap()
}

/// Lets time pass, in which it must not come again. The server on paper stops the test otherwise.
fn check_once(computer: &mut Computer) {
    computer.run(30_000);
}

/// Checks that it has come "as soon as all of this is so": not long after the second is over, and at
/// once after the last thing for which it had to wait.
fn check_soon(computer: &Computer, last: u64, name: &str) {
    let world = computer.get();
    let at = looked(&world).unwrap();
    let second = begun(&world) + SECOND;
    // "A pause always has its full time, and never more than twice that."
    let limit = (second + SECOND).max(last) + 40 * MS;
    assert!(at <= limit, "{name}: at {at}, and not until {limit}");
}

/// "1 second has passed since the power of the last port was switched on". Without any device, too.
#[test]
fn an_empty_computer() {
    for has_power in [true, false] {
        for firmware in [Firmware::Unknown, Firmware::LetsGo(700 * MS)] {
            for (ports, usb2, usb3) in [
                (8, vec![(1, 4)], vec![(5, 4)]),
                (1, vec![(1, 1)], vec![]),
                (30, vec![(1, 14), (27, 4)], vec![(15, 12)]),
            ] {
                let mut computer = new(Shape {
                    has_power,
                    firmware,
                    ports,
                    usb2,
                    usb3,
                    ..Shape::default()
                });
                computer.start().unwrap();
                wait(&mut computer, 3_000);
                check_soon(&computer, 0, "nothing");
                assert_eq!(computer.news(), [News::Looked]);
                computer.run(30_000);
                assert_eq!(computer.news(), []);
                assert_eq!(computer.get().server.attempts, []);
            }
        }
    }
}

/// All kinds of devices at the ports of the controller. Each stick was offered before.
#[test]
fn devices_at_the_controller() {
    let mut computer = new(Shape {
        ports: 12,
        usb2: vec![(1, 8)],
        usb3: vec![(9, 4)],
        ..Shape::default()
    });
    computer.get().disks.refused = vec![22];
    computer.plug(&[1], Device::keyboard());
    computer.plug(&[2], Device::stick(Speed::High, 21));
    computer.plug(&[3], Device::stick(Speed::Full, 22));
    // Neither a hub nor a device with storage.
    let mut other = Device::new(Speed::High, [255, 0, 0], 64, (1, 2));
    other.configuration = configuration(1, 1, &[interface(0, 0, [255, 0, 0])]);
    computer.plug(&[4], other);
    computer.plug(&[5], Device::hub(Speed::High, 4));
    computer.plug(&[11], Device::stick(Speed::Super(4), 23));
    computer.start().unwrap();
    let at = wait(&mut computer, 6_000);
    {
        let world = computer.get();
        let models = world.watch.offers.iter().map(|offer| offer.model);
        let mut models: Vec<u16> = models.collect();
        models.sort_unstable();
        assert_eq!(models, [21, 22, 22, 23]);
        assert!(world.watch.offers.iter().all(|offer| offer.at < at));
    }
    assert!(computer.is_in_use(&[5]));
    check_soon(&computer, 0, "many");
    computer.check_keyboard(&[1]);
    check_once(&mut computer);
}

/// "… also of each hub that it has found." Hubs behind hubs, up to 5, whose ports need up to 510 ms
/// for their power, and a stick behind the last one.
#[test]
fn sticks_behind_hubs() {
    for depth in 1..=5 {
        for power_good in [0, 50, 255] {
            for speed in [Speed::Full, Speed::High] {
                let mut computer = new(Shape::default());
                let mut place = vec![2];
                for _ in 0..depth {
                    let mut hub = Device::hub(speed, 3);
                    hub.as_hub().power_good = power_good;
                    computer.plug(&place, hub);
                    place.push(3);
                }
                computer.plug(&place, Device::stick(Speed::Full, 7));
                computer.plug(&[1], Device::keyboard());
                computer.start().unwrap();
                let name = format!("{depth}, {power_good}, {speed:?}");
                let at = wait(&mut computer, 14_000);
                let offered = computer.get().watch.offers[0].at;
                assert!(offered < at, "{name}");
                check_soon(&computer, offered, &name);
                check_at(&mut computer, Disks, &place, 7);
                computer.check_keyboard(&[1]);
                check_once(&mut computer);
            }
        }
    }
}

/// A stick that works only at the second or third attempt, or never. "**A device that has failed all 3
/// attempts keeps the driver from calling it** […]. As soon as somebody pulls the device out, it does
/// not count any more."
#[test]
fn sticks_that_need_several_attempts() {
    for speed in SPEEDS {
        for step in [
            Step::Address,
            Step::First8,
            Step::Description,
            Step::Configuration,
            Step::Configure,
        ] {
            for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
                for count in 1..=3 {
                    for is_behind in [false, true] {
                        let is_super = matches!(speed, Speed::Super(_));
                        if is_behind && is_super {
                            continue;
                        }
                        let name = format!("{speed:?}, {step:?}, {reply:?}, {count}, {is_behind}");
                        let mut computer = new(Shape::default());
                        let mut place = vec![if is_super { 6 } else { 3 }];
                        if is_behind {
                            computer.plug(&place, Device::hub(Speed::High, 4));
                            place.push(2);
                        }
                        let stick = Device::stick(speed, 7).fails(step, count, reply.clone());
                        computer.plug(&place, stick);
                        computer.start().unwrap();
                        if count == 3 {
                            computer.run(20_000);
                            assert_eq!(looked(&computer.get()), None, "{name}");
                            assert!(computer.get().watch.offers.is_empty(), "{name}");
                            computer.pull(&place);
                            // "It also begins anew when a device disappears that is still open."
                            let last = computer.get().now + SECOND + 300 * MS;
                            wait(&mut computer, 3_000);
                            check_soon(&computer, last, &name);
                            continue;
                        }
                        let at = wait(&mut computer, 17_000);
                        let offered = computer.get().watch.offers[0].at;
                        assert!(offered <= at, "{name}: {offered} and {at}");
                        check_soon(&computer, offered, &name);
                    }
                }
            }
        }
    }
}

/// "… unless the driver has read before that it is neither a hub nor a device with storage." A keyboard that fails
/// after its configuration does not hold the call back, and one that fails before does. So does a hub
/// at any step, because a stick can be behind it.
#[test]
fn other_devices_that_fail() {
    let keyboard = |step, reply: &Reply| Device::keyboard().fails(step, 9, reply.clone());
    let hub = |step, reply: &Reply| Device::hub(Speed::High, 4).fails(step, 9, reply.clone());
    for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
        for (name, device, is_known) in [
            ("address", keyboard(Step::Address, &reply), false),
            ("start", keyboard(Step::First8, &reply), false),
            ("description", keyboard(Step::Description, &reply), false),
            (
                "configuration",
                keyboard(Step::Configuration, &reply),
                false,
            ),
            ("configure", keyboard(Step::Configure, &reply), true),
            ("protocol", keyboard(Step::Protocol, &reply), true),
            ("start of a hub", hub(Step::First8, &reply), false),
            (
                "configuration of a hub",
                hub(Step::Configuration, &reply),
                false,
            ),
            ("configure a hub", hub(Step::Configure, &reply), false),
            (
                "description of a hub",
                hub(Step::HubDescription, &reply),
                false,
            ),
            // The steps on the page end before this one, so nothing says how often the driver asks.
            // A hub that works after some time is looked at like any other.
            (
                "power of a hub",
                Device::hub(Speed::High, 4).fails(Step::PortPower, 1_000, reply.clone()),
                false,
            ),
        ] {
            let name = format!("{name}, {reply:?}");
            let mut computer = new(Shape::default());
            computer.plug(&[3], device);
            computer.plug(&[2], Device::stick(Speed::High, 7));
            computer.start().unwrap();
            if is_known {
                wait(&mut computer, 18_000);
            } else {
                computer.run(25_000);
                assert_eq!(looked(&computer.get()), None, "{name}");
                // "The log says which port it is, and why."
                let is_line = |line: &str| line.starts_with("WARN usb/1: port 3: ");
                let has_line = computer.get().lines.iter().any(|(_, line)| is_line(line));
                assert!(has_line, "{name}");
                computer.pull(&[3]);
                // "It also begins anew when a device disappears that is still open."
                let last = computer.get().now + SECOND + 300 * MS;
                wait(&mut computer, 3_000);
                check_soon(&computer, last, &name);
            }
            check_at(&mut computer, Disks, &[2], 7);
        }
    }
}

/// A device that fails its first two attempts as something unknown, and is read in the third one.
/// What the driver has read counts, also if it reads something wrong first.
#[test]
fn a_keyboard_that_is_read_late() {
    let device = Device::keyboard()
        .fails(Step::First8, 1, Reply::Silent)
        .fails(Step::Configuration, 1, Reply::Stall)
        .fails(Step::Protocol, 9, Reply::Hang);
    let mut computer = new(Shape::default());
    computer.plug(&[3], device);
    computer.start().unwrap();
    wait(&mut computer, 12_000);
}

/// "There can be up to 5 hubs one behind the other […]. A device behind more is ignored." Nobody has
/// read what is there, so it could be the right stick.
#[test]
fn a_device_behind_too_many_hubs() {
    let mut computer = new(Shape::default());
    let mut place = vec![2];
    for _ in 0..6 {
        computer.plug(&place, Device::hub(Speed::High, 3));
        place.push(3);
    }
    computer.start().unwrap();
    computer.run(20_000);
    assert_eq!(looked(&computer.get()), None);
    // Now only the 5 are left.
    computer.pull(&place[..6]);
    wait(&mut computer, 3_000);
}

/// One device after the other gets ready, so a stick can wait for many others that hang.
#[test]
fn a_stick_that_waits_for_others() {
    let mut computer = new(Shape::default());
    for port in 1..=3 {
        let device = Device::keyboard().fails(Step::Protocol, 9, Reply::Hang);
        computer.plug(&[port], device);
    }
    computer.plug(&[4], Device::stick(Speed::High, 7));
    computer.plug(
        &[8],
        Device::stick(Speed::Super(4), 8).fails(Step::Configure, 2, Reply::Hang),
    );
    computer.start().unwrap();
    let at = wait(&mut computer, 60_000);
    let world = computer.get();
    assert_eq!(world.watch.offers.len(), 2);
    assert!(world.watch.offers.iter().all(|offer| offer.at < at));
    let lines = world.lines.iter();
    let failed = lines.filter(|(_, line)| line.contains("does not work"));
    assert_eq!(failed.count(), 3);
}

/// "For a port of USB 3 whose connection fails, that means after the 3 quick resets."
#[test]
fn connections_that_fail() {
    for failure in [Compliance, Inactive] {
        for count in [1, 2, 3, 50] {
            for has_other in [false, true] {
                let name = format!("{failure:?}, {count}, {has_other}");
                let mut computer = new(Shape::default());
                let trainings = vec![failure; count];
                let bad = Device::stick(Speed::Super(4), 7).trains(&trainings);
                computer.plug(&[6], bad);
                if has_other {
                    computer.plug(&[4], Device::stick(Speed::High, 8));
                }
                computer.start().unwrap();
                let at = wait(&mut computer, 25_000);
                let world = computer.get();
                let mut offers = world.watch.offers.iter();
                let offer = offers.find(|offer| offer.model == 7);
                if count <= 3 {
                    let offer = offer.unwrap_or_else(|| panic!("{name}: not offered"));
                    assert!(offer.at < at, "{name}");
                    // "`stick-disk`" has 20 seconds for everything, so this must be soon.
                    assert!(at < 12 * SECOND, "{name}: at {at}");
                }
                let resets = &world.controller.bus.ports[&vec![6]].resets;
                assert!(count < 50 || resets.iter().filter(|(when, _)| *when < at).count() >= 2);
            }
        }
    }
}

/// A port of USB 3 can also show a device, and never enable it. That is a device that has failed.
#[test]
fn devices_of_usb3_that_never_work() {
    for count in [1, 2, 3, 50] {
        let mut computer = new(Shape::default());
        let bad = Device::stick(Speed::Super(4), 7).trains(&vec![Unfinished; count]);
        computer.plug(&[6], bad);
        computer.start().unwrap();
        computer.run(20_000);
        let is_offered = !computer.get().watch.offers.is_empty();
        assert_eq!(looked(&computer.get()).is_some(), is_offered, "{count}");
        assert!(is_offered || count > 1, "{count}");
        assert!(!is_offered || count < 50, "{count}");
        if !is_offered {
            computer.pull(&[6]);
            wait(&mut computer, 3_000);
        }
    }
}

/// A hub of USB 3 is at both halves of a hole. The driver switches one of them off. That must not
/// keep it from ever saying that it has looked.
#[test]
fn a_hub_of_usb3() {
    for has_first in [true, false] {
        let mut computer = new(Shape::default());
        if has_first {
            computer.plug(&[2], Device::hub(Speed::High, 4));
            computer.plug(&[2, 1], Device::stick(Speed::High, 7));
        }
        // Without its other half, the port is switched on again after a second, and so on.
        computer.plug(&[6], Device::super_hub());
        computer.start().unwrap();
        if has_first {
            let at = wait(&mut computer, 9_000);
            assert!(computer.get().watch.offers[0].at < at);
            assert!(!computer.get().controller.bus.ports[&vec![6]].has_power());
            check_once(&mut computer);
        } else {
            // The page does not say what this means for `looked`. It must only not come too early.
            computer.run(20_000);
            looked(&computer.get());
        }
    }
}

/// "The second begins anew whenever the driver switches off the USB 3 half of a hub […]: only then do
/// the devices there move to the USB 2 half, and they need time for it." So the hub can come there up
/// to a second later, and the stick behind it still counts.
#[test]
fn a_hub_that_moves_to_the_other_half() {
    for comes_late in [false, true] {
        for time in [1, 100, 300, 500, 700, 900, 980] {
            let name = format!("{comes_late}, {time}");
            let mut computer = new(Shape::default());
            if !comes_late {
                computer.plug(&[6], Device::super_hub());
            }
            computer.start().unwrap();
            if comes_late {
                // So that the driver finds it shortly before the first second is over.
                computer.run(800);
                computer.plug(&[6], Device::super_hub());
            }
            computer.run_until(2_000, |world| {
                !world.controller.bus.ports[&vec![6]].has_power()
            });
            let off = computer.get().now;
            computer.run(time);
            assert_eq!(looked(&computer.get()), None, "{name}: too early");
            computer.plug(&[2], Device::hub(Speed::High, 4));
            computer.plug(&[2, 3], Device::stick(Speed::High, 7));
            let at = wait(&mut computer, 6_000);
            assert!(at >= off + SECOND - MS, "{name}");
            let offered = computer.get().watch.offers.first().map(|offer| offer.at);
            assert!(offered.is_some_and(|offered| offered < at), "{name}");
            check_soon(&computer, offered.unwrap(), &name);
        }
    }
}

/// "… or when a port of USB 3 gives up", after its three quick resets. The stick then moves to the
/// other half of the same hole.
#[test]
fn a_stick_that_moves_to_the_other_half() {
    for failure in [Compliance, Inactive] {
        for time in [1, 100, 300, 500, 700, 900, 980] {
            let name = format!("{failure:?}, {time}");
            let mut computer = new(Shape::default());
            let bad = Device::stick(Speed::Super(4), 7).trains(&[failure; 50]);
            computer.plug(&[6], bad);
            computer.start().unwrap();
            computer.run_until(9_000, |world| {
                world.controller.bus.ports[&vec![6]].gave_up.is_some()
            });
            let end = computer.get().now;
            computer.run(time);
            assert_eq!(looked(&computer.get()), None, "{name}: too early");
            computer.pull(&[6]);
            computer.plug(&[2], Device::stick(Speed::High, 8));
            let at = wait(&mut computer, 4_000);
            assert!(at >= end + SECOND - MS, "{name}");
            let offered = computer.get().watch.offers.first().map(|offer| offer.at);
            assert!(offered.is_some_and(|offered| offered < at), "{name}");
        }
    }
}

/// "A device that arrives before this call counts as there at the start, also if somebody has plugged
/// it in a moment before."
#[test]
fn devices_that_come_late() {
    // Its first change can take 256 ms to come from a hub, and the port tells it at once.
    let cases: [(Place, Speed, u64); 4] = [
        (vec![3], Speed::Full, 2 * MS),
        (vec![3], Speed::High, 2 * MS),
        (vec![6], Speed::Super(4), 16 * MS),
        (vec![2, 4], Speed::High, 262 * MS),
    ];
    for (place, speed, grace) in cases {
        let mut early = 0;
        let mut late = 0;
        let times = (0..2_300).step_by(37).chain(985..1_015).chain(1_985..2_015);
        for time in times {
            let mut computer = new(Shape::default());
            if place.len() > 1 {
                computer.plug(&[2], Device::hub(Speed::High, 4));
            }
            computer.start().unwrap();
            computer.run(time);
            let plugged = computer.get().now;
            computer.plug(&place, Device::stick(speed, 7));
            computer.run(4_000);
            let world = computer.get();
            let at = looked(&world).expect("it is late");
            let offered = world.watch.offers[0].at;
            let name = format!("{place:?} at {plugged}, offered at {offered}, looked at {at}");
            if plugged + grace < at {
                assert!(offered < at, "{name}");
                early += 1;
            } else {
                late += 1;
            }
        }
        assert!(early > 10 && late > 5, "{place:?}: {early}, {late}");
    }
}

/// Sticks that come one after the other. As long as the next one is there before the last one is
/// done, all of them count.
#[test]
fn one_after_the_other() {
    let mut computer = new(Shape::default());
    computer.start().unwrap();
    computer.run(900);
    for (port, model) in [(1, 11), (2, 12), (3, 13), (4, 14)] {
        computer.plug(&[port], Device::stick(Speed::High, model));
        computer.run(150);
    }
    let at = wait(&mut computer, 3_000);
    let world = computer.get();
    assert_eq!(world.watch.offers.len(), 4);
    assert!(world.watch.offers.iter().all(|offer| offer.at < at));
}

/// Somebody pulls out a device while the driver gets it ready, or a hub with a stick behind it. Then
/// nobody waits for it any more.
#[test]
fn devices_that_go_before() {
    for time in (50..1_900).step_by(50) {
        for is_hub in [false, true] {
            for hangs in [false, true] {
                let mut computer = new(Shape::default());
                let mut stick = Device::stick(Speed::High, 7);
                if hangs {
                    stick = stick.fails(Step::Configuration, 9, Reply::Hang);
                }
                if is_hub {
                    computer.plug(&[3], Device::hub(Speed::High, 4));
                    computer.plug(&[3, 4], stick);
                } else {
                    computer.plug(&[3], stick);
                }
                computer.start().unwrap();
                computer.run(time);
                computer.pull(&[3]);
                let pulled = computer.get().now;
                wait(&mut computer, 4_000);
                // A request that hangs can go on for a second, and giving it up takes a while too.
                let last = pulled + 1_300 * MS;
                check_soon(&computer, last, &format!("{time}, {is_hub}, {hangs}"));
                check_once(&mut computer);
            }
        }
    }
}

/// "Has been offered" is enough. What the server does with it then does not matter, and neither how
/// long the stick takes to get ready for the other one.
#[test]
fn a_stick_that_is_passed_on_before() {
    for order in [Task::PassOn, Task::Forget] {
        for hangs in [false, true] {
            let name = format!("{order:?}, {hangs}");
            let mut computer = new(Shape::default());
            let mut stick = Device::stick(Speed::High, 7);
            if hangs {
                stick = stick.fails_later(Step::First8, 1, 9, Reply::Hang);
            }
            computer.plug(&[3], stick);
            computer.get().disks.order(7, order, &[], 1_000);
            computer.start().unwrap();
            wait(&mut computer, 20_000);
            let offered = computer.get().watch.offers[0].at;
            check_soon(&computer, offered, &name);
            computer.run(15_000);
            let count = computer.get().server.models().len();
            assert_eq!(
                count,
                usize::from(order == Task::PassOn && !hangs),
                "{name}"
            );
        }
    }
}

/// A transfer goes on for `usb-disks`, or for the other server, when it is time.
#[test]
fn while_a_stick_works() {
    for service in [Disks, Devices] {
        let mut computer = new(Shape::default());
        computer.plug(&[1], Device::keyboard());
        computer.plug(&[3], Device::stick(Speed::High, 7));
        if service == Devices {
            computer.get().disks.refused = vec![7];
        }
        let bytes = pattern(1, 65_536);
        {
            let world = &mut *computer.get();
            // It needs 5 seconds.
            stick(world, &[3]).pause = 5_000 * MS / 128;
            let send = task(Way::Send, 65_536);
            world.server_of(service).order(7, send, &bytes, 9_000);
        }
        computer.start().unwrap();
        wait(&mut computer, 3_000);
        check_soon(&computer, 0, "it still works");
        assert!(computer.get().server_of(service).working().is_some());
        type_for(&mut computer, 2_000);
        computer.service = service;
        computer.get().server_of(service).news.clear();
        let done = computer.finish_order(5_000);
        assert_eq!((done.ending, done.bytes), (Ending::Worked, 65_536));
        assert!(stick(&mut computer.get(), &[3]).take() == bytes);
    }
}

/// Slow events, a slow program, and a processor whose counter stands still while it sleeps.
#[test]
fn slow_computers() {
    for (port_delay, delay) in [(0, 0), (40, 0), (0, 3), (300, 5)] {
        for lag in [0, 25] {
            for is_steady in [false, true] {
                let mut computer = new(Shape::default());
                {
                    let mut world = computer.get();
                    world.controller.trouble = Trouble {
                        port_delay: port_delay * MS,
                        delay: delay * MS,
                        ..Trouble::default()
                    };
                    world.is_steady = is_steady;
                    world.lag = lag * MS;
                }
                computer.plug(&[2], Device::hub(Speed::High, 4));
                computer.plug(&[2, 2], Device::stick(Speed::Full, 7));
                computer.plug(
                    &[4],
                    Device::stick(Speed::High, 8).fails(Step::Address, 2, Reply::Stall),
                );
                computer.start().unwrap();
                let at = wait(&mut computer, 14_000);
                let world = computer.get();
                assert_eq!(world.watch.offers.len(), 2);
                assert!(world.watch.offers.iter().all(|offer| offer.at < at));
            }
        }
    }
}

/// "Error: […] It has called `looked` before". And without `usb-disks`, or after its end, there is
/// nobody to tell it.
#[test]
fn nobody_to_tell() {
    // `disks=no`.
    let mut computer = Computer::started();
    computer.get().disks.start();
    computer.run(20_000);
    assert_eq!(computer.get().disks.attempts, []);
    // It has ended before.
    for time in [10, 400, 900, 990] {
        let mut computer = new(Shape::default());
        computer.plug(&[3], Device::stick(Speed::High, 7));
        computer.start().unwrap();
        computer.run(time);
        let is_known = computer.get().disks.is_connected;
        computer.get().disks.end();
        computer.run(5);
        if is_known {
            // The driver must not ask this one.
            computer.get().disks.start();
        }
        computer.run(10_000);
        assert_eq!(looked(&computer.get()), None, "after {time} ms");
        assert_eq!(computer.get().server.models(), [7]);
        check_at(&mut computer, Devices, &[3], 7);
    }
}

fn unusable() -> [Shape; 4] {
    [
        Shape {
            ways: Ways::None,
            ..Shape::default()
        },
        Shape {
            scratchpad: 129,
            ..Shape::default()
        },
        Shape {
            page_sizes: 2,
            ..Shape::default()
        },
        Shape {
            ways: Ways::None,
            before: Before::Running,
            firmware: Firmware::Stays,
            ..Shape::default()
        },
    ]
}

/// "**A driver that cannot use its controller** never calls it, because nobody knows what is connected
/// there. It connects to `usb-disks` and ends, so that `stick-disk` decides at once." It ends "with
/// the code 2, and has changed nothing".
#[test]
fn a_controller_that_cannot_be_used() {
    for shape in unusable() {
        let mut computer = new(shape.clone());
        computer.plug(&[3], Device::stick(Speed::High, 7));
        assert_eq!(computer.start(), Err(End::Unusable));
        assert_eq!(computer.news(), [], "nobody has looked");
        {
            let world = computer.get();
            assert_eq!(world.disks.attempts.len(), 1);
            assert!(
                world.disks.is_connected,
                "it hears of the end of its client"
            );
            assert_eq!(world.server.attempts, []);
            assert_eq!(world.controller.writes, 0, "it has changed a register");
        }

        // `disks=no`: nobody is told.
        let mut computer = Computer::new(shape.clone());
        computer.get().disks.start();
        assert_eq!(computer.start(), Err(End::Unusable));
        assert_eq!(computer.get().disks.attempts, []);

        // The server is not there, or refuses. The code stays the same.
        for is_there in [false, true] {
            let mut computer = new(shape.clone());
            if is_there {
                computer.get().disks.refuses = Some(Error::LimitReached);
            } else {
                computer.get().disks.end();
            }
            assert_eq!(computer.start(), Err(End::Unusable), "{is_there}");
            assert_eq!(computer.get().disks.attempts.len(), 1);
            assert_eq!(computer.get().controller.writes, 0);
        }
    }
}

/// "With `reset=yes`, it leaves this step out." So nobody hears of it, and the reset takes place.
#[test]
fn only_a_reset() {
    for shape in unusable().into_iter().chain([Shape::default()]) {
        let mut computer = new(shape);
        computer.get().settings.reset = true;
        let end = computer.start().unwrap_err();
        assert_eq!(end, End::Done);
        assert_eq!(computer.get().disks.attempts, []);
    }
}

/// A controller that breaks was perhaps the one with the right stick, and nobody has looked at its
/// ports. So the driver must not say that it has. "A driver ends without having said that it has
/// looked" is something that `stick-disk` knows.
#[test]
fn a_controller_that_breaks() {
    let mut computer = new(Shape::default());
    computer.get().controller.trouble.never_gets_ready = true;
    assert_eq!(computer.start(), Err(End::Broken));
    assert_eq!(looked(&computer.get()), None);
    for time in [0, 100, 300, 700, 980] {
        for is_gone in [false, true] {
            let mut computer = new(Shape::default());
            computer.plug(&[3], Device::stick(Speed::High, 7));
            computer.start().unwrap();
            computer.run(time);
            {
                let mut world = computer.get();
                if is_gone {
                    world.controller.is_gone = true;
                } else {
                    world.controller.break_down(true);
                }
                world.signals.interrupt = true;
            }
            assert_eq!(computer.try_run(5_000), Err(End::Broken));
            assert_eq!(looked(&computer.get()), None, "after {time} ms");
        }
    }
}

/// "There is room for 16 keyboards, hubs and sticks together. Further ones are ignored until another
/// one is gone". Such a stick was not offered, and has not failed. It could be a copy of the one with
/// `/home`, so the driver may not say that it has looked.
#[test]
fn a_full_computer() {
    let mut computer = new(Shape {
        ports: 20,
        usb2: vec![(1, 20)],
        usb3: Vec::new(),
        ..Shape::default()
    });
    for port in 1..=18 {
        computer.plug(&[port], Device::stick(Speed::High, u16::from(port)));
    }
    computer.start().unwrap();
    computer.run(30_000);
    assert_eq!(looked(&computer.get()), None, "two are missing");
    assert_eq!(offers(&computer.get()).len(), 16);
    computer.pull(&[3]);
    computer.run(2_000);
    assert_eq!(looked(&computer.get()), None, "one is missing");
    computer.pull(&[5]);
    wait(&mut computer, 3_000);
    assert_eq!(offers(&computer.get()).len(), 18);
}
