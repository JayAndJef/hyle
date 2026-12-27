//! Sticks: how they get ready, the orders of the server, and everything that can go wrong with both.

use protocol::Error;
use protocol::memory::Request;
use protocol::usb_devices::{Ending, MAX_BYTES, Order, Task};

use runtime::either::Either;

use crate::bus::{Device, Speed, Stick, Trick};
use crate::paper::{
    ADD_ENDPOINT, Build, CommandTrick, LEAVE_SLOT, MOVE_ENDPOINT, REQUEST, RESET_ENDPOINT,
    STOP_ENDPOINT,
};
use crate::server::Done;
use crate::world::Computer;

/// How long an order may take in most tests, in thousandths of a second.
const LIMIT: u32 = 2_000;
/// Both directions: what a stick sends, and what it gets.
const SIDES: [usize; 2] = [0, 1];

/// A computer with a server, and with a keyboard at port 8.
fn computer() -> Computer {
    let mut computer = Computer::with(Build::default(), |world| world.server.start());
    computer.plug(&[8], Device::keyboard());
    computer.wait(500);
    computer.log();
    computer
}

/// The same with a stick at port 5.
fn with_stick() -> Computer {
    let mut computer = computer();
    computer.plug(&[5], Device::stick());
    computer.wait(500);
    assert_eq!(computer.log(), ["usb/1: port 5: a stick, 0781:5567"]);
    computer
}

/// The order to move so many bytes.
fn transfer(side: usize, bytes: u64) -> Task {
    [Task::Receive { bytes }, Task::Send { bytes }][side]
}

/// Bytes that are different at each place.
fn bytes(count: usize) -> Vec<u8> {
    (0..count)
        .map(|number| (number * 7 + number / 253) as u8)
        .collect()
}

impl Computer {
    /// Changes the stick at this port.
    pub fn stick<T>(&mut self, way: &[u8], change: impl FnOnce(&mut Stick) -> T) -> T {
        let mut world = self.world.get();
        change(world.paper.device(way).unwrap().as_stick())
    }

    /// Gives the last device of the server an order, and waits until it has ended.
    #[track_caller]
    fn order(&mut self, task: Task, data: &[u8]) -> Done {
        let device = self.world.get().server.last;
        self.world.get().server.give(device, task, LIMIT, data);
        for _ in 0..500 {
            self.wait(10);
            if let Some(done) = self.world.get().server.done.pop() {
                return done;
            }
        }
        panic!("the order does not end: {:?}", self.log());
    }

    /// Checks that the stick at this port works in both directions.
    #[track_caller]
    fn try_stick(&mut self, way: &[u8]) {
        let data = bytes(700);
        self.stick(way, |stick| {
            stick.received.clear();
            stick.replies.push_back(data.clone());
        });
        let task = Task::Send { bytes: 700 };
        let done = self.order(task, &data);
        assert_eq!((done.ending, done.bytes), (Ending::Worked, 700));
        let done = self.order(Task::Receive { bytes: 700 }, &[]);
        assert_eq!((done.ending, done.bytes), (Ending::Worked, 700));
        assert_eq!(done.data, data);
        self.stick(way, |stick| {
            assert_eq!((&stick.received, stick.lost), (&data, 0));
        });
    }

    /// Lets the stick at port 5 move data in one direction.
    fn transfer(&mut self, side: usize, count: usize) -> Done {
        if side == 0 {
            self.stick(&[5], |stick| stick.replies.push_back(bytes(count)));
            self.order(
                Task::Receive {
                    bytes: count as u64,
                },
                &[],
            )
        } else {
            self.order(
                Task::Send {
                    bytes: count as u64,
                },
                &bytes(count),
            )
        }
    }

    /// Returns the numbers of all devices that the server has.
    fn known(&self) -> Vec<u64> {
        let known = &self.world.get().server.known;
        known.iter().map(|known| known.0).collect()
    }
}

/// The table in "Example" of `docs/spec/usb-devices.md`.
#[test]
fn the_example_of_the_specification() {
    let mut computer = with_stick();
    assert_eq!(computer.world.get().server.known, [(1, 0x0781, 0x5567)]);
    let command = bytes(31);
    let done = computer.order(Task::Send { bytes: 31 }, &command);
    assert_eq!((done.device, done.order), (1, 1));
    assert_eq!((done.ending, done.bytes), (Ending::Worked, 31));
    let answer = bytes(36);
    computer.stick(&[5], |stick| {
        assert_eq!(stick.received, command);
        stick.replies.push_back(answer.clone());
    });
    let done = computer.order(Task::Receive { bytes: 36 }, &[]);
    assert_eq!(
        (done.order, done.ending, done.bytes),
        (2, Ending::Worked, 36)
    );
    assert_eq!(done.data, answer);
    computer.pull(&[5]);
    computer.wait(20);
    assert_eq!(computer.world.get().server.gone.len(), 1);
    assert_eq!(computer.log(), ["usb/1: port 5: gone"]);
    assert_eq!(computer.world.get().paper.count_slots(), 1);
}

