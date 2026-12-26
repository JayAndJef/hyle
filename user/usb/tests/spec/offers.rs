//! Which devices the driver offers to the server, and under which numbers.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::usb_devices::{ARRIVED, Ending, Task};
use usb::Service;

use crate::bus::{Device, Speed, Step, bulk, configuration, endpoint, human, interface};
use crate::controller::Shape;
use crate::devices::{type_for, with_keyboard};
use crate::server::{Crash, News};
use crate::stick::{Stick, pattern};
use crate::world::Computer;

/// The place in these tests for a device of this speed. The port 2 of USB 2 and the port 6 belong
/// together.
pub fn port_for(speed: Speed) -> u8 {
    if matches!(speed, Speed::Super(_)) {
        6
    } else {
        3
    }
}

pub const SPEEDS: [Speed; 3] = [Speed::Full, Speed::High, Speed::Super(4)];

/// A computer with a keyboard at port 1 and a stick of this speed, which the server has. The model
/// of the stick is 7.
pub fn with_stick(speed: Speed) -> (Computer, u8) {
    let port = port_for(speed);
    let mut computer = with_keyboard();
    computer.plug_stick(&[port], Device::stick(speed, 7));
    computer.news();
    computer.lines();
    (computer, port)
}

/// Checks that both endpoints of a stick work, with several packets in each direction.
pub fn check_stick(computer: &mut Computer, place: &[u8], model: u16) {
    let bytes = pattern(place.len() + usize::from(place[0]), 1_500);
    computer
        .get()
        .controller
        .bus
        .device(place)
        .as_stick()
        .take();
    let done = computer.send(model, &bytes);
    assert_eq!((done.ending, done.bytes), (Ending::Worked, 1_500));
    {
        let mut world = computer.get();
        let stick = world.controller.bus.device(place).as_stick();
        assert_eq!(stick.take(), bytes, "what arrives at {place:?}");
        assert_eq!(stick.dropped, 0, "both sides must count alike");
        stick.give(&bytes[..1_100], true);
    }
    let done = computer.receive(model, 1_500);
    assert_eq!((done.ending, done.bytes), (Ending::Worked, 1_100));
    assert_eq!(done.data, bytes[..1_100], "what comes from {place:?}");
    let mut world = computer.get();
    let stick = world.controller.bus.device(place).as_stick();
    assert_eq!(stick.dropped, 0, "both sides must count alike");
}

fn arrivals(news: &[News]) -> Vec<(u64, (u16, u16))> {
    let arrivals = news.iter().filter_map(|news| match news {
        News::Arrived { device, ids, .. } => Some((*device, *ids)),
        _ => None,
    });
    arrivals.collect()
}

/// The example of the page.
#[test]
fn the_example() {
    let mut computer = Computer::started();
    computer.plug_stick(&[3], Device::stick(Speed::High, 0x5567));
    let device = 1;
    let ids = (0x0781, 0x5567);
    let is_wanted = true;
    assert_eq!(
        computer.news(),
        [News::Arrived {
            device,
            ids,
            is_wanted
        }]
    );
    assert_eq!(computer.lines(), ["usb/1: port 3: a stick, 0781:5567"]);

    let inquiry = pattern(1, 31);
    let sent = computer.order(0x5567, Task::Send { bytes: 31 }, &inquiry, 10_000);
    assert_eq!((sent.order.number.get(), sent.order.device), (1, 1));
    assert_eq!((sent.ending, sent.bytes), (Ending::Worked, 31));
    let about = pattern(2, 36);
    {
        let mut world = computer.get();
        let stick = world.controller.bus.device(&[3]).as_stick();
        assert_eq!(stick.take(), inquiry);
        stick.give(&about, false);
    }
    let received = computer.receive(0x5567, 36);
    assert_eq!(received.order.number.get(), 2);
    assert_eq!((received.ending, received.bytes), (Ending::Worked, 36));
    assert_eq!(received.data, about);

    computer.news();
    computer.pull(&[3]);
    computer.run(300);
    assert_eq!(computer.news(), [News::Gone(1)]);
    assert_eq!(computer.get().controller.used_slots(), 0);
}

