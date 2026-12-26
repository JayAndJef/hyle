//! Orders of both servers at the same time: "If both servers have an order, `usb` carries them out at
//! the same time, each with a buffer and a time limit of its own."

use protocol::usb_devices::{Ending, Task};
use usb::Service::{self, Devices, Disks};

use crate::bus::{Device, Fault, MS, Reply, Speed, Step};
use crate::devices::type_for;
use crate::offers::SPEEDS;
use crate::orders::{stick, task};
use crate::server::{Done, News};
use crate::stick::{Store, Upset, Way, command, pattern};
use crate::two_offers::{check_at, give, news_of, with_both};
use crate::world::Computer;

const WAYS: [Way; 2] = [Way::Send, Way::Receive];

/// The ports for two sticks of any speed, which differ.
fn ports(first: Speed, second: Speed) -> [u8; 2] {
    let is_super = |speed| matches!(speed, Speed::Super(_));
    [
        if is_super(first) { 6 } else { 2 },
        if is_super(second) { 7 } else { 3 },
    ]
}

/// A computer in which `usb-disks` has the stick 7 at port 2, and `usb-devices` the stick 9 at port 3.
fn with_two() -> Computer {
    let mut computer = with_both();
    give(&mut computer, Disks, 2, Speed::High, 7);
    give(&mut computer, Devices, 3, Speed::High, 9);
    news_of(&mut computer, Disks);
    news_of(&mut computer, Devices);
    computer
}

/// The number of the stick, and its port, in [`with_two`].
fn stick_of(service: Service) -> (u16, u8) {
    match service {
        Disks => (7, 2),
        Devices => (9, 3),
    }
}

/// Lets a server order a transfer of these bytes.
fn begin(
    computer: &Computer,
    service: Service,
    (model, port): (u16, u8),
    way: Way,
    bytes: &[u8],
    milliseconds: u32,
) {
    let world = &mut *computer.get();
    if way == Way::Receive {
        stick(world, &[port]).give(bytes, false);
    }
    let data = if way == Way::Send { bytes } else { &[] };
    let task = task(way, bytes.len() as u64);
    let server = world.server_of(service);
    server.order(model, task, data, milliseconds);
}

fn dones(news: &[News]) -> Vec<Done> {
    let dones = news.iter().filter_map(|news| match news {
        News::Done(done) => Some(done.clone()),
        _ => None,
    });
    dones.collect()
}

/// Both work at once, with all speeds and in all directions, and each one gets its own bytes. The
/// watch looks at each packet.
#[test]
fn both_at_once() {
    for first in SPEEDS {
        for second in SPEEDS {
            for (one, two) in WAYS.into_iter().flat_map(|way| WAYS.map(|two| (way, two))) {
                let name = format!("{first:?} {one:?}, {second:?} {two:?}");
                let ports = ports(first, second);
                let mut computer = with_both();
                give(&mut computer, Disks, ports[0], first, 7);
                give(&mut computer, Devices, ports[1], second, 9);
                let bytes = [pattern(1, 65_536), pattern(2, 50_001)];
                for port in ports {
                    let world = &mut *computer.get();
                    let stick = stick(world, &[port]);
                    // One second for 65,536 bytes.
                    stick.pause = 1_000 * MS * stick.sending.packet as u64 / 65_536;
                    stick.take();
                }
                begin(&computer, Disks, (7, ports[0]), one, &bytes[0], 9_000);
                begin(&computer, Devices, (9, ports[1]), two, &bytes[1], 9_000);
                type_for(&mut computer, 500);
                {
                    let world = computer.get();
                    assert!(world.disks.working().is_some(), "{name}");
                    assert!(world.server.working().is_some(), "{name}");
                }
                type_for(&mut computer, 700);
                for (service, way, bytes, port) in [
                    (Disks, one, &bytes[0], ports[0]),
                    (Devices, two, &bytes[1], ports[1]),
                ] {
                    let done = &dones(&news_of(&mut computer, service))[..];
                    let [done] = done else {
                        panic!("{name}: {} orders of {service:?}", done.len());
                    };
                    assert_eq!(done.ending, Ending::Worked, "{name}");
                    assert_eq!(done.bytes, bytes.len() as u64, "{name}");
                    let sent = stick(&mut computer.get(), &[port]).take();
                    let moved = if way == Way::Send { &sent } else { &done.data };
                    assert!(moved == bytes, "{name}: other bytes of {service:?}");
                }
            }
        }
    }
}