/// "Example: 40 sectors" in `docs/design/usb.md`.
#[test]
fn the_example_of_the_design() {
    let mut computer = Computer::with(Build::default(), |world| world.server.start());
    computer.plug(&[5], Device::stick());
    computer.wait(500);
    computer.transfer(1, 31);
    computer.world.get().paper.data_entries.clear();
    computer.world.get().paper.data_events.clear();
    let done = computer.transfer(0, 20_480);
    assert_eq!((done.device, done.order), (1, 2));
    assert_eq!((done.ending, done.bytes), (Ending::Worked, 20_480));
    assert_eq!(Task::Receive { bytes: 20_480 }.number(), 0x50_0002);
    let world = computer.world.get();
    let entries = [
        (0x1000_3e40, [0x1001_8000, 0, 16_384, 0x0425]),
        (0x1000_3e50, [0x1001_c000, 0, 4_096, 0x0425]),
    ];
    assert_eq!(world.paper.data_entries, entries);
    let events = [
        [0x1000_3e40, 0, 1 << 24, 0x0103_8000],
        [0x1000_3e50, 0, 1 << 24, 0x0103_8000],
    ];
    assert_eq!(world.paper.data_events, events);
}

/// Every speed, with different endpoints, and behind hubs.
#[test]
fn all_speeds_and_sizes() {
    let sticks: [(&[u8], Speed, [u8; 2], u8); 6] = [
        (&[5], Speed::Full, [2, 1], 0),
        (&[5], Speed::High, [1, 1], 0),
        (&[6, 2], Speed::Full, [15, 3], 0),
        (&[6, 2], Speed::High, [1, 15], 0),
        (&[2], Speed::Super, [1, 2], 15),
        (&[2], Speed::SuperPlus, [2, 1], 0),
    ];
    let sizes = [
        1, 13, 31, 36, 63, 64, 512, 513, 1_024, 4_096, 16_383, 16_384, 16_385, 40_000, 65_535,
        65_536,
    ];
    for (way, speed, endpoints, burst) in sticks {
        let mut computer = computer();
        if way.len() == 2 {
            computer.plug(&[6], Device::hub(Speed::High, 4));
        }
        computer.plug(way, Device::stick_with(speed, endpoints, burst));
        computer.wait(1_500);
        for size in sizes {
            let data = bytes(size);
            let task = Task::Send { bytes: size as u64 };
            let done = computer.order(task, &data);
            assert_eq!((done.ending, done.bytes), (Ending::Worked, size as u64));
            computer.stick(way, |stick| {
                assert!(stick.received == data, "{size}");
                stick.received.clear();
                stick.replies.push_back(data.clone());
            });
            let task = Task::Receive { bytes: size as u64 };
            let done = computer.order(task, &[]);
            assert_eq!((done.ending, done.bytes), (Ending::Worked, size as u64));
            assert!(done.data == data, "{size}");
            assert_eq!(computer.stick(way, |stick| stick.lost), 0);
        }
        computer.try_keyboard(&[8]);
    }
}

/// "A packet that is not full ends the order", wherever it comes.
#[test]
fn a_short_packet_ends_the_order() {
    let mut computer = with_stick();
    for size in [
        1, 511, 513, 4_097, 16_383, 16_385, 20_000, 33_000, 49_153, 65_535,
    ] {
        let data = bytes(size);
        computer.stick(&[5], |stick| {
            stick.replies.push_back(data.clone());
            stick.replies.push_back(vec![1; 13]);
        });
        let done = computer.order(Task::Receive { bytes: MAX_BYTES }, &[]);
        assert_eq!((done.ending, done.bytes), (Ending::Worked, size as u64));
        assert!(done.data == data, "{size}");
        let done = computer.order(Task::Receive { bytes: 13 }, &[]);
        assert_eq!((done.bytes, done.data), (13, vec![1; 13]));
    }
}

/// What the driver does between an error and the next order.
const RESUME: u32 = REQUEST + 1;