/// "`usb-disks`: first, but only if `usb` has the setting `disks=yes`."
#[test]
fn the_first_server_comes_first() {
    let mut computer = Computer::with_disks();
    computer.plug_stick(&[3], Device::stick(Speed::High, 7));
    computer.run(3_000);
    let is_wanted = true;
    let ids = (0x0781, 7);
    let arrived = News::Arrived {
        device: 1,
        ids,
        is_wanted,
    };
    assert_eq!(computer.news(), [arrived, News::Looked]);
    check_stick(&mut computer, &[3], 7);
    computer.service = Service::Devices;
    assert_eq!(computer.news(), []);
    computer.service = Service::Disks;
    computer.get().disks.order(7, Task::PassOn, &[], 1_000);
    computer.service = Service::Devices;
    computer.wait_for(7);
    check_stick(&mut computer, &[3], 7);
}

/// "A part of it has the class 8, the subclass 6 and the protocol `0x50`, with one bulk endpoint in
/// each direction."
#[test]
fn devices_that_fit() {
    let class = [8, 6, 0x50];
    let vendor = interface(0, 0, [0xff, 0, 0]);
    for speed in SPEEDS {
        let (packet, burst) = match speed {
            Speed::Super(_) => (1_024, Some(15)),
            Speed::High => (512, None),
            _ => (64, None),
        };
        let stick = |number: u8, sending: u8, receiving: u8, value: u8, parts: &[Vec<u8>]| {
            let whole = configuration(value, number + 1, parts);
            let size = usize::from(packet);
            let own = Stick::new(number, sending, receiving, size);
            Device::stick_from(speed, 7, whole, own)
        };
        let mut second = interface(0, 4, [8, 6, 0x62]);
        second[3] = 1;
        let mut cases = vec![
            // Both orders of the endpoints.
            stick(
                0,
                0x01,
                0x81,
                1,
                &[
                    interface(0, 2, class),
                    bulk(0x01, packet, burst),
                    bulk(0x81, packet, burst),
                ],
            ),
            stick(
                0,
                0x0f,
                0x81,
                1,
                &[
                    interface(0, 2, class),
                    bulk(0x81, packet, burst),
                    bulk(0x0f, packet, burst),
                ],
            ),
            // It is not the first part, and the configuration has another number.
            stick(
                1,
                0x02,
                0x8e,
                5,
                &[
                    vendor.clone(),
                    interface(1, 2, class),
                    bulk(0x8e, packet, burst),
                    bulk(0x02, packet, burst),
                ],
            ),
            // There is a second way to use it, for faster programs.
            stick(
                0,
                0x02,
                0x81,
                1,
                &[
                    interface(0, 2, class),
                    bulk(0x81, packet, burst),
                    bulk(0x02, packet, burst),
                    second,
                    bulk(0x81, packet, burst),
                    bulk(0x02, packet, burst),
                    bulk(0x83, packet, burst),
                    bulk(0x04, packet, burst),
                ],
            ),
        ];
        if speed == Speed::Full {
            // A small one, whose packets are as short as USB 2.0 permits (5.8.3).
            let parts = [
                interface(0, 2, class),
                bulk(0x81, 8, None),
                bulk(0x02, 8, None),
            ];
            let own = Stick::new(0, 0x02, 0x81, 8);
            let whole = configuration(1, 1, &parts);
            cases.push(Device::stick_from(speed, 7, whole, own));
        }
        for (number, device) in cases.into_iter().enumerate() {
            let place = [port_for(speed)];
            let value = device.configuration[5];
            let mut computer = with_keyboard();
            computer.plug_stick(&place, device);
            let name = format!("{speed:?}, {number}");
            assert_eq!(
                computer.get().controller.bus.device(&place).configured,
                value,
                "{name}"
            );
            assert_eq!(arrivals(&computer.news()), [(1, (0x0781, 7))], "{name}");
            check_stick(&mut computer, &place, 7);
        }
    }
}