/// Hundreds of orders of all sizes, one after the other at each server, and never in step.
#[test]
fn many_orders() {
    for (first, second) in [(0, 0), (3, 0), (0, 2), (1, 7)] {
        let mut computer = with_two();
        computer.get().disks.delay = first * MS;
        computer.get().server.delay = second * MS;
        let sizes = [
            1, 31, 512, 513, 4_096, 13, 65_536, 1_023, 36, 16_384, 16_385,
        ];
        let mut sent = [Vec::new(), Vec::new()];
        let mut came = [Vec::new(), Vec::new()];
        for round in 0..110 {
            for (index, service) in [Disks, Devices].into_iter().enumerate() {
                let size = sizes[(round * (index + 2) + index) % sizes.len()];
                let way = WAYS[(round / (index + 1)) % 2];
                let bytes = pattern(2 * round + index, size);
                begin(&computer, service, stick_of(service), way, &bytes, 2_000);
                let list = if way == Way::Send {
                    &mut sent
                } else {
                    &mut came
                };
                list[index].extend(bytes);
            }
        }
        type_for(&mut computer, 300);
        computer.run_until(20_000, |world| {
            world.disks.is_idle() && world.server.is_idle()
        });
        for (index, service) in [Disks, Devices].into_iter().enumerate() {
            let dones = dones(&news_of(&mut computer, service));
            assert_eq!(dones.len(), 110);
            assert!(dones.iter().all(|done| done.ending == Ending::Worked));
            let all: Vec<u8> = dones.into_iter().flat_map(|done| done.data).collect();
            assert!(all == came[index], "what {service:?} has got");
            let port = stick_of(service).1;
            let taken = stick(&mut computer.get(), &[port]).take();
            assert!(taken == sent[index], "what the stick of {service:?} got");
        }
    }
}

/// "Each with […] a time limit of its own. So a slow stick at one server never holds up the other
/// one."
#[test]
fn own_limits() {
    for way in WAYS {
        for (first, second) in [(300, 2_000), (2_000, 300), (700, 700), (1_000, 1_001)] {
            // The second order comes at another moment of the first one.
            for pause in [0, 150, 290] {
                let name = format!("{way:?}, {first}, {second}, {pause}");
                let mut computer = with_two();
                for port in [2, 3] {
                    stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                }
                let bytes = pattern(1, 5_000);
                begin(&computer, Disks, (7, 2), way, &bytes, first);
                computer.run(pause);
                begin(&computer, Devices, (9, 3), way, &bytes, second);
                type_for(&mut computer, 4_300);
                for (service, limit) in [(Disks, first), (Devices, second)] {
                    let done = &dones(&news_of(&mut computer, service))[0];
                    assert_eq!(done.ending, Ending::TookTooLong, "{name}");
                    let time = done.time / MS;
                    let limit = u64::from(limit);
                    assert!(
                        (limit..2 * limit + 20).contains(&time),
                        "{name}: {time} ms at {service:?}"
                    );
                }
                // Both clear at the same time, and go on.
                for service in [Disks, Devices] {
                    let (model, port) = stick_of(service);
                    stick(&mut computer.get(), &[port]).calm();
                    let server = computer.get();
                    let mut server = server;
                    let server = server.server_of(service);
                    server.order(model, Task::Reset, &[], 2_000);
                }
                computer.run(500);
                for service in [Disks, Devices] {
                    let done = &dones(&news_of(&mut computer, service))[0];
                    assert_eq!(done.ending, Ending::Worked, "{name}");
                    let (model, port) = stick_of(service);
                    check_at(&mut computer, service, &[port], model);
                }
            }
        }
    }
}