/// Every error at different places, in both directions. "After the results 1, 2 and 3 of an order to
/// send or receive, the endpoint stands still." After each of the orders 3, 4 and 5, both sides
/// count from 0 on: the paper drops a packet with the wrong bit.
#[test]
fn after_an_error_an_endpoint_is_cleared() {
    let faults = [
        (Trick::Stall, Ending::Refused),
        (Trick::Error(4), Ending::LineFailed),
        (Trick::Never, Ending::TookTooLong),
    ];
    for build in [true, false] {
        for (trick, ending) in &faults {
            for (side, packets) in SIDES
                .into_iter()
                .flat_map(|side| [0, 1, 2, 31, 32, 33, 77].map(|packets| (side, packets)))
            {
                let context = format!("{trick:?} at {side} after {packets}");
                let mut computer = with_stick();
                computer.world.get().paper.build.tells_of_stops = build;
                computer.stick(&[5], |stick| {
                    stick.faults[side].push_back((packets, trick.clone()));
                });
                let done = computer.transfer(side, 60_000);
                assert_eq!(done.ending, *ending, "{context}");
                let all = packets as u64 * 512;
                let known = if build || *trick != Trick::Never {
                    all
                } else {
                    // Only the parts that were over.
                    all / 16_384 * 16_384
                };
                assert_eq!(done.bytes, known, "{context}");
                if side == 0 {
                    assert!(done.data == bytes(60_000)[..known as usize]);
                }
                // Nobody has cleared it.
                let done = computer.transfer(side, 512);
                assert_eq!((done.ending, done.bytes), (Ending::Refused, 0), "{context}");
                // The other one works.
                let done = computer.transfer(1 - side, 512);
                assert_eq!(done.ending, Ending::Worked, "{context}");
                computer.stick(&[5], |stick| stick.replies.clear());

                computer.world.get().paper.steps.clear();
                let clear = [Task::ClearReceiving, Task::ClearSending][side];
                let done = computer.order(clear, &[]);
                assert_eq!((done.ending, done.bytes), (Ending::Worked, 0), "{context}");
                let steps = computer.world.get().paper.steps.clone();
                let expected = if *trick == Trick::Never {
                    vec![RESUME, ADD_ENDPOINT]
                } else {
                    vec![RESUME, RESET_ENDPOINT, MOVE_ENDPOINT]
                };
                assert_eq!(steps, expected, "{context}");
                computer.try_stick(&[5]);
            }
        }
    }
}

/// "Bulk-Only Mass Storage Reset", and then both endpoints, "first the one for receiving".
#[test]
fn a_reset_clears_both_endpoints() {
    let mut computer = with_stick();
    computer.transfer(0, 512);
    computer.transfer(1, 512);
    for trick in [Trick::Stall, Trick::Never] {
        computer.stick(&[5], |stick| stick.faults[1].push_back((3, trick)));
        assert_ne!(computer.transfer(1, 9_000).ending, Ending::Worked);
        computer.world.get().paper.steps.clear();
        computer.world.get().paper.requests.clear();
        let done = computer.order(Task::Reset, &[]);
        assert_eq!((done.ending, done.bytes), (Ending::Worked, 0));
        let requests = computer.world.get().paper.requests.clone();
        let requests: Vec<_> = requests.into_iter().map(|(_, request)| request).collect();
        let expected = [
            [0x21, 0xff, 0, 0, 0, 0, 0, 0],
            [0x02, 1, 0, 0, 0x81, 0, 0, 0],
            [0x02, 1, 0, 0, 0x02, 0, 0, 0],
        ];
        assert_eq!(requests, expected);
        let steps = computer.world.get().paper.steps.clone();
        // The one for receiving still worked, so it is stopped first.
        let first = [REQUEST + 0xff, STOP_ENDPOINT, RESUME, ADD_ENDPOINT, RESUME];
        assert_eq!(steps[..5], first);
        assert_eq!(computer.stick(&[5], |stick| stick.command_resets), 1);
        computer.stick(&[5], |stick| stick.command_resets = 0);
        computer.try_stick(&[5]);
    }
}

/// An endpoint that works can be cleared too, as often as the server wants.
#[test]
fn an_endpoint_that_works_can_be_cleared() {
    let mut computer = with_stick();
    for _ in 0..3 {
        for task in [Task::ClearSending, Task::ClearReceiving, Task::Reset] {
            for count in [512, 1_024] {
                computer.transfer(0, count);
                computer.transfer(1, count);
                computer.stick(&[5], |stick| stick.received.clear());
                assert_eq!(computer.order(task, &[]).ending, Ending::Worked);
                assert_eq!(computer.order(task, &[]).ending, Ending::Worked);
                computer.try_stick(&[5]);
            }
        }
    }
}