/// "Every other device is left alone."
#[test]
fn devices_that_do_not_fit() {
    let ends = [bulk(0x81, 512, None), bulk(0x02, 512, None)].concat();
    let class = [8, 6, 0x50];
    let interrupts = [endpoint(0x81, 8, 4), endpoint(0x02, 8, 4)].concat();
    for (class, ends) in [
        // Floppy disks, and other ways to use a stick.
        ([8, 4, 0x50], ends.clone()),
        ([8, 5, 0x50], ends.clone()),
        ([8, 6, 0x00], ends.clone()),
        ([8, 6, 0x01], ends.clone()),
        ([8, 6, 0x62], ends.clone()),
        ([7, 6, 0x50], ends.clone()),
        ([255, 6, 0x50], ends),
        // An endpoint is missing.
        (class, bulk(0x81, 512, None)),
        (class, bulk(0x02, 512, None)),
        (
            class,
            [bulk(0x81, 512, None), bulk(0x82, 512, None)].concat(),
        ),
        (
            class,
            [bulk(0x01, 512, None), bulk(0x02, 512, None)].concat(),
        ),
        (class, interrupts),
        (class, Vec::new()),
    ] {
        let mut computer = with_keyboard();
        let mut device = Device::new(Speed::High, [0, 0, 0], 64, (0x0781, 7));
        let count = u8::try_from(ends.len() / 7).unwrap();
        device.configuration = configuration(1, 1, &[interface(0, count, class), ends]);
        computer.plug(&[3], device);
        computer.run(2_000);
        let line = format!(
            "usb/1: port 3: Hyle cannot use this device, 0781:0007, class {}",
            class[0]
        );
        assert_eq!(computer.lines(), [line]);
        let world = computer.get();
        assert_eq!(world.server.attempts, [], "nobody needs the server");
        assert_eq!(world.controller.used_slots(), 1);
    }
}

/// "It connects to `stick` if it has not yet", for a stick only.
#[test]
fn without_a_stick_nobody_connects() {
    let mut computer = with_keyboard();
    computer.plug(&[2], Device::hub(Speed::High, 4));
    computer.run(5_000);
    assert_eq!(computer.get().server.attempts, []);
}

/// "If the answer is 0, it lets the controller forget the device, and ignores it until somebody
/// pulls it out." And from `usb.md`: it "gets no attempt beyond the three if that does not want
/// it".
#[test]
fn a_device_that_nobody_wants() {
    for speed in SPEEDS {
        let place = [port_for(speed)];
        let mut computer = with_keyboard();
        computer.get().server.refused = vec![7];
        computer.plug(&place, Device::stick(speed, 7));
        type_for(&mut computer, 2_000);
        computer.run(30_000);
        assert_eq!(computer.news().len(), 1, "it is offered once");
        assert_eq!(computer.get().controller.used_slots(), 1);
        let resets = computer.get().controller.bus.device(&place).resets;
        assert_eq!(resets, 1, "{speed:?}");
        // Another one at the same port.
        computer.pull(&place);
        computer.run(500);
        computer.plug_stick(&place, Device::stick(speed, 8));
        check_stick(&mut computer, &place, 8);
    }
}