/// One of them hangs for a very long time, and the other one works as if nothing were.
#[test]
fn one_hangs_and_the_other_works() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for way in WAYS {
            for limit in [30_000, u32::MAX] {
                let mut computer = with_two();
                let (model, port) = stick_of(service);
                stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                let bytes = pattern(1, 40_000);
                begin(&computer, service, (model, port), way, &bytes, limit);
                computer.run(50);
                computer.service = other;
                let (model, port) = stick_of(other);
                for round in 0..30 {
                    let done = computer.send(model, &pattern(round, 3_000));
                    assert_eq!(done.ending, Ending::Worked);
                    assert!(done.time < 30 * MS, "{} microseconds", done.time);
                    check_at(&mut computer, other, &[port], model);
                }
                // Its own limit still counts.
                stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                begin(&computer, other, (model, port), way, &bytes, 400);
                type_for(&mut computer, 1_000);
                let last = dones(&computer.news()).pop().unwrap();
                assert_eq!(last.ending, Ending::TookTooLong);
                assert!((400 * MS..820 * MS).contains(&last.time));
                let done = computer.order(model, Task::Reset, &[], 1_000);
                assert_eq!(done.ending, Ending::Worked);
                stick(&mut computer.get(), &[port]).calm();
                check_at(&mut computer, other, &[port], model);
                assert!(computer.get().server_of(service).working().is_some());
                // Another device gets ready meanwhile.
                give(&mut computer, other, 4, Speed::Full, 11);
                check_at(&mut computer, other, &[4], 11);
                // Somebody pulls out the stick that hangs, and its server can go on.
                let port = stick_of(service).1;
                computer.pull(&[port]);
                computer.run(500);
                give(&mut computer, service, port, Speed::High, 12);
                check_at(&mut computer, service, &[port], 12);
                check_at(&mut computer, other, &[4], 11);
            }
        }
    }
}

/// The orders 3 to 5 send requests to the device, which can hang too: "each request to the device may
/// take 1 second". Meanwhile the other server gets its bytes.
#[test]
fn requests_that_hang() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for (order, step) in [
            (Task::Reset, Step::MassReset),
            (Task::Reset, Step::ClearHalt),
            (Task::ClearSending, Step::ClearHalt),
            (Task::ClearReceiving, Step::ClearHalt),
        ] {
            for reply in [Reply::Hang, Reply::Silent, Reply::Stall] {
                let name = format!("{order:?} of {service:?}, {step:?}, {reply:?}");
                let mut computer = with_two();
                let (model, port) = stick_of(service);
                let fault = Fault {
                    step,
                    skip: 0,
                    count: 1,
                    reply: reply.clone(),
                };
                let mut world = computer.get();
                world.controller.bus.device(&[port]).faults.push(fault);
                world.server_of(service).order(model, order, &[], 3_000);
                drop(world);
                computer.service = other;
                let (own, place) = stick_of(other);
                for round in 0..12 {
                    let done = computer.send(own, &pattern(round, 2_000));
                    assert_eq!(done.ending, Ending::Worked, "{name}");
                    assert!(done.time < 30 * MS, "{name}: {}", done.time);
                }
                check_at(&mut computer, other, &[place], own);
                type_for(&mut computer, 3_000);
                assert!(computer.get().server_of(service).is_idle(), "{name}");
                computer.service = service;
                let done = computer.order(model, Task::Reset, &[], 3_000);
                assert_eq!(done.ending, Ending::Worked, "{name}");
                check_at(&mut computer, service, &[port], model);
            }
        }
    }
}

/// Such a request has the time of its own order, and not that of the other server.
#[test]
fn requests_and_the_time_of_the_other_one() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for (order, step) in [
            (Task::Reset, Step::MassReset),
            (Task::ClearSending, Step::ClearHalt),
        ] {
            let mut computer = with_two();
            let bytes = pattern(1, 3_000);
            let (model, port) = stick_of(service);
            // The other order is over soon, and this request takes longer than that, but works.
            stick(&mut computer.get(), &[stick_of(other).1]).upset(Way::Send, 1, Upset::Hang);
            begin(&computer, other, stick_of(other), Way::Send, &bytes, 300);
            let late = Reply::Late(700 * MS, Box::new(Reply::Data(Vec::new())));
            let fault = |reply| Fault {
                step,
                skip: 0,
                count: 1,
                reply,
            };
            let device = |computer: &Computer, reply| {
                let mut world = computer.get();
                let device = world.controller.bus.device(&[port]);
                device.faults.push(fault(reply));
            };
            device(&computer, late);
            computer.service = service;
            let done = computer.order(model, order, &[], 3_000);
            assert_eq!(done.ending, Ending::Worked, "{service:?}, {order:?}");
            assert!(done.time >= 700 * MS);
            // The other order lasts, and this one is over soon.
            computer.get().server_of(other).drop_plans();
            let (own, place) = stick_of(other);
            computer.service = other;
            let done = computer.order(own, Task::Reset, &[], 1_000);
            assert_eq!(done.ending, Ending::Worked);
            stick(&mut computer.get(), &[place]).upset(Way::Send, 1, Upset::Hang);
            begin(&computer, other, (own, place), Way::Send, &bytes, 20_000);
            device(&computer, Reply::Hang);
            computer.service = service;
            let done = computer.order(model, order, &[], 200);
            assert_eq!(done.ending, Ending::TookTooLong, "{service:?}, {order:?}");
            assert!(done.time < 450 * MS, "{} microseconds", done.time);
        }
    }
}