/// A slow stick behind a fast hub: the hub keeps what it has of a job that has failed, until it is
/// told to forget it (section 4.6.8 of xHCI 1.2). The paper checks that before the next job, and
/// before the controller forgets the stick.
#[test]
fn the_hub_forgets_the_job_of_a_slow_stick() {
    for (trick, side) in [Trick::Stall, Trick::Error(4), Trick::Never]
        .into_iter()
        .flat_map(|trick| SIDES.map(|side| (trick.clone(), side)))
    {
        for is_cleared in [true, false] {
            let mut computer = computer();
            computer.plug(&[5], Device::hub(Speed::High, 4));
            computer.plug(&[5, 2], Device::stick_with(Speed::Full, [1, 2], 0));
            computer.wait(1_500);
            computer.stick(&[5, 2], |stick| {
                stick.replies.push_back(bytes(900));
                stick.faults[side].push_back((3, trick.clone()));
            });
            let task = transfer(side, 900);
            let done = computer.order(task, &bytes(900));
            assert_eq!(done.bytes, 192);
            if is_cleared {
                assert_eq!(computer.order(Task::Reset, &[]).ending, Ending::Worked);
                computer.try_stick(&[5, 2]);
            }
            computer.pull(&[5, 2]);
            // The hub reports a change after 256 ms at most.
            computer.wait(500);
            assert_eq!(computer.world.get().paper.count_slots(), 2);
        }
    }
}

/// `docs/spec/usb.md`: "While it runs, `usb` goes on with all other devices, so a slow stick holds
/// up no key." Here the stick is slow, or does not answer at all until the time is over.
#[test]
fn keys_arrive_during_an_order() {
    for (side, is_silent) in SIDES
        .into_iter()
        .flat_map(|side| [(side, false), (side, true)])
    {
        let mut computer = with_stick();
        // 128 packets of 512 bytes take 1.6 seconds.
        computer.world.get().paper.data_time = 200_000;
        computer.stick(&[5], |stick| {
            stick.replies.push_back(bytes(65_536));
            if is_silent {
                stick.faults[side].push_back((5, Trick::Never));
            }
        });
        let task = transfer(side, MAX_BYTES);
        let device = computer.world.get().server.last;
        let data = bytes(65_536);
        computer.world.get().server.give(device, task, LIMIT, &data);
        // Another device comes meanwhile.
        computer.plug(&[7], Device::keyboard());
        let start = computer.world.get().now;
        let mut count = 0;
        while computer.world.get().server.done.is_empty() {
            computer.press(&[8], [0, 0, 0x1d, 0, 0, 0, 0, 0]);
            computer.press(&[8], [0; 8]);
            let now = computer.world.get().now;
            computer.wait(25);
            let keys = std::mem::take(&mut computer.world.get().keys);
            assert_eq!(keys.len(), 2);
            assert!(keys[1].0 < now + 21_000, "a key was late");
            count += 1;
        }
        assert!(count > 50);
        let done = computer.world.get().server.done.pop().unwrap();
        let time = done.time - start;
        if is_silent {
            assert_eq!(done.ending, Ending::TookTooLong);
            assert!((2_000_000..2_015_000).contains(&time), "{time}");
        } else {
            assert_eq!((done.ending, done.bytes), (Ending::Worked, MAX_BYTES));
        }
        assert_eq!(computer.log(), ["usb/1: port 7: a keyboard, 046d:c31c"]);
        computer.try_keyboard(&[7]);
    }
}

/// Pulls the stick out at every moment: while it gets ready, during orders, and while its endpoints
/// are cleared. The next one works.
#[test]
fn a_stick_can_go_at_any_moment() {
    for side in SIDES {
        for time in (0..260_000)
            .step_by(1_709)
            .chain((260_000..272_000).step_by(97))
        {
            let mut computer = computer();
            computer.world.get().paper.data_time = 300;
            let mut stick = Device::stick();
            stick.as_stick().faults[side].push_back((20, Trick::Error(4)));
            stick.as_stick().is_endless = true;
            computer.plug(&[5], stick);
            {
                let mut world = computer.world.get();
                let task = transfer(side, 30_000);
                let orders = [task, Task::Reset, task, Task::ClearSending];
                world.server.first_orders = orders.map(|task| (task, bytes(30_000))).to_vec();
                world.after(time, |world| {
                    world.paper.plug(&[5], None);
                });
            }
            computer.wait(800);
            assert_eq!(computer.known(), [0; 0], "{time}");
            assert_eq!(computer.world.get().paper.count_slots(), 1, "{time}");
            computer.world.get().server.done.clear();
            computer.world.get().server.first_orders.clear();
            computer.plug(&[5], Device::stick());
            computer.wait(500);
            computer.try_stick(&[5]);
            computer.try_keyboard(&[8]);
        }
    }
}