/// The order "forget": "Lets the controller forget the device, and ignores it until somebody pulls
/// it out. […] The order is over as soon as it is fetched, and needs no `done`."
#[test]
fn a_device_that_is_to_be_forgotten() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        computer.plug_stick(&[2], Device::stick(Speed::High, 9));
        computer.news();
        computer.get().server.order(7, Task::Forget, &[], 1_000);
        // The next one follows at once.
        let bytes = pattern(3, 100);
        let send = Task::Send { bytes: 100 };
        computer.get().server.order(9, send, &bytes, 1_000);
        type_for(&mut computer, 1_000);
        let news = computer.news();
        assert!(
            matches!(
                news.as_slice(),
                [News::Fetched(first), News::Fetched(_), News::Done(done)]
                    if first.task == Task::Forget && done.ending == Ending::Worked
            ),
            "{news:?}"
        );
        assert_eq!(computer.get().controller.used_slots(), 2);
        computer.run(20_000);
        assert_eq!(computer.news(), []);
        let resets = computer.get().controller.bus.device(&[port]).resets;
        assert_eq!(resets, 1, "nobody tries it again");
        computer.pull(&[port]);
        computer.run(500);
        computer.plug_stick(&[port], Device::stick(speed, 8));
        check_stick(&mut computer, &[port], 8);
        check_stick(&mut computer, &[2], 9);
    }
}

/// "The driver chooses the number, from 1 on, and never uses one twice." The server on paper checks
/// each one, also those that an earlier server has got.
#[test]
fn numbers_of_devices() {
    let mut computer = Computer::started();
    let mut numbers = Vec::new();
    for round in 0..12 {
        for port in [2, 3] {
            computer.plug_stick(&[port], Device::stick(Speed::High, u16::from(port)));
        }
        numbers.extend(arrivals(&computer.news()).iter().map(|(number, _)| *number));
        if round % 4 == 3 {
            computer.get().server.end();
            computer.run(300);
            computer.get().server.start();
            computer.wait_for(2);
            computer.wait_for(3);
            numbers.extend(arrivals(&computer.news()).iter().map(|(number, _)| *number));
        }
        computer.pull(&[2]);
        computer.pull(&[3]);
        computer.run(300);
        computer.news();
    }
    assert_eq!(numbers.len(), 30);
    assert_eq!(numbers.iter().min(), Some(&1));
}

/// "There is room for 16 keyboards, hubs and sticks together. Further ones are ignored until
/// another one is gone, and the log says so."
#[test]
fn a_full_computer() {
    let mut computer = Computer::running(Shape {
        ports: 20,
        usb2: vec![(1, 20)],
        usb3: Vec::new(),
        ..Shape::default()
    });
    for port in 1..=8 {
        computer.plug(&[port], Device::keyboard());
        computer.plug(&[port + 8], Device::stick(Speed::High, u16::from(port + 8)));
        computer.run(700);
    }
    assert_eq!(
        computer.get().server.models(),
        [9, 10, 11, 12, 13, 14, 15, 16]
    );
    computer.lines();
    computer.plug(&[17], Device::stick(Speed::High, 17));
    computer.run(2_000);
    let full = "WARN usb/1: port 17: there are 16 keyboards, hubs and sticks already";
    assert_eq!(computer.lines(), [full]);
    for port in [9, 16] {
        check_stick(&mut computer, &[port], u16::from(port));
    }
    computer.check_keyboard(&[8]);
    // A stick makes room for another one.
    computer.pull(&[12]);
    computer.wait_for(17);
    check_stick(&mut computer, &[17], 17);
    computer.plug(&[18], Device::keyboard());
    computer.run(1_000);
    assert!(!computer.is_in_use(&[18]));
    computer.pull(&[17]);
    computer.run(2_000);
    computer.check_keyboard(&[18]);
}