/// Somebody pulls out a stick that hangs, and its server gives an order for its second one at once.
/// The controller can still use the RAM of the first order, if it does not notice that the stick is
/// gone. It stops the test if somebody uses that RAM too early. Meanwhile the other server works.
#[test]
fn the_next_stick_of_the_same_server() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for way in WAYS {
            for delay in [0, 4, 30] {
                let mut computer = with_two();
                give(&mut computer, service, 4, Speed::High, 8);
                {
                    let mut world = computer.get();
                    world.controller.trouble.is_quiet = true;
                    world.controller.trouble.delay = delay * MS;
                }
                let bytes = [1, 2, 3].map(|seed| pattern(seed, 9_000));
                let (model, port) = stick_of(service);
                stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                begin(&computer, service, (model, port), way, &bytes[0], 9_000);
                begin(&computer, service, (8, 4), way, &bytes[1], 1_000);
                computer.run(50);
                for _ in 0..5 {
                    begin(&computer, other, stick_of(other), way, &bytes[2], 1_000);
                }
                computer.pull(&[port]);
                computer.run(2_000);
                let done = dones(&news_of(&mut computer, service));
                assert_eq!(done.len(), 1, "{service:?}, {way:?}, {delay}");
                assert_eq!((done[0].ending, done[0].bytes), (Ending::Worked, 9_000));
                let done = dones(&news_of(&mut computer, other));
                assert_eq!(done.len(), 5);
                assert!(done.iter().all(|done| done.ending == Ending::Worked));
                check_at(&mut computer, service, &[4], 8);
            }
        }
    }
}

/// Both refuse a packet, or do not answer, at the same time or one after the other. Each server hears
/// only of its own stick.
#[test]
fn errors_at_both() {
    let endings = [
        (Upset::Stall, Ending::Refused),
        (Upset::Silent, Ending::LineFailed),
    ];
    for way in WAYS {
        for (first, one) in endings {
            for (second, two) in endings {
                for after in 0..4 {
                    let name = format!("{way:?}, {first:?}, {second:?}, {after}");
                    let mut computer = with_two();
                    let bytes = pattern(1, 5_000);
                    stick(&mut computer.get(), &[2]).upset(way, 2, first);
                    stick(&mut computer.get(), &[3]).upset(way, after, second);
                    begin(&computer, Disks, (7, 2), way, &bytes, 2_000);
                    begin(&computer, Devices, (9, 3), way, &bytes, 2_000);
                    computer.run(200);
                    for (service, ending) in [(Disks, one), (Devices, two)] {
                        let done = &dones(&news_of(&mut computer, service))[0];
                        assert_eq!(done.ending, ending, "{name}: {service:?}");
                    }
                    // Only one of them clears its endpoint, and the other one still stands still.
                    for service in [Devices, Disks] {
                        let (model, port) = stick_of(service);
                        computer.service = service;
                        let done = computer.order(model, Task::Reset, &[], 2_000);
                        assert_eq!(done.ending, Ending::Worked, "{name}");
                        stick(&mut computer.get(), &[port]).calm();
                        check_at(&mut computer, service, &[port], model);
                    }
                }
            }
        }
    }
}