/// "It tries to connect again every second as long as it has such a device."
#[test]
fn a_server_can_come_later() {
    let mut computer = Computer::new(Build::default());
    computer.wait(3_000);
    assert_eq!(computer.world.get().server.attempts, [0; 0]);
    computer.plug(&[5], Device::stick());
    computer.wait(10_300);
    let attempts = std::mem::take(&mut computer.world.get().server.attempts);
    assert_eq!(attempts.len(), 11);
    for pair in attempts.windows(2) {
        assert!((1_000_000..1_015_000).contains(&(pair[1] - pair[0])));
    }
    // Meanwhile it sleeps.
    computer.calls = 0;
    computer.wait(10_000);
    assert!(computer.calls < 25, "{} calls", computer.calls);
    computer.world.get().server.start();
    computer.wait(1_020);
    assert_eq!(computer.known(), [1]);
    computer.try_stick(&[5]);
    // It was never reset again, because no server has seen it.
    assert_eq!(computer.world.get().paper.port_resets.len(), 1);
    computer.pull(&[5]);
    computer.world.get().server.end();
    computer.world.get().server.attempts.clear();
    computer.wait(5_000);
    assert_eq!(computer.world.get().server.attempts, [0; 0]);
}

/// "Before `usb` calls `arrived` for a device again, it gives up the order in progress, resets the
/// port of the device, and gets it ready like a new one, under a new number."
#[test]
fn a_new_server_gets_a_new_device() {
    for side in SIDES {
        for time in [0, 1, 3, 10, 2_100] {
            let mut computer = with_stick();
            computer.plug(&[6], Device::stick());
            computer.wait(500);
            computer.stick(&[5], |stick| {
                stick.replies.push_back(bytes(100));
                stick.faults[side].push_back((0, Trick::Never));
            });
            let task = transfer(side, 5_000);
            computer
                .world
                .get()
                .server
                .give(1, task, LIMIT, &bytes(5_000));
            computer.wait(time);
            computer.world.get().server.done.clear();
            computer.log();
            let resets = computer.world.get().paper.port_resets.len();
            computer.world.get().server.end();
            computer.wait(2_500);
            assert_eq!(computer.world.get().paper.port_resets.len(), resets + 2);
            computer.world.get().server.start();
            computer.wait(1_100);
            assert_eq!(computer.known(), [3, 4]);
            computer.stick(&[5], |stick| stick.faults[side].clear());
            assert_eq!(computer.log().len(), 2);
            for port in [5, 6] {
                computer.world.get().server.last = u64::from(port) - 2;
                computer.try_stick(&[port]);
            }
            computer.try_keyboard(&[8]);
        }
    }
}

const TWICE: &str = "WARN usb/1: port 5: ignored, the server for sticks has ended twice with it";

/// "If the server ends twice while it has the same device, `usb` ignores this device until somebody
/// pulls it out, and the log says so. … Other devices should still work."
#[test]
fn a_device_that_makes_the_server_end_is_ignored() {
    // It ends at once, or later. The time between does not matter.
    for is_later in [false, true] {
        let mut computer = computer();
        if !is_later {
            computer.world.get().server.crashes = 2;
        }
        computer.plug(&[5], Device::stick());
        computer.wait(3_000);
        if is_later {
            for _ in 0..2 {
                assert_eq!(computer.known().len(), 1);
                computer.world.get().server.end();
                computer.world.get().server.start();
                computer.wait(3_000);
            }
        }
        assert_eq!(computer.known(), [0; 0]);
        assert_eq!(computer.world.get().server.last, 2);
        assert_eq!(computer.log().last().unwrap(), TWICE);
        assert_eq!(computer.world.get().paper.count_slots(), 1);
        computer.plug(&[6], Device::stick());
        computer.wait(2_000);
        computer.try_stick(&[6]);
        computer.pull(&[5]);
        computer.wait(100);
        let lines = ["usb/1: port 6: a stick, 0781:5567", "usb/1: port 5: gone"];
        assert_eq!(computer.log(), lines);
        computer.plug(&[5], Device::stick());
        computer.wait(1_000);
        computer.try_stick(&[5]);
    }
}