/// "After 3 attempts, `usb` ignores the device until somebody pulls it out." For sticks too.
#[test]
fn sticks_that_do_not_work_at_once() {
    use crate::bus::Reply;
    for speed in SPEEDS {
        for step in [
            Step::Address,
            Step::First8,
            Step::Configuration,
            Step::Configure,
        ] {
            for reply in [Reply::Stall, Reply::Silent, Reply::Hang] {
                let place = [port_for(speed)];
                let mut computer = with_keyboard();
                let stick = Device::stick(speed, 7).fails(step, 2, reply.clone());
                computer.plug(&place, stick);
                type_for(&mut computer, 6_000);
                assert_eq!(
                    arrivals(&computer.news()),
                    [(1, (0x0781, 7))],
                    "{speed:?}, {step:?}, {reply:?}"
                );
                check_stick(&mut computer, &place, 7);
                computer.pull(&place);
                computer.run(300);
                computer.news();
                computer.lines();

                let stick = Device::stick(speed, 7).fails(step, 3, reply.clone());
                computer.plug(&place, stick);
                type_for(&mut computer, 6_000);
                computer.run(10_000);
                assert_eq!(computer.news(), [], "{speed:?}, {step:?}, {reply:?}");
                let lines = computer.lines();
                let start = format!("WARN usb/1: port {}: the device does not work: ", place[0]);
                assert!(
                    lines.len() == 1 && lines[0].starts_with(&start),
                    "{lines:?}"
                );
                assert_eq!(computer.get().controller.used_slots(), 1);
            }
        }
    }
}

/// Descriptions of a stick that are nearly right.
fn nearly(speed: Speed) -> impl Strategy<Value = Vec<u8>> {
    let right = Device::stick(speed, 7).configuration;
    let twin = [
        interface(0, 1, [3, 1, 2]),
        human(),
        endpoint(0x83, 4, 10),
        interface(1, 2, [8, 6, 0x50]),
        bulk(0x81, 512, None),
        bulk(0x02, 512, None),
    ];
    let bases = vec![right.clone(), right, configuration(1, 2, &twin)];
    let value = prop_oneof![
        any::<u8>(),
        select(vec![0, 1, 2, 4, 5, 7, 8, 9, 0x10, 0x30, 0x80, 0x8f, 255])
    ];
    let change = (any::<prop::sample::Index>(), value);
    let cut = proptest::option::weighted(0.2, any::<prop::sample::Index>());
    (select(bases), vec(change, 0..4), cut).prop_map(|(mut bytes, changes, cut)| {
        for (index, value) in changes {
            let index = index.index(bytes.len());
            bytes[index] = value;
        }
        if let Some(cut) = cut {
            bytes.truncate(cut.index(bytes.len() + 1));
        }
        bytes
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None, ..ProptestConfig::default() })]

    /// "It believes nothing that a device or the controller says. […] Every length and number is
    /// checked before it is used, and a wrong one costs only this device." The controller stops the
    /// test if an endpoint is impossible.
    #[test]
    fn sticks_that_say_anything(
        (speed, whole) in select(SPEEDS.to_vec())
            .prop_flat_map(|speed| (Just(speed), nearly(speed))),
        crashes in any::<bool>(),
    ) {
        let place = [port_for(speed)];
        let mut computer = with_keyboard();
        let mut stick = Device::stick(speed, 7);
        stick.configuration = whole;
        stick.is_honest = false;
        if crashes {
            let operation = ARRIVED;
            computer.get().server.crashes = vec![Crash { operation, skip: 0, has_answered: true }];
        }
        computer.plug(&place, stick);
        for task in [Task::Send { bytes: 3 }, Task::Receive { bytes: 600 }, Task::Reset] {
            let data = if matches!(task, Task::Send { .. }) { &[1, 2, 3][..] } else { &[] };
            computer.get().server.order(7, task, data, 300);
        }
        type_for(&mut computer, 3_000);
        if crashes && !computer.get().server.is_there {
            computer.get().server.start();
            type_for(&mut computer, 3_000);
        }
        computer.pull(&place);
        computer.run(8_000);
        computer.news();
        computer.get().server.drop_plans();
        computer.plug_stick(&place, Device::stick(speed, 8));
        check_stick(&mut computer, &place, 8);
        computer.check_keyboard(&[1]);
        prop_assert_eq!(computer.get().controller.used_slots(), 2);
    }
}