/// Somebody pulls out the stick of one server at every moment of two transfers.
#[test]
fn one_is_pulled_out() {
    for (service, other) in [(Disks, Devices), (Devices, Disks)] {
        for way in WAYS {
            for time in (0..3_000).step_by(170) {
                let mut computer = with_two();
                let bytes = [pattern(1, 60_000), pattern(2, 60_000)];
                begin(&computer, service, stick_of(service), way, &bytes[0], 2_000);
                begin(&computer, other, stick_of(other), way, &bytes[1], 2_000);
                let (model, port) = stick_of(service);
                let now = computer.get().now;
                computer.get().at(now + time, move |world| {
                    world.pull(&[port]);
                });
                computer.run(1_500);
                let done = &dones(&news_of(&mut computer, other))[0];
                assert_eq!(
                    (done.ending, done.bytes),
                    (Ending::Worked, 60_000),
                    "{service:?} after {time}"
                );
                assert!(computer.get().server_of(service).models().is_empty());
                computer.get().server_of(service).refused.clear();
                give(&mut computer, service, port, Speed::High, model);
                check_at(&mut computer, service, &[port], model);
                let (model, port) = stick_of(other);
                check_at(&mut computer, other, &[port], model);
            }
        }
    }
}

/// Sticks that really carry out commands, one at each server. Each one stores what its own server
/// writes, in the same blocks, and nothing else.
#[test]
fn two_sticks_that_store() {
    let mut computer = with_two();
    let content = [pattern(3, 32 * 512), pattern(4, 32 * 512)];
    for (index, service) in [Disks, Devices].into_iter().enumerate() {
        let (model, port) = stick_of(service);
        let world = &mut *computer.get();
        stick(world, &[port]).store = Some(Store::new(64));
        let server = world.server_of(service);
        // Three parts, so that both are at different places most of the time.
        for part in 0..4_u16 {
            let first = usize::from(part) * 8 * 512;
            let data = &content[index][first..first + 8 * 512];
            let write = command(0x2a, 8 * part, 8);
            server.order(model, task(Way::Send, 31), &write, 1_000);
            server.order(model, task(Way::Send, 4_096), data, 1_000);
            server.order(model, task(Way::Receive, 13), &[], 1_000);
        }
        let read = command(0x28, 0, 32);
        server.order(model, task(Way::Send, 31), &read, 1_000);
        server.order(model, task(Way::Receive, 32 * 512), &[], 1_000);
        server.order(model, task(Way::Receive, 13), &[], 1_000);
    }
    computer.run_until(3_000, |world| {
        world.disks.is_idle() && world.server.is_idle()
    });
    for (index, service) in [Disks, Devices].into_iter().enumerate() {
        let dones = dones(&news_of(&mut computer, service));
        assert_eq!(dones.len(), 15);
        assert!(dones[13].data == content[index], "{service:?} reads");
        let world = &mut *computer.get();
        let stick = stick(world, &[stick_of(service).1]);
        let blocks = &stick.store.as_ref().unwrap().blocks;
        assert!(blocks[..32 * 512] == content[index], "{service:?} wrote");
        assert!(blocks[32 * 512..].iter().all(|byte| *byte == 0));
    }
}

/// Two sticks at each server, and a hub, a keyboard and a stick that come meanwhile.
#[test]
fn a_busy_computer() {
    let mut computer = with_two();
    give(&mut computer, Disks, 6, Speed::Super(4), 8);
    give(&mut computer, Devices, 7, Speed::Super(5), 10);
    for round in 0..40 {
        for (service, models) in [(Disks, [(7, 2), (8, 6)]), (Devices, [(9, 3), (10, 7)])] {
            let bytes = pattern(round, 65_536);
            let stick = models[round % 2];
            begin(
                &computer,
                service,
                stick,
                WAYS[round / 2 % 2],
                &bytes,
                2_000,
            );
        }
    }
    computer.plug(&[4], Device::hub(Speed::High, 4));
    type_for(&mut computer, 800);
    computer.plug(&[4, 1], Device::keyboard());
    computer.get().disks.refused.push(12);
    computer.plug(&[4, 2], Device::stick(Speed::Full, 12));
    type_for(&mut computer, 1_200);
    computer.check_keyboard(&[4, 1]);
    computer.run_until(9_000, |world| {
        world.disks.is_idle() && world.server.is_idle()
    });
    check_at(&mut computer, Disks, &[2], 7);
    check_at(&mut computer, Devices, &[3], 9);
    check_at(&mut computer, Disks, &[6], 8);
    check_at(&mut computer, Devices, &[7], 10);
    check_at(&mut computer, Devices, &[4, 2], 12);
}