/// The answer 0, and an answer that nobody expects.
#[test]
fn the_server_can_refuse_a_device() {
    for refusal in [None, Some(Error::AlreadyExists.into())] {
        for port in [2, 5] {
            let mut computer = computer();
            computer.world.get().server.refuses = Some(refusal);
            let speed = if port == 2 { Speed::Super } else { Speed::High };
            computer.plug(&[port], Device::stick_with(speed, [1, 2], 0));
            computer.wait(20_000);
            assert_eq!(computer.world.get().server.last, 1, "it is offered once");
            assert_eq!(computer.world.get().paper.count_slots(), 1);
            computer.world.get().server.refuses = None;
            computer.pull(&[port]);
            computer.wait(100);
            assert_eq!(computer.world.get().server.gone, [(0, 0); 0]);
            computer.plug(&[port], Device::stick_with(speed, [1, 2], 0));
            computer.wait(500);
            computer.try_stick(&[port]);
        }
    }
}

/// The order 6: "over as soon as it is fetched".
#[test]
fn the_server_can_forget_a_device() {
    for port in [2, 5] {
        let mut computer = computer();
        computer.plug(&[6], Device::stick());
        computer.wait(500);
        let speed = if port == 2 { Speed::Super } else { Speed::High };
        computer.plug(&[port], Device::stick_with(speed, [1, 2], 0));
        computer.wait(500);
        {
            let server = &mut computer.world.get().server;
            server.give(2, Task::Forget, LIMIT, &[]);
            // This one comes with the same signal.
            server.give(1, Task::Reset, LIMIT, &[]);
        }
        computer.wait(20_000);
        assert_eq!(computer.known(), [1]);
        assert_eq!(computer.world.get().server.done.len(), 1);
        assert_eq!(computer.world.get().paper.count_slots(), 2);
        computer.pull(&[port]);
        computer.wait(100);
        assert_eq!(computer.world.get().server.gone, [(0, 0); 0]);
        computer.plug(&[port], Device::stick_with(speed, [1, 2], 0));
        computer.wait(500);
        computer.world.get().server.done.clear();
        computer.try_stick(&[port]);
    }
}

/// The request of an order can fail, and so can that for clearing an endpoint.
#[test]
fn a_request_of_an_order_can_fail() {
    let faults = [
        (Trick::Stall, Ending::Refused),
        (Trick::Error(4), Ending::LineFailed),
        (Trick::Never, Ending::TookTooLong),
    ];
    for (trick, ending) in faults {
        // Each request has 1 second, but not more than the order.
        for (after, limit) in (0..3).flat_map(|after| [(after, LIMIT), (after, 300)]) {
            let mut computer = with_stick();
            {
                let mut world = computer.world.get();
                let device = world.paper.device(&[5]).unwrap();
                device.tricks.insert(device.asked + after, trick.clone());
            }
            let start = computer.world.get().now;
            computer.world.get().server.give(1, Task::Reset, limit, &[]);
            computer.wait(2_500);
            let done = computer.world.get().server.done.remove(0);
            assert_eq!(done.ending, ending, "{after}");
            let time = done.time - start;
            if trick == Trick::Never {
                let time_of_request = u64::from(limit.min(1_000)) * 1_000;
                let expected = time_of_request..time_of_request + 25_000;
                assert!(expected.contains(&time), "{time}");
            }
            assert_eq!(computer.order(Task::Reset, &[]).ending, Ending::Worked);
            computer.try_stick(&[5]);
        }
    }
}

/// "If it only refuses to stop an endpoint, … `usb` lets it forget the whole device, ignores it
/// until somebody pulls it out, and all others go on." After any other command that fails, the stick
/// begins anew: for the server, this one is gone, and another one comes.
#[test]
fn a_command_can_fail_during_an_order() {
    let tricks = [
        CommandTrick::Code(5),
        CommandTrick::Hangs,
        CommandTrick::HangsAndWorks,
    ];
    let commands = [RESET_ENDPOINT, STOP_ENDPOINT, ADD_ENDPOINT, MOVE_ENDPOINT];
    for (trick, kind) in tricks
        .into_iter()
        .flat_map(|trick| commands.map(|kind| (trick, kind)))
    {
        let is_halt = matches!(kind, RESET_ENDPOINT | MOVE_ENDPOINT);
        let fault = if is_halt { Trick::Stall } else { Trick::Never };
        let context = format!("{trick:?} at {kind}");
        let mut computer = with_stick();
        computer.stick(&[5], |stick| stick.faults[1].push_back((2, fault)));
        computer
            .world
            .get()
            .paper
            .command_tricks
            .push((kind, 0, trick));
        computer
            .world
            .get()
            .server
            .give(1, Task::Send { bytes: 9_000 }, LIMIT, &bytes(9_000));
        computer.wait(3_000);
        computer
            .world
            .get()
            .server
            .give(1, Task::ClearSending, LIMIT, &[]);
        computer.wait(12_000);
        assert_eq!(computer.end, None);
        // If the controller has still done it, nothing is wrong.
        let count = if trick == CommandTrick::HangsAndWorks {
            0
        } else {
            1
        };
        let is_stuck = count == 1 && matches!(kind, RESET_ENDPOINT | STOP_ENDPOINT);
        if is_stuck {
            assert_eq!(computer.known(), [0; 0], "{context}");
        } else {
            assert_eq!(computer.known(), [1 + count], "{context}");
        }
        assert_eq!(
            computer.world.get().server.gone.len() as u64,
            count,
            "{context}"
        );
        let lines = computer.log();
        assert_eq!(
            lines.iter().any(|line| line.contains("does not work")),
            is_stuck
        );
        if is_stuck {
            assert_eq!(computer.world.get().paper.count_slots(), 1);
            computer.pull(&[5]);
            computer.wait(100);
            computer.plug(&[5], Device::stick());
            computer.wait(500);
        }
        computer.try_keyboard(&[8]);
        computer.world.get().server.done.clear();
        computer.try_stick(&[5]);
    }
}

/// Orders that make no sense: for a device that nobody has, and without end.
#[test]
fn a_server_without_sense_holds_up_nobody() {
    let mut computer = with_stick();
    computer
        .world
        .get()
        .server
        .give(77, Task::Reset, LIMIT, &[]);
    computer.wait(100);
    let done = computer.world.get().server.done.pop().unwrap();
    assert_eq!((done.ending, done.bytes), (Ending::LineFailed, 0));
    computer.try_stick(&[5]);
    let order = Order {
        number: 5.try_into().unwrap(),
        device: 77,
        task: Task::Reset,
        milliseconds: 0,
    };
    computer.world.get().server.nonsense = Some(order);
    computer.world.get().server.has_signalled = true;
    computer.world.get().server.fetches = 0;
    // Nothing else happens now, but the driver still asks again.
    computer.wait(100);
    assert!(computer.world.get().server.fetches > 100);
    computer.world.get().server.fetches = 0;
    for _ in 0..20 {
        computer.try_keyboard(&[8]);
    }
    assert!(computer.world.get().server.fetches > 100);
}

/// An order without any time still ends.
#[test]
fn an_order_can_have_no_time() {
    let mut computer = with_stick();
    for task in [
        Task::Receive { bytes: 9_000 },
        Task::Reset,
        Task::Send { bytes: 9_000 },
        Task::ClearSending,
        Task::Reset,
    ] {
        computer.world.get().server.give(1, task, 0, &bytes(9_000));
        computer.wait(50);
        let done = computer.world.get().server.done.pop().unwrap();
        assert_eq!(done.ending, Ending::TookTooLong, "{task:?}");
    }
    assert_eq!(computer.order(Task::Reset, &[]).ending, Ending::Worked);
    computer.stick(&[5], |stick| stick.received.clear());
    computer.try_stick(&[5]);
}

/// The clock ends during an order that nobody finishes. The order gets its full time again.
#[test]
fn the_clock_can_end_during_an_order() {
    let mut computer = with_stick();
    computer.stick(&[5], |stick| stick.faults[1].push_back((2, Trick::Never)));
    let task = Task::Send { bytes: 9_000 };
    computer
        .world
        .get()
        .server
        .give(1, task, LIMIT, &bytes(9_000));
    computer.wait(1_500);
    computer.world.get().end_clock();
    computer
        .world
        .get()
        .after(400_000, |world| world.has_clock = true);
    computer.wait(2_300);
    assert_eq!(computer.world.get().server.done, []);
    computer.wait(200);
    assert_eq!(
        computer.world.get().server.done[0].ending,
        Ending::TookTooLong
    );
}

/// 8 sticks at once. All of them share the RAM for the data.
#[test]
fn eight_sticks() {
    let mut computer = computer();
    computer.plug(&[5], Device::hub(Speed::High, 7));
    let mut ways = vec![vec![6], vec![7]];
    ways.extend((1..=6).map(|port| vec![5, port]));
    for way in &ways {
        computer.plug(way, Device::stick());
    }
    computer.wait(5_000);
    assert_eq!(computer.known(), [1, 2, 3, 4, 5, 6, 7, 8]);
    for number in 1..=8 {
        computer
            .world
            .get()
            .server
            .give(number, Task::Reset, LIMIT, &[]);
    }
    computer.wait(500);
    assert_eq!(computer.world.get().server.done.len(), 8);
    for way in &ways {
        assert_eq!(computer.stick(way, |stick| stick.command_resets), 1);
    }
    // 3 Pages for all, 17 for the devices, 4 for a configuration, 16 for the data, and those of the controller itself.
    // Nothing more for each stick.
    let world = computer.world.get();
    let own = world.paper.build.own_pages;
    let pages = (40 + own as usize).next_multiple_of(4);
    let server = world.root.server();
    let requests = server.requests().iter();
    let count = requests
        .filter(|(_, request)| matches!(request, Either::First(Request::DevicePages { .. })));
    assert_eq!(4 * count.count(), pages);
}

/// A port that switches itself off ends the device for the server, and it comes back as another.
#[test]
fn a_port_can_switch_itself_off() {
    let mut computer = with_stick();
    computer.world.get().paper.switch_port_off(5);
    computer.wait(1_000);
    assert_eq!(computer.world.get().server.gone.len(), 1);
    assert_eq!(computer.known(), [2]);
    computer.try_stick(&[5]);
}

/// All sticks share the RAM for the data. If one is gone, the controller can still write there, until
/// it has stopped the endpoint, or forgotten the device. The order for another stick waits for that.
/// The paper fails the test if two jobs have the same RAM.
#[test]
fn the_next_order_waits_for_the_ram() {
    // Is the stick pulled out, or does its endpoint refuse to stop after the time is over?
    for is_pulled in [true, false] {
        let mut computer = with_stick();
        computer.plug(&[6], Device::stick());
        computer.wait(500);
        computer.stick(&[5], |stick| stick.faults[0].push_back((0, Trick::Never)));
        computer.stick(&[5], |stick| stick.replies.push_back(bytes(9_000)));
        {
            let mut world = computer.world.get();
            world.server.give(1, transfer(0, 9_000), 100, &[]);
            world
                .server
                .give(2, transfer(1, 9_000), LIMIT, &bytes(9_000));
            let tricks = &mut world.paper.command_tricks;
            if is_pulled {
                tricks.push((STOP_ENDPOINT, 0, CommandTrick::Hangs));
            } else {
                tricks.push((STOP_ENDPOINT, 0, CommandTrick::Code(5)));
                tricks.push((LEAVE_SLOT, 0, CommandTrick::Hangs));
            }
        }
        computer.wait(50);
        if is_pulled {
            computer.pull(&[5]);
        }
        computer.wait(600);
        assert_eq!(computer.world.get().server.gone.len(), 1);
        assert_eq!(computer.world.get().server.done, []);
        assert!(computer.stick(&[6], |stick| stick.received.is_empty()));
        computer.try_keyboard(&[8]);
        computer.wait(2_000);
        let done = computer.world.get().server.done.remove(0);
        assert_eq!((done.device, done.ending), (2, Ending::Worked));
    }
}

/// When a controller stops an endpoint, it can say that the number of missing bytes means nothing.
#[test]
fn a_stop_without_a_length() {
    for has_vague_stops in [false, true] {
        let build = Build {
            has_vague_stops,
            ..Build::default()
        };
        let mut computer = Computer::with(build, |world| world.server.start());
        computer.plug(&[5], Device::stick());
        computer.wait(500);
        computer.stick(&[5], |stick| stick.faults[1].push_back((3, Trick::Never)));
        let done = computer.order(transfer(1, 9_000), &bytes(9_000));
        assert_eq!(done.ending, Ending::TookTooLong);
        assert_eq!(done.bytes, if has_vague_stops { 0 } else { 3 * 512 });
    }
}

/// "There is room for 16 keyboards, hubs and sticks together."
#[test]
fn sticks_need_room_too() {
    let mut computer = Computer::with(Build::default(), |world| world.server.start());
    for hub in [5, 6] {
        computer.plug(&[hub], Device::hub(Speed::High, 7));
        for port in 1..=7 {
            computer.plug(&[hub, port], Device::stick());
        }
    }
    computer.wait(8_000);
    assert_eq!(computer.known().len(), 14);
    computer.log();
    computer.plug(&[8], Device::stick());
    computer.wait(1_000);
    let line = "WARN usb/1: port 8: there are 16 keyboards, hubs and sticks already";
    assert_eq!(computer.log(), [line]);
    computer.pull(&[6, 3]);
    computer.wait(1_000);
    assert_eq!(computer.known().len(), 14);
    computer.try_stick(&[8]);
}
