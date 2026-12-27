//! `usb-disks` and `usb-devices` together: which one gets a stick, orders of both at the same time,
//! and when the driver says that it has looked at everything (`docs/spec/usb-devices.md`).
//!
//! `World::check_looked` compares each `looked` with what is really plugged in.

use protocol::Error;
use protocol::memory::Request;
use protocol::usb_devices::{Ending, MAX_BYTES, Task};
use runtime::either::Either;
use usb::{End, Service, Settings};

use crate::bus::{Device, Speed, Training, Trick};
use crate::paper::{Build, CommandTrick, STOP_ENDPOINT};
use crate::server::Done;
use crate::world::{Computer, SETTINGS, World, try_start};

/// How long an order may take in most tests, in thousandths of a second.
const LIMIT: u32 = 2_000;

/// A stick with this model, so that the tests can tell several apart.
pub fn stick(model: u16) -> Device {
    stick_with(Speed::High, model)
}

fn stick_with(speed: Speed, model: u16) -> Device {
    let mut device = Device::stick_with(speed, [1, 2], 0);
    device.description[10..12].copy_from_slice(&model.to_le_bytes());
    device
}

fn bytes(seed: usize, count: usize) -> Vec<u8> {
    let bytes = (0..count).map(|number| (seed + number * 7 + number / 253) as u8);
    bytes.collect()
}

fn computer() -> Computer {
    Computer::with_disks(Build::default(), |_| {})
}

impl Computer {
    /// The numbers and models of the sticks that a server has.
    fn at(&self, service: Service) -> Vec<(u64, u16)> {
        let mut world = self.world.get();
        let known = world.server_of(service).known.iter();
        known.map(|(number, _, model)| (*number, *model)).collect()
    }

    /// The models of the sticks that `usb-disks` has, in their order.
    pub fn models(&self) -> Vec<u16> {
        let known = self.at(Service::Disks);
        let mut models: Vec<u16> = known.iter().map(|known| known.1).collect();
        models.sort_unstable();
        models
    }

    fn give(&self, service: Service, model: u16, task: Task, limit: u32, data: &[u8]) {
        let mut world = self.world.get();
        let server = world.server_of(service);
        let known = server.known.iter().find(|known| known.2 == model);
        let (number, ..) = *known.expect("the server does not have it");
        server.give(number, task, limit, data);
    }

    fn take_done(&self, service: Service) -> Vec<Done> {
        std::mem::take(&mut self.world.get().server_of(service).done)
    }

    /// Checks that a stick works in both directions.
    #[track_caller]
    pub fn try_at(&mut self, service: Service, way: &[u8], model: u16) {
        self.take_done(service);
        let data = bytes(model.into(), 700);
        self.stick(way, |stick| {
            stick.received.clear();
            stick.replies.push_back(data.clone());
        });
        self.give(service, model, Task::Send { bytes: 700 }, LIMIT, &data);
        self.give(service, model, Task::Receive { bytes: 700 }, LIMIT, &[]);
        self.wait(100);
        let done = self.take_done(service);
        assert_eq!(done.len(), 2);
        for done in &done {
            assert_eq!((done.ending, done.bytes), (Ending::Worked, 700));
        }
        assert_eq!(done[1].data, data);
        self.stick(way, |stick| {
            assert_eq!((&stick.received, stick.lost), (&data, 0));
        });
    }

    fn resets(&self) -> usize {
        self.world.get().paper.port_resets.len()
    }

    /// When the driver has called `looked`.
    pub fn looked(&self) -> Vec<u64> {
        self.world.get().disks.looked.clone()
    }

    /// Waits until the driver has called `looked`, and returns after how many milliseconds since the
    /// start of the computer.
    #[track_caller]
    pub fn time_until_looked(&mut self) -> u64 {
        for _ in 0..3_000 {
            if let [time] = self.looked()[..] {
                return time / 1_000;
            }
            self.wait(10);
        }
        panic!("the driver does not look: {:?}", self.log());
    }
}

/// "First, but only if `usb` has the setting `disks=yes`." "If the answer of `usb-disks` is 0, it
/// offers the device to `usb-devices` at once, under a new number."
#[test]
fn a_stick_that_the_first_server_does_not_want() {
    for refusal in [None, Some(Error::LimitReached.into())] {
        let mut computer = computer();
        computer.plug(&[5], stick(1));
        computer.wait(500);
        assert_eq!(computer.at(Service::Disks), [(1, 1)]);
        assert_eq!(computer.world.get().server.attempts, [0; 0]);
        computer.world.get().disks.refuses = Some(refusal);
        computer.plug(&[6], stick(2));
        computer.wait(500);
        assert_eq!(computer.at(Service::Disks), [(1, 1)]);
        assert_eq!(computer.at(Service::Devices), [(3, 2)]);
        let world = computer.world.get();
        // Nothing has happened with it in between.
        let (offer, next) = (world.disks.offers[1], world.server.offers[0]);
        assert_eq!((offer.1, next.1), (2, 3));
        assert!(next.0 - offer.0 < 100, "at once");
        assert_eq!(world.disks.gone, [(0, 0); 0]);
        drop(world);
        assert_eq!(computer.resets(), 2, "one for each");
        computer.try_at(Service::Disks, &[5], 1);
        computer.try_at(Service::Devices, &[6], 2);

        // Nobody wants it.
        computer.world.get().server.refuses = Some(refusal);
        computer.plug(&[7], stick(3));
        computer.wait(10_000);
        assert_eq!(computer.world.get().disks.last, 4);
        assert_eq!(computer.world.get().server.last, 5);
        assert_eq!(computer.resets(), 3);
        assert_eq!(computer.world.get().paper.count_slots(), 2);
    }
}

/// "It never goes back", also if `usb-devices` ends, or if the driver has to begin with the device
/// anew. Only one that is plugged in again is another device.
#[test]
fn a_stick_never_goes_back() {
    let mut computer = computer();
    computer.world.get().disks.refuses = Some(None);
    computer.plug(&[5], stick(1));
    computer.wait(500);
    computer.world.get().disks.refuses = None;
    assert_eq!(computer.at(Service::Devices), [(2, 1)]);
    computer.world.get().server.end();
    computer.world.get().server.start();
    computer.wait(1_500);
    assert_eq!(computer.at(Service::Devices), [(3, 1)]);
    computer.world.get().paper.switch_port_off(5);
    computer.wait(500);
    assert_eq!(computer.at(Service::Devices), [(4, 1)]);
    assert_eq!(computer.world.get().disks.offers.len(), 1);
    computer.pull(&[5]);
    computer.wait(100);
    computer.plug(&[5], stick(1));
    computer.wait(500);
    assert_eq!(computer.at(Service::Disks), [(5, 1)]);
}

/// "If `usb-disks` is not there […], `usb` does not ask for it again, and offers its devices to
/// `usb-devices` from then on."
#[test]
fn a_first_server_that_is_missing() {
    let mut computer = Computer::with_disks(Build::default(), |world| world.disks.end());
    computer.plug(&[5], stick(1));
    computer.wait(500);
    assert_eq!(computer.world.get().disks.attempts.len(), 1);
    assert_eq!(computer.at(Service::Devices), [(1, 1)]);
    assert_eq!(computer.resets(), 1, "nobody had it");
    computer.world.get().disks.start();
    computer.plug(&[6], stick(2));
    computer.wait(10_000);
    assert_eq!(computer.world.get().disks.attempts.len(), 1);
    assert_eq!(computer.at(Service::Devices), [(1, 1), (2, 2)]);
    assert_eq!(computer.looked(), [0; 0]);
    computer.try_at(Service::Devices, &[6], 2);

    // Without a stick, `looked` is the reason to connect, and once is enough too.
    let mut computer = Computer::with_disks(Build::default(), |world| world.disks.end());
    computer.wait(10_000);
    assert_eq!(computer.world.get().disks.attempts.len(), 1);
}

/// "If `usb-disks` […] ends, […] also those that `usb-disks` had. Each of those is reset first."
/// The order in progress is given up, and the other server notices nothing.
#[test]
fn the_first_server_can_end_at_any_moment() {
    for (side, hangs) in [(0, false), (0, true), (1, false), (1, true)] {
        for time in [0, 100, 400, 1_000, 3_000, 50_000, 2_100_000] {
            let mut computer = computer();
            computer.world.get().paper.data_time = 300;
            computer.plug(&[5], stick(1));
            computer.plug(&[7], stick(3));
            computer.wait(500);
            computer.world.get().disks.refuses = Some(None);
            computer.plug(&[6], stick(2));
            computer.wait(500);
            computer.stick(&[5], |stick| {
                stick.replies.push_back(bytes(1, 40_000));
                if hangs {
                    stick.faults[side].push_back((7, Trick::Never));
                }
            });
            let task = [
                Task::Receive { bytes: 40_000 },
                Task::Send { bytes: 40_000 },
            ][side];
            computer.give(Service::Disks, 1, task, LIMIT, &bytes(1, 40_000));
            computer.world.get().after(time, |world| world.disks.end());
            computer.wait(time / 1_000 + 1_000);
            // The numbers 1 to 4 are in use already.
            let mut numbers = computer.at(Service::Devices);
            numbers.sort_unstable();
            assert_eq!(numbers.len(), 3, "{time}");
            assert_eq!(numbers[0], (4, 2), "it has the same number as before");
            assert_eq!((numbers[1].0, numbers[2].0), (5, 6));
            assert_eq!(computer.resets(), 5, "two more");
            computer.world.get().disks.start();
            for (port, model) in [(5, 1), (6, 2), (7, 3)] {
                computer.stick(&[port], |stick| stick.faults[side].clear());
                computer.try_at(Service::Devices, &[port], model);
            }
            assert_eq!(computer.world.get().disks.attempts.len(), 1);
        }
    }
}

/// "If the server has ended with that, it had the device": it ends while it answers `arrived`.
#[test]
fn the_first_server_can_end_with_an_offer() {
    let mut computer = computer();
    computer.world.get().disks.crashes = 1;
    computer.plug(&[5], stick(1));
    computer.wait(1_000);
    assert_eq!(computer.world.get().disks.last, 1);
    assert_eq!(computer.at(Service::Devices), [(2, 1)]);
    assert_eq!(computer.resets(), 2);
    computer.try_at(Service::Devices, &[5], 1);
}

/// "If `usb-devices` ends twice while it has the same device": an end of `usb-disks` is none of them.
#[test]
fn only_the_ends_of_the_second_server_count() {
    let mut computer = computer();
    computer.plug(&[5], stick(1));
    computer.wait(500);
    computer.world.get().disks.end();
    computer.wait(500);
    let restart = |computer: &mut Computer| {
        computer.world.get().server.end();
        computer.world.get().server.start();
        computer.wait(1_500);
    };
    restart(&mut computer);
    assert_eq!(computer.at(Service::Devices), [(3, 1)]);
    computer.try_at(Service::Devices, &[5], 1);
    computer.log();
    restart(&mut computer);
    assert_eq!(computer.at(Service::Devices), []);
    let line = "WARN usb/1: port 5: ignored, the server for sticks has ended twice with it";
    assert_eq!(computer.log(), [line]);
}

/// "If `usb-devices` ends twice while it has the same device": it never had the second stick, because
/// it was gone before the driver has offered that. Its signal comes at once, or much later.
#[test]
fn an_end_counts_only_for_the_stick_that_the_server_had() {
    for delay in [0, 1, 5, 50] {
        for has_disks in [false, true] {
            let change = |world: &mut World| {
                world.server.end();
                for (port, model) in [(5, 1), (6, 2)] {
                    world.paper.plug(&[port], Some(stick(model)));
                }
            };
            let mut computer = if has_disks {
                Computer::with_disks(Build::default(), |world| {
                    change(world);
                    world.disks.end();
                })
            } else {
                Computer::with(Build::default(), change)
            };
            for _ in 0..2 {
                computer.wait(1_500);
                let mut world = computer.world.get();
                world.server.ends_after = 1;
                world.server.start();
                world.hears_ends_at = u64::MAX;
                drop(world);
                // Until it has ended.
                while computer.world.get().server.ends_after > 0 {
                    computer.wait(1);
                }
                computer.wait(delay);
                computer.world.get().hears_ends_at = 0;
                computer.wait(1_500);
            }
            computer.world.get().server.start();
            computer.wait(2_500);
            let offers = computer.world.get().server.offers.clone();
            let models: Vec<u16> = offers.iter().map(|(.., model)| *model).collect();
            assert_eq!(models, [1, 1, 2], "{delay}: {:?}", computer.log());
            assert_eq!(computer.at(Service::Devices).len(), 1);
            computer.try_at(Service::Devices, &[6], 2);
        }
    }
}

/// The order 7 from `usb-disks`: "resets the port of the device, gets it ready like a new one, and
/// offers it to `usb-devices`, under a new number". There is neither `gone` nor `done`.
#[test]
fn the_first_server_passes_a_stick_on() {
    for (port, speed) in [(5, Speed::High), (2, Speed::Super)] {
        let mut computer = computer();
        computer.plug(&[port], stick_with(speed, 1));
        computer.wait(500);
        computer.plug(&[6], stick(2));
        computer.wait(1_000);
        // It is in the middle of something.
        computer.stick(&[port], |stick| {
            stick.faults[0].push_back((1, Trick::Stall));
            stick.replies.push_back(bytes(1, 2_000));
        });
        computer.give(
            Service::Disks,
            1,
            Task::Receive { bytes: 2_000 },
            LIMIT,
            &[],
        );
        computer.give(Service::Disks, 1, Task::PassOn, LIMIT, &[]);
        computer.give(Service::Disks, 2, Task::ClearSending, LIMIT, &[]);
        let id = computer.world.get().paper.device(&[port]).unwrap().resets;
        computer.wait(1_000);
        assert_eq!(computer.at(Service::Disks), [(2, 2)]);
        assert_eq!(computer.at(Service::Devices), [(3, 1)]);
        let resets = computer.world.get().paper.device(&[port]).unwrap().resets;
        assert_eq!(resets, id + 1);
        assert_eq!(computer.world.get().disks.gone, [(0, 0); 0]);
        assert_eq!(computer.world.get().disks.done.len(), 2);
        computer.try_at(Service::Devices, &[port], 1);
        computer.try_at(Service::Disks, &[6], 2);
        computer.pull(&[port]);
        computer.wait(100);
        assert_eq!(computer.world.get().disks.gone, [(0, 0); 0]);
        assert_eq!(computer.world.get().server.gone.len(), 1);
    }
}

/// `docs/spec/usb.md`: "When `stick-disk` passes it on, the attempts are counted anew."
#[test]
fn a_passed_stick_has_three_new_attempts() {
    // Every request of an attempt counts, so the first one of the next two attempts fails.
    for failures in [2, 3] {
        let mut computer = computer();
        let mut device = stick(1);
        device.tricks.insert(0, Trick::Stall);
        device.tricks.insert(1, Trick::Stall);
        computer.plug(&[5], device);
        computer.wait(2_000);
        assert_eq!(computer.at(Service::Disks), [(1, 1)]);
        assert_eq!(computer.resets(), 3);
        {
            let mut world = computer.world.get();
            let device = world.paper.device(&[5]).unwrap();
            for number in 0..failures {
                device.tricks.insert(device.asked + number, Trick::Stall);
            }
        }
        computer.give(Service::Disks, 1, Task::PassOn, LIMIT, &[]);
        computer.wait(3_000);
        if failures == 2 {
            assert_eq!(computer.at(Service::Devices), [(2, 1)]);
        } else {
            assert_eq!(computer.at(Service::Devices), []);
        }
        assert_eq!(computer.resets(), 6);
    }
}

/// "From `usb-devices`, it means the same as 6."
#[test]
fn the_second_server_cannot_pass_a_stick_on() {
    for has_disks in [false, true] {
        let mut computer = if has_disks {
            Computer::with_disks(Build::default(), |world| world.disks.refuses = Some(None))
        } else {
            Computer::with(Build::default(), |world| world.server.start())
        };
        computer.plug(&[5], stick(1));
        computer.wait(500);
        computer.world.get().disks.refuses = None;
        computer.give(Service::Devices, 1, Task::PassOn, LIMIT, &[]);
        computer.wait(10_000);
        assert_eq!(computer.at(Service::Devices), []);
        assert_eq!(computer.at(Service::Disks), []);
        assert_eq!(computer.resets(), 1);
        assert_eq!(computer.world.get().paper.count_slots(), 0);
        computer.pull(&[5]);
        computer.wait(100);
        assert_eq!(computer.world.get().server.gone, [(0, 0); 0]);
    }
}

/// A computer where each server has a stick: `usb-disks` the one at port 5, with the model 1, and
/// `usb-devices` the one at port 6, with the model 2.
fn with_both() -> Computer {
    let mut computer = computer();
    computer.plug(&[5], stick(1));
    computer.wait(1_500);
    computer.world.get().disks.refuses = Some(None);
    computer.plug(&[6], stick(2));
    computer.wait(500);
    assert_eq!(computer.at(Service::Disks), [(1, 1)]);
    assert_eq!(computer.at(Service::Devices), [(3, 2)]);
    computer
}

/// The port and the model of the stick that a server has after [`with_both`].
fn place(service: Service) -> (u8, u16) {
    match service {
        Service::Disks => (5, 1),
        Service::Devices => (6, 2),
    }
}

/// The time that each of ten orders for one server takes, one after another, in microseconds. If
/// `hangs`, the stick of the other server does not answer all the time.
fn times(service: Service, hangs: Option<usize>) -> Vec<u64> {
    let mut computer = with_both();
    let other = Service::ALL.into_iter().find(|other| *other != service);
    let other = other.unwrap();
    let ((port, model), (silent, silent_model)) = (place(service), place(other));
    if let Some(side) = hangs {
        computer.stick(&[silent], |stick| {
            stick.faults[side].push_back((3, Trick::Never));
            stick.replies.push_back(bytes(0, 9_000));
        });
        let task = [Task::Receive { bytes: 9_000 }, Task::Send { bytes: 9_000 }][side];
        computer.give(other, silent_model, task, 10_000, &bytes(0, 9_000));
        computer.wait(100);
    }
    let mut times = Vec::new();
    for number in 0..10 {
        let data = bytes(number, 20_000);
        let task = if number % 2 == 0 {
            Task::Send { bytes: 20_000 }
        } else {
            computer.stick(&[port], |stick| stick.replies.push_back(data.clone()));
            Task::Receive { bytes: 20_000 }
        };
        let start = computer.world.get().now;
        computer.give(service, model, task, LIMIT, &data);
        computer.wait(200);
        let [done] = &computer.take_done(service)[..] else {
            panic!("the order {number} has not ended");
        };
        assert_eq!((done.ending, done.bytes), (Ending::Worked, 20_000));
        times.push(done.time - start);
    }
    assert_eq!(computer.take_done(other), []);
    if hangs.is_some() {
        computer.wait(10_000);
        let done = computer.take_done(other);
        assert_eq!(done[0].ending, Ending::TookTooLong);
    }
    times
}

/// "If both servers have an order, `usb` carries them out at the same time […]. So a slow stick at
/// one server never holds up the other one." Not even by the time of a single packet.
#[test]
fn a_stick_that_hangs_does_not_delay_the_other_server() {
    for service in Service::ALL {
        let alone = times(service, None);
        for side in [0, 1] {
            let together = times(service, Some(side));
            for (alone, together) in alone.iter().zip(&together) {
                // Each access to a register takes 1 µs, and the driver looks at more now.
                assert!(*together < alone + 60, "{together} instead of {alone}");
            }
        }
    }
}

/// Orders of both servers, in all directions and at the same time. "Each with a buffer […] of its
/// own": each one gets its own bytes. The paper fails the test if two jobs share RAM.
#[test]
fn both_servers_move_data_at_the_same_time() {
    for (first, second) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let mut computer = with_both();
        computer.world.get().paper.data_time = 20_000;
        let count = MAX_BYTES as usize;
        for (service, side) in [(Service::Disks, first), (Service::Devices, second)] {
            let (port, model) = place(service);
            let data = bytes(model.into(), count);
            computer.stick(&[port], |stick| stick.replies.push_back(data.clone()));
            let bytes = MAX_BYTES;
            let task = [Task::Receive { bytes }, Task::Send { bytes }][side];
            computer.give(service, model, task, LIMIT, &data);
        }
        let start = computer.world.get().now;
        computer.wait(1_000);
        for (service, side) in [(Service::Disks, first), (Service::Devices, second)] {
            let (port, model) = place(service);
            let data = bytes(model.into(), count);
            let done = computer.take_done(service).remove(0);
            assert_eq!((done.ending, done.bytes), (Ending::Worked, MAX_BYTES));
            // One after the other would take 320 ms.
            assert!(done.time - start < 200_000, "{}", done.time - start);
            if side == 0 {
                assert!(done.data == data);
            } else {
                computer.stick(&[port], |stick| assert!(stick.received == data));
            }
        }
    }
}

/// "Each with […] a time limit of its own", and the requests of an order have that of their order.
#[test]
fn each_order_has_a_time_of_its_own() {
    for task in [Task::Send { bytes: 9_000 }, Task::Reset] {
        for limits in [(200, 700), (700, 200)] {
            let mut computer = with_both();
            let start = computer.world.get().now;
            for (service, limit) in [(Service::Disks, limits.0), (Service::Devices, limits.1)] {
                let (port, model) = place(service);
                computer.stick(&[port], |stick| {
                    stick.faults[1].push_back((2, Trick::Never));
                });
                let mut world = computer.world.get();
                let device = world.paper.device(&[port]).unwrap();
                device.tricks.insert(device.asked, Trick::Never);
                drop(world);
                computer.give(service, model, task, limit, &bytes(0, 9_000));
            }
            computer.wait(1_500);
            for (service, limit) in [(Service::Disks, limits.0), (Service::Devices, limits.1)] {
                let done = computer.take_done(service).remove(0);
                assert_eq!(done.ending, Ending::TookTooLong);
                let time = (done.time - start) / 1_000;
                let limit = u64::from(limit);
                assert!((limit..limit + 25).contains(&time), "{time} for {limit}");
            }
        }
    }
}

/// A stick refuses a request or a packet of its order. The order of the other server, which is in
/// progress at the same time, works all the same.
#[test]
fn an_error_belongs_to_one_order() {
    for task in [Task::Reset, Task::Send { bytes: 40_000 }] {
        for service in Service::ALL {
            let mut computer = with_both();
            computer.world.get().paper.data_time = 5_000;
            for one in Service::ALL {
                let (port, model) = place(one);
                if one == service {
                    let mut world = computer.world.get();
                    let device = world.paper.device(&[port]).unwrap();
                    device.tricks.insert(device.asked, Trick::Stall);
                    device.as_stick().faults[1].push_back((2, Trick::Stall));
                }
                computer.give(one, model, task, LIMIT, &bytes(0, 40_000));
            }
            computer.wait(1_000);
            for one in Service::ALL {
                let done = computer.take_done(one).remove(0);
                if one == service {
                    assert_eq!(done.ending, Ending::Refused);
                } else {
                    assert_eq!((done.ending, done.bytes), (Ending::Worked, task.bytes()));
                }
            }
        }
    }
}

/// One stick is gone, and the controller does not stop its endpoint. The next order of the same
/// server waits for the RAM, and those of the other server do not.
#[test]
fn only_the_same_server_waits_for_the_ram() {
    let mut computer = computer();
    computer.plug(&[5], stick(1));
    computer.wait(500);
    computer.plug(&[7], stick(3));
    computer.wait(1_000);
    computer.world.get().disks.refuses = Some(None);
    computer.plug(&[6], stick(2));
    computer.wait(500);
    computer.stick(&[5], |stick| stick.faults[1].push_back((0, Trick::Never)));
    let task = Task::Send { bytes: 9_000 };
    computer.give(Service::Disks, 1, task, LIMIT, &bytes(1, 9_000));
    computer.give(Service::Disks, 3, task, LIMIT, &bytes(3, 9_000));
    computer
        .world
        .get()
        .paper
        .command_tricks
        .push((STOP_ENDPOINT, 0, CommandTrick::Hangs));
    computer.wait(50);
    computer.pull(&[5]);
    computer.wait(50);
    for _ in 0..5 {
        computer.try_at(Service::Devices, &[6], 2);
    }
    assert_eq!(computer.take_done(Service::Disks), []);
    assert!(computer.stick(&[7], |stick| stick.received.is_empty()));
    computer.wait(2_000);
    let done = computer.take_done(Service::Disks);
    assert_eq!((done.len(), done[0].ending), (1, Ending::Worked));
}

/// "The next one of the same server comes only after `done`", also if a server gives out nonsense
/// without end. The other one gets its orders all the same.
#[test]
fn a_server_without_sense_does_not_hold_up_the_other() {
    for service in Service::ALL {
        let mut computer = with_both();
        let other = Service::ALL.into_iter().find(|other| *other != service);
        let other = other.unwrap();
        {
            let mut world = computer.world.get();
            let server = world.server_of(service);
            server.nonsense = Some(protocol::usb_devices::Order {
                number: 5.try_into().unwrap(),
                // The device of the other server, which this one does not have.
                device: if service == Service::Disks { 3 } else { 1 },
                task: Task::Forget,
                milliseconds: 0,
            });
            server.has_signalled = true;
        }
        computer.wait(100);
        assert!(computer.world.get().server_of(service).fetches > 100);
        let (port, model) = place(other);
        computer.try_at(other, &[port], model);
    }
}

/// `docs/spec/init.md` gives a driver few Pages if there are many. Only `disks=yes` needs 16 more.
#[test]
fn the_second_area_costs_nothing_without_the_setting() {
    for own in [0, 3, 128] {
        for disks in [false, true] {
            let build = Build {
                own_pages: own,
                ..Build::default()
            };
            let settings = Settings { disks, ..SETTINGS };
            let (world, computer) = try_start(build, settings, |_| {});
            drop(computer.unwrap());
            let world = world.get();
            let server = world.root.server();
            let requests = server.requests().iter();
            let is_ram = |request: &Either<Request, _>| {
                matches!(request, Either::First(Request::DevicePages { .. }))
            };
            let count = requests.filter(|(_, request)| is_ram(request)).count();
            let pages = own as usize + if disks { 56 } else { 40 };
            assert_eq!(4 * count, pages.next_multiple_of(4));
        }
    }
}

// --- looked ---

/// "1 second has passed since the power of the last port was switched on", and nothing is there.
#[test]
fn an_empty_computer_is_looked_at_after_a_second() {
    let mut computer = computer();
    let time = computer.time_until_looked();
    assert!((1_000..1_060).contains(&time), "{time}");
    // "A driver calls it once."
    computer.plug(&[5], stick(1));
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.wait(5_000);
    assert_eq!(computer.looked().len(), 1);
    assert_eq!(computer.at(Service::Disks), [(1, 1)]);
}

/// Sticks, keyboards and others that are there at the start. Every one is offered before the call.
#[test]
fn everything_at_the_start_is_offered_first() {
    let mut computer = Computer::with_disks(Build::default(), |world| {
        let devices = [
            (1, stick_with(Speed::Super, 1)),
            (2, Device::camera(Speed::Super)),
            (5, stick(2)),
            (6, Device::printer()),
            (7, stick_with(Speed::Full, 3)),
            (8, Device::keyboard()),
        ];
        for (port, device) in devices {
            world.paper.plug(&[port], Some(device));
        }
    });
    let time = computer.time_until_looked();
    assert!((1_000..1_500).contains(&time), "{time}");
    assert_eq!(computer.models(), [1, 2, 3]);
}

/// "Also of each hub that it has found": hubs behind hubs, whose ports get power one after the other.
/// The paper checks each port.
#[test]
fn hubs_are_looked_at_too() {
    let mut last = 0;
    for depth in 1..=5 {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            let mut way = vec![5];
            for _ in 0..depth {
                world.paper.plug(&way, Some(Device::hub(Speed::High, 4)));
                way.push(3);
            }
            world.paper.plug(&way, Some(stick(1)));
        });
        // Each one has to be found first.
        let time = computer.time_until_looked();
        assert!(time > last + 100, "{time} after {last}");
        last = time;
        assert_eq!(computer.at(Service::Disks), [(1, 1)], "{depth}");
    }
    assert!(last < 5_000, "{last}");
}

/// A device that comes at any moment before the call counts too, also behind a hub.
#[test]
fn a_device_can_come_right_before_the_call() {
    let mut early = 0;
    for way in [&[5][..], &[6, 2], &[1]] {
        for time in (0..2_100).step_by(13) {
            let mut computer = Computer::with_disks(Build::default(), |world| {
                let hub = Device::hub(Speed::High, 4);
                world.paper.plug(&[6], Some(hub));
            });
            // The ports of the hub have no power before that.
            computer.wait(300 + time);
            let has_looked = !computer.looked().is_empty();
            let speed = if way == [1] {
                Speed::Super
            } else {
                Speed::High
            };
            computer.plug(way, stick_with(speed, 1));
            let time = computer.time_until_looked();
            if !has_looked {
                early += 1;
                let plugged = computer.world.get().paper.device(way).unwrap().plugged_at;
                // Only what comes within the last moment can be missed.
                let is_missed = computer.at(Service::Disks).is_empty();
                assert!(!is_missed || 1_000 * time < plugged + 31_000);
            }
            computer.wait(1_000);
            assert_eq!(computer.at(Service::Disks), [(1, 1)]);
        }
    }
    assert!(early > 100);
}

/// Lets every request to a device fail from this one on. Its address is number 0, the requests 1 to 4
/// read what it is, and after that it is used.
fn failing(mut device: Device, from: usize, trick: &Trick) -> Device {
    let tricks = (from..from + 100).map(|number| (number, trick.clone()));
    device.tricks.extend(tricks);
    device
}

/// A computer with this device at port 5, and with another stick, which could be a copy.
pub fn with_copy(device: Device) -> Computer {
    Computer::with_disks(Build::default(), |world| {
        let is_hub = device.hub.is_some();
        world.paper.plug(&[5], Some(device));
        if is_hub {
            world.paper.plug(&[5, 1], Some(stick(1)));
        }
        world.paper.plug(&[7], Some(stick(7)));
    })
}

/// Checks that the device at port 5 keeps the driver from calling `looked`, until it is pulled out.
#[track_caller]
pub fn check_unknown(mut computer: Computer) {
    computer.wait(20_000);
    assert_eq!(computer.looked(), [0; 0]);
    assert_eq!(computer.models(), [7]);
    let log = computer.log();
    let is_line = |line: &&String| line.starts_with(DOUBT);
    assert_eq!(log.iter().filter(is_line).count(), 1, "{log:?}");
    computer.pull(&[5]);
    // It can come back at once, also at another port.
    computer.wait(990);
    assert_eq!(computer.looked(), [0; 0]);
    computer.wait(100);
    assert_eq!(computer.looked().len(), 1);
}

/// How the line begins that says why the device at port 5 keeps the driver from calling `looked`.
pub const DOUBT: &str = "WARN usb/1: port 5: keeps Hyle from choosing a stick, because ";

/// "A device that has failed all 3 attempts keeps the driver from calling it […]. It could be the
/// right stick, or a hub with this stick behind it, and a copy could be at another port. The log says
/// which port it is. As soon as somebody pulls the device out, it does not count any more."
#[test]
fn a_device_that_fails_can_be_the_right_stick() {
    let speeds = [Speed::High, Speed::Full];
    let devices = || {
        let hubs = speeds.map(|speed| Device::hub(speed, 4));
        let sticks = speeds.map(|speed| stick_with(speed, 1));
        hubs.into_iter().chain(sticks)
    };
    for trick in [Trick::Stall, Trick::Never] {
        // The last ones only fail after they have said what they are.
        for from in 0..=5 {
            for device in devices() {
                let mut computer = with_copy(failing(device, from, &trick));
                computer.wait(15_000);
                let log = computer.log();
                let is_line = |line: &&String| {
                    line.starts_with("WARN usb/1: port 5: the device does not work: ")
                };
                assert_eq!(log.iter().filter(is_line).count(), 1, "{from}: {log:?}");
                check_unknown(computer);
            }
        }
    }
}

/// "Unless the driver has read before that it is neither a hub nor a device with storage." From the request 5 on,
/// only the first attempt gets that far.
#[test]
fn a_foreign_device_can_fail() {
    for trick in [Trick::Stall, Trick::Never] {
        for foreign in [Device::keyboard, Device::printer] {
            for from in 0..=4 {
                check_unknown(with_copy(failing(foreign(), from, &trick)));
            }
            for from in 5..=8 {
                let mut computer = with_copy(failing(foreign(), from, &trick));
                let time = computer.time_until_looked();
                assert!(time < 5_000, "{time}");
                assert_eq!(computer.models(), [7]);
                computer.pull(&[5]);
                computer.wait(1_000);
                assert_eq!(computer.looked().len(), 1);
            }
        }
    }
}

/// A hub that Hyle cannot use is a hub all the same.
#[test]
fn a_useless_hub_can_have_the_right_stick() {
    let mut hub = Device::hub(Speed::High, 4);
    hub.configuration = crate::bus::configure(&[]);
    check_unknown(with_copy(hub));
}

/// A stick works, breaks down before the decision, and fails from then on.
#[test]
fn a_stick_can_fail_after_it_was_offered() {
    let mut computer = with_copy(stick(1));
    computer.wait(500);
    assert_eq!(computer.models(), [1, 7]);
    {
        let mut world = computer.world.get();
        world.paper.device(&[5]).unwrap().always = Some(Trick::Stall);
        world.paper.switch_port_off(5);
    }
    check_unknown(computer);
}

/// While the driver waits for a device that fails, another one comes behind a hub. The hub reports
/// that only later, so the driver asks it once more right before the call.
#[test]
fn a_device_can_come_while_another_one_fails() {
    let start = || {
        Computer::with_disks(Build::default(), |world| {
            let device = failing(Device::keyboard(), 5, &Trick::Never);
            world.paper.plug(&[5], Some(device));
            world.paper.plug(&[6], Some(Device::hub(Speed::High, 4)));
        })
    };
    let end = start().time_until_looked();
    for before in (40..300).step_by(10) {
        let mut computer = start();
        let now = computer.world.get().now / 1_000;
        computer.wait(end - before - now);
        assert_eq!(computer.looked(), [0; 0]);
        computer.plug(&[6, 2], stick(2));
        computer.time_until_looked();
        assert_eq!(computer.at(Service::Disks), [(1, 2)], "{before}");
    }
}

/// "For a port of USB 3 whose connection fails, that means after the 3 quick resets."
#[test]
fn a_connection_that_fails_is_waited_for() {
    for failures in 0..=5 {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            let mut device = stick_with(Speed::Super, 1);
            device.trainings = vec![Training::Compliance; failures].into();
            world.paper.plug(&[2], Some(device));
        });
        let time = computer.time_until_looked();
        let known = computer.at(Service::Disks);
        let resets = computer.world.get().paper.link_resets.len();
        if failures <= 3 {
            assert_eq!(known, [(1, 1)], "{failures}, {time}");
            assert_eq!(resets, failures);
        } else {
            assert_eq!(known, [], "{failures}, {time}");
            assert_eq!(resets, 3);
            // Three resets, one second after another, and one more second to see that the last one
            // has not helped. Then the stick has a second for its way to the other half.
            assert!((5_000..5_200).contains(&time), "{time}");
        }
    }
}

/// A hub of USB 3 is two devices. Its half for USB 2 can come a little later, with a stick behind it.
#[test]
fn a_hub_of_usb_3_is_looked_at_through_its_other_half() {
    for later in [0, 200, 700, 1_400] {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            world.paper.plug(&[2], Some(Device::fast_hub()));
            world.after(1_000 * later, |world| {
                let hub = Device::hub(Speed::High, 4);
                world.paper.plug(&[6], Some(hub));
                world.paper.plug(&[6, 1], Some(stick(1)));
            });
        });
        computer.time_until_looked();
        assert_eq!(computer.at(Service::Disks), [(1, 1)], "{later}");
    }
}

/// "The second begins anew whenever the driver switches off the USB 3 half of a hub." The other half
/// is there from the start on, and the stick behind the hub moves there only after the switch.
#[test]
fn a_stick_moves_when_its_half_of_the_hub_is_switched_off() {
    for trainings in 0..=3 {
        for has_inner_hub in [false, true] {
            for after in [5, 20, 50, 100, 200, 400, 900] {
                let build = Build {
                    has_inner_hub,
                    ..Build::default()
                };
                let mut computer = Computer::with_disks(build, |world| {
                    let mut hub = Device::fast_hub();
                    hub.trainings = vec![Training::Compliance; trainings].into();
                    let paper = &mut world.paper;
                    paper.plug(&[2], Some(hub));
                    paper.plug(&[6], Some(Device::hub(Speed::High, 4)));
                    paper.plug(&[7], Some(stick(7)));
                    let device = Some(stick(1));
                    let mut way = vec![6, 1];
                    if has_inner_hub {
                        // The hub at port 6 is a part of the controller.
                        let half = Device::hub(Speed::High, 4);
                        paper.plug(&[6, 3], Some(half));
                        way = vec![6, 3, 1];
                    }
                    paper.movers.push((2, 1_000 * after, way, device));
                });
                computer.time_until_looked();
                let models = computer.models();
                assert_eq!(models, [1, 7], "{trainings}, {has_inner_hub}, {after}");
            }
        }
    }
}

/// "Or when a port of USB 3 gives up": then the stick itself moves to the other half.
#[test]
fn a_stick_moves_when_its_port_of_usb_3_gives_up() {
    let start = || {
        Computer::with_disks(Build::default(), |world| {
            let mut device = stick_with(Speed::Super, 1);
            device.trainings = vec![Training::Compliance; 100].into();
            world.paper.plug(&[2], Some(device));
            world.paper.plug(&[7], Some(stick(7)));
        })
    };
    let mut computer = start();
    computer.time_until_looked();
    let (_, last) = computer.world.get().paper.link_resets[2];
    // The next look at the port is a second after the third reset.
    for after in [1_020, 1_050, 1_100, 1_200, 1_400, 1_900] {
        let mut computer = start();
        let now = computer.world.get().now;
        computer
            .world
            .get()
            .after(last + 1_000 * after - now, |world| {
                world.paper.plug(&[6], Some(stick(2)));
            });
        computer.time_until_looked();
        assert_eq!(computer.models(), [2, 7], "{after}");
    }
}

/// A connection that is still being trained says that nothing is there, and that is no failure.
#[test]
fn a_slow_training_is_waited_for() {
    for time in (600..1_000).step_by(10) {
        let mut computer = computer();
        let now = computer.world.get().now / 1_000;
        computer.wait(time - now);
        let mut device = stick_with(Speed::Super, 1);
        device.trainings.push_back(Training::Slow);
        computer.plug(&[2], device);
        computer.time_until_looked();
        // What comes within the last moment can be missed.
        let looked = computer.looked()[0] / 1_000;
        if looked > time + 30 {
            assert_eq!(computer.at(Service::Disks), [(1, 1)], "{time}");
        }
    }
}

/// A stick or a hub for which there is no room was neither offered nor has it failed. So the driver
/// does not call `looked` before there is room. A keyboard is nothing for a server.
#[test]
fn a_stick_without_room_is_waited_for() {
    let plug = |last: Device| {
        Computer::with_disks(Build::default(), move |world| {
            for hub in [5, 6] {
                let device = Device::hub(Speed::High, 7);
                world.paper.plug(&[hub], Some(device));
                for port in 1..=7 {
                    let device = Device::keyboard();
                    world.paper.plug(&[hub, port], Some(device));
                }
            }
            // It comes when all others have their places.
            world.after(900_000, |world| {
                world.paper.plug(&[8], Some(last));
            });
        })
    };
    let mut computer = plug(Device::keyboard());
    computer.time_until_looked();
    let line = "WARN usb/1: port 8: there are 16 keyboards, hubs and sticks already";
    for device in [stick(1), Device::hub(Speed::High, 4)] {
        let mut computer = plug(device);
        computer.wait(16_000);
        let log = computer.log();
        assert!(log.iter().any(|other| other == line));
        let doubt = "port 8: keeps Hyle from choosing a stick, because there is no room for it";
        assert!(log.iter().any(|line| line.ends_with(doubt)), "{log:?}");
        assert_eq!(computer.looked(), [0; 0]);
        computer.pull(&[5, 1]);
        computer.time_until_looked();
    }
}

/// Nobody looks at the ports of a sixth hub, so there can be a stick of which nobody knows.
#[test]
fn a_hub_too_many_is_never_looked_at() {
    let mut computer = Computer::with_disks(Build::default(), |world| {
        let mut way = vec![5];
        for _ in 0..6 {
            world.paper.plug(&way, Some(Device::hub(Speed::High, 4)));
            way.push(3);
        }
    });
    computer.wait(20_000);
    assert_eq!(computer.looked(), [0; 0]);
    computer.pull(&[5, 3, 3, 3, 3, 3]);
    computer.time_until_looked();
}

/// "A driver that cannot use its controller never calls it, because nobody knows what is connected
/// there. It connects to `usb-disks` and ends." With another code for the end, it does not even do
/// that.
#[test]
fn a_driver_without_a_controller_has_not_looked() {
    let start = |build: Build, settings: Settings, has_message: bool| {
        let (world, result) = try_start(build, settings, |world| {
            world.disks.start();
            if !has_message {
                world.interrupt = Err(abi::Error::EmptySlot);
            }
        });
        let world = world.get();
        assert_eq!(world.disks.looked, [0; 0]);
        assert_eq!(world.server.attempts, [0; 0]);
        (result.err(), world.disks.attempts.len())
    };
    let with = Settings {
        disks: true,
        ..SETTINGS
    };
    let useless = Build {
        own_pages: 129,
        ..Build::default()
    };
    let unusable = Some(End::Unusable);
    assert_eq!(start(useless.clone(), with, true), (unusable, 1));
    assert_eq!(start(useless.clone(), SETTINGS, true), (unusable, 0));
    let cannot_start = Some(End::CannotStart);
    assert_eq!(start(Build::default(), with, false), (cannot_start, 0));
    // "With `reset=yes`, it leaves this step out."
    let reset = Settings {
        reset: true,
        ..with
    };
    assert_eq!(start(useless.clone(), reset, true), (Some(End::Done), 0));
    let senseless = Build {
        length: 0x1c,
        ..Build::default()
    };
    assert_eq!(start(senseless.clone(), with, true), (unusable, 1));
    assert_eq!(start(senseless, reset, true), (unusable, 0));
    // Without the server, nothing else changes.
    let (world, result) = try_start(useless, with, |_| {});
    assert_eq!(result.err(), unusable);
    assert_eq!(world.get().log.len(), 1);
}

/// Without a clock, nobody knows when the second is over. The full second begins with the next clock.
#[test]
fn without_a_clock_nobody_has_looked() {
    let mut computer = computer();
    computer.wait(500);
    computer.world.get().end_clock();
    computer.wait(5_000);
    assert_eq!(computer.looked(), [0; 0]);
    let now = computer.world.get().now;
    computer.world.get().has_clock = true;
    let time = 1_000 * computer.time_until_looked();
    assert!((now + 1_000_000..now + 1_100_000).contains(&time));
}

/// The sticks go to the other server during the search: "has been offered" stays true.
#[test]
fn a_stick_that_was_passed_on_is_not_waited_for() {
    let mut computer = Computer::with_disks(Build::default(), |world| {
        world.disks.first_orders = vec![(Task::PassOn, Vec::new())];
        // It waits for this server.
        world.server.end();
        world.paper.plug(&[5], Some(stick(1)));
    });
    let time = computer.time_until_looked();
    assert!((1_000..1_060).contains(&time), "{time}");
    computer.world.get().server.start();
    computer.wait(1_100);
    assert_eq!(computer.at(Service::Devices), [(2, 1)]);
}

/// "It also begins anew when a device disappears that is still open": a stick fails at the port of
/// USB 3, leaves it by itself, and comes back at the other half.
#[test]
fn a_stick_that_is_still_open_can_move_by_itself() {
    let fast = |from| failing(stick_with(Speed::Super, 1), from, &Trick::Never);
    // It hangs at each request, or takes long to train its connection.
    let slow = || {
        let mut device = stick_with(Speed::Super, 1);
        device.trainings = vec![Training::Slow; 9].into();
        device
    };
    for time in [900, 1_010, 1_280, 1_500, 2_000, 3_000, 16_000] {
        for gap in [100, 300, 600, 900] {
            for device in [fast(0), fast(3), slow()] {
                let is_slow = !device.trainings.is_empty();
                // Nothing tells of a training before the look at the end of the second.
                if is_slow && time != 1_280 {
                    continue;
                }
                let mut computer = Computer::with_disks(Build::default(), |world| {
                    world.paper.plug(&[7], Some(stick(7)));
                });
                let now = computer.world.get().now / 1_000;
                if is_slow {
                    computer.wait(time - 270 - now);
                    computer.plug(&[2], device);
                    computer.wait(270);
                } else {
                    computer.plug(&[2], device);
                    computer.wait(time - now);
                }
                assert_eq!(computer.looked(), [0; 0]);
                computer.pull(&[2]);
                computer.wait(gap);
                assert_eq!(computer.looked(), [0; 0], "{time}, {gap}");
                computer.plug(&[6], stick(2));
                computer.time_until_looked();
                assert_eq!(computer.models(), [2, 7], "{time}, {gap}");
            }
        }
    }
}

/// The same with a hub that goes, and takes a stick with it that the driver has not seen yet.
#[test]
fn a_hub_can_move_by_itself() {
    for time in [500, 900, 1_200] {
        for has_stick in [false, true] {
            let mut computer = Computer::with_disks(Build::default(), |world| {
                world.paper.plug(&[5], Some(Device::hub(Speed::High, 4)));
                world.paper.plug(&[7], Some(stick(7)));
            });
            let now = computer.world.get().now / 1_000;
            computer.wait(time - now);
            assert_eq!(computer.looked(), [0; 0]);
            if has_stick {
                computer.plug(&[5, 1], failing(stick(1), 0, &Trick::Never));
                computer.wait(30);
            }
            computer.pull(&[5]);
            computer.wait(900);
            assert_eq!(computer.looked(), [0; 0], "{time}");
            computer.plug(&[8], stick(2));
            computer.time_until_looked();
            assert_eq!(computer.models(), [2, 7]);
        }
    }
}

/// What was offered already, or is nothing for `usb-disks`, begins nothing anew.
#[test]
fn a_known_device_can_go() {
    for device in [Device::keyboard, Device::printer, || stick(1)] {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            world.paper.plug(&[5], Some(device()));
        });
        let now = computer.world.get().now / 1_000;
        computer.wait(700 - now);
        computer.pull(&[5]);
        let time = computer.time_until_looked();
        assert!(time < 1_200, "{time}");
    }
}

/// "A device has storage if any part of it has the class 8, also if `usb` cannot use this part, or uses
/// another one." It could be the right stick, so it stays open.
#[test]
fn storage_that_is_not_used_can_be_the_right_stick() {
    let reason = format!("{DOUBT}it has storage that Hyle cannot use");
    let mut both = Device::keyboard_with_storage([8, 6, 0x50]);
    // A part of another device comes before the keyboard.
    let other = [9, 4, 3, 0, 0, 0xff, 0, 0, 0];
    both.configuration.splice(9..9, other);
    both.count_configuration();
    let devices = [
        Device::new_storage(),
        Device::keyboard_with_storage([8, 6, 0x50]),
        Device::keyboard_with_storage([8, 6, 0x62]),
        both,
    ];
    for device in devices {
        let is_keyboard = device.interface.is_some();
        let mut computer = with_copy(device);
        computer.wait(3_000);
        // A keyboard still works.
        let line = if is_keyboard {
            computer.try_keyboard(&[5]);
            "usb/1: port 5: a keyboard, 046d:c31c"
        } else {
            "usb/1: port 5: Hyle cannot use this device, 04f9:0027, class 8"
        };
        assert!(computer.log().iter().any(|other| other == line));
        computer.wait(13_000);
        assert_eq!(computer.world.get().log.last().unwrap().1, reason);
        check_unknown(computer);
    }
}

/// While a hub answers, a port of USB 3 finishes its training. The driver has not read the event yet, so
/// it must not take the port for an empty one.
#[test]
fn a_training_can_end_right_before_the_call() {
    let start = |plugged: u64| {
        let computer = Computer::with_disks(Build::default(), |world| {
            world.paper.plug(&[5], Some(Device::hub(Speed::High, 7)));
            world.paper.request_time = 1_500;
        });
        let mut device = stick_with(Speed::Super, 1);
        device.trainings.push_back(Training::Slow);
        let now = computer.world.get().now;
        computer.world.get().after(plugged - now, |world| {
            world.paper.plug(&[2], Some(device));
        });
        computer
    };
    let end = start(9_000_000).time_until_looked();
    for time in (0..30_000).step_by(100) {
        // The training takes 300 ms.
        let mut computer = start(1_000 * end - 315_000 + time);
        computer.time_until_looked();
        assert_eq!(computer.at(Service::Disks), [(1, 1)], "{time}");
    }
}

/// "The same goes for a hub of USB 3 whose other half does not come."
#[test]
fn a_hub_without_its_other_half_is_never_looked_at() {
    for has_inner_hub in [false, true] {
        let build = Build {
            has_inner_hub,
            ..Build::default()
        };
        let mut computer = Computer::with_disks(build, |world| {
            world.paper.plug(&[2], Some(Device::fast_hub()));
            world.paper.plug(&[5], Some(Device::hub(Speed::High, 4)));
            world.paper.plug(&[7], Some(stick(7)));
        });
        computer.wait(60_000);
        assert_eq!(computer.looked(), [0; 0]);
        let log = computer.log();
        let is_line = |line: &&String| line.contains("port 2: ");
        let lines: Vec<_> = log.iter().filter(is_line).collect();
        assert_eq!(lines, [crate::ports::HALF_IS_MISSING]);
        let half: &[u8] = if has_inner_hub { &[5, 2] } else { &[6] };
        computer.plug(half, Device::hub(Speed::High, 4));
        computer.time_until_looked();
    }
}

/// Only a hub can be the other half of a hub. Whatever else is at the port of USB 2 at the same hole,
/// the driver goes on as if nothing were there.
#[test]
fn only_a_hub_is_the_other_half() {
    let others = || {
        // One that says only at its third attempt what it is, and one that is no keyboard.
        let mut slow = Device::keyboard();
        slow.tricks.extend([(0, Trick::Never), (1, Trick::Never)]);
        [Device::keyboard(), Device::printer(), stick(1), slow]
    };
    for (number, other) in others().into_iter().enumerate() {
        for later in [0, 300, 1_000, 2_500] {
            let mut computer = Computer::with_disks(Build::default(), |world| {
                world.paper.plug(&[2], Some(Device::fast_hub()));
                world.paper.plug(&[7], Some(stick(7)));
                let other = other.clone();
                world.after(1_000 * later, |world| {
                    world.paper.plug(&[6], Some(other));
                });
            });
            computer.wait(20_000);
            assert_eq!(computer.looked(), [0; 0], "{number}, {later}");
            let log = computer.log();
            let is_line = |line: &&String| line.contains("port 2: ");
            let lines: Vec<_> = log.iter().filter(is_line).collect();
            assert_eq!(lines, [crate::ports::HALF_IS_MISSING], "{number}, {later}");
            if number == 0 {
                computer.try_keyboard(&[6]);
            }
            // The driver notices when the hub is pulled out, and also when the right half comes.
            if later == 0 {
                computer.pull(&[2]);
            } else {
                computer.pull(&[6]);
                computer.plug(&[6], Device::hub(Speed::High, 4));
                computer.plug(&[6, 1], stick(3));
            }
            computer.time_until_looked();
            assert_eq!(computer.models().contains(&3), later != 0);
        }
    }
    // Nobody knows what it is. So the log has a line about this device, and none about the hub.
    let mut computer = with_copy(Device::printer());
    computer.pull(&[5]);
    computer.plug(&[2], Device::fast_hub());
    computer.plug(&[6], failing(stick(1), 0, &Trick::Stall));
    computer.wait(20_000);
    assert_eq!(computer.looked(), [0; 0]);
    let log = computer.log();
    assert!(!log.iter().any(|line| line.contains("port 2: ")), "{log:?}");
    assert!(log.iter().any(|line| line.contains("port 6: keeps")));
}

/// "Only the first 15 ports of a hub count." The right stick can be at another one.
#[test]
fn a_hub_with_more_than_15_ports_is_never_looked_at() {
    with_copy(Device::hub(Speed::High, 15)).time_until_looked();
    for ports in [16, 31] {
        let mut computer = with_copy(Device::hub(Speed::High, ports));
        computer.plug(&[5, 16], stick(3));
        computer.wait(20_000);
        assert_eq!(computer.looked(), [0; 0]);
        // What is at the other ports works.
        assert_eq!(computer.models(), [1, 7]);
        let reason = "it is a hub with more than 15 ports, and Hyle does not see the others";
        let line = format!("{DOUBT}{reason}");
        let log = computer.log();
        assert_eq!(log.iter().filter(|other| **other == line).count(), 1);
        computer.pull(&[5]);
        computer.time_until_looked();
    }
}

/// While a hub answers slowly, a connection fails at a port of USB 3. No event tells that.
#[test]
fn a_connection_can_fail_right_before_the_call() {
    let start = || {
        Computer::with_disks(Build::default(), |world| {
            world.paper.plug(&[5], Some(Device::hub(Speed::High, 7)));
            world.paper.request_time = 15_000;
        })
    };
    let end = start().time_until_looked();
    for before in (0..150).step_by(5) {
        let mut computer = start();
        let now = computer.world.get().now / 1_000;
        computer.wait(end - before - now);
        assert_eq!(computer.looked(), [0; 0]);
        let mut device = stick_with(Speed::Super, 1);
        device.trainings.push_back(Training::Compliance);
        computer.plug(&[2], device);
        // `World::check_looked` sees whether that is right.
        computer.time_until_looked();
        let is_missed = computer.at(Service::Disks).is_empty();
        assert!(!is_missed || before < 35, "{before}");
    }
}

/// The driver can look at a port while it trains a connection, which then fails without an event. It
/// must look once more, even if nothing else happens at the ports of the controller.
#[test]
fn a_training_can_fail_after_the_look() {
    for time in (2_000..4_500).step_by(9) {
        // Both sticks behind the hub work only at their third attempt.
        let mut computer = with_copy(Device::hub(Speed::High, 4));
        computer.plug(&[5, 2], stick(3));
        for way in [[5, 1], [5, 2]] {
            let mut world = computer.world.get();
            let stick = world.paper.device(&way).unwrap();
            stick.tricks.extend([(0, Trick::Never), (1, Trick::Never)]);
        }
        let now = computer.world.get().now / 1_000;
        computer.wait(time - now);
        assert_eq!(computer.looked(), [0; 0]);
        let mut device = stick_with(Speed::Super, 2);
        device.trainings.push_back(Training::Compliance);
        computer.plug(&[2], device);
        computer.time_until_looked();
        assert_eq!(computer.models(), [1, 2, 3, 7], "{time}");
    }
}

/// A connection that has failed twice says nothing about the next device at this port.
#[test]
fn each_device_has_its_own_resets() {
    let mut computer = with_copy(failing(stick(1), 0, &Trick::Stall));
    let mut broken = stick_with(Speed::Super, 2);
    broken.trainings = vec![Training::Compliance; 100].into();
    computer.plug(&[2], broken);
    while computer.world.get().paper.link_resets.len() < 2 {
        computer.wait(10);
    }
    computer.pull(&[2]);
    computer.wait(4_000);
    // The driver looks at the connections 1 second after this, and so before the new one has failed.
    computer.plug(&[8], Device::printer());
    computer.wait(700);
    computer.pull(&[5]);
    computer.wait(700);
    let mut other = stick_with(Speed::Super, 3);
    other.trainings.push_back(Training::Compliance);
    computer.plug(&[2], other);
    computer.time_until_looked();
    assert_eq!(computer.models(), [3, 7]);
}

/// "The log says which port it is, and why." Once for each, and only for what is still open.
#[test]
fn the_log_says_what_is_still_open() {
    let lines = |computer: &mut Computer| {
        let log = computer.log().into_iter();
        let doubts = log.filter(|line| line.contains("keeps Hyle from"));
        doubts.collect::<Vec<_>>()
    };
    let failing = || failing(stick(1), 0, &Trick::Stall);
    let reason = format!("{DOUBT}it has not said what it is");
    // Right then, the driver asks a hub that works.
    for time in (13_850..14_100).step_by(10) {
        let mut computer = with_copy(failing());
        computer.plug(&[8], self::failing(stick(2), 0, &Trick::Stall));
        computer.plug(&[6], Device::hub(Speed::High, 7));
        computer.world.get().paper.request_time = 15_000;
        let now = computer.world.get().now / 1_000;
        computer.wait(time - now);
        computer.pull(&[8]);
        computer.wait(5_000);
        assert_eq!(lines(&mut computer), [&reason[..]], "{time}");
    }

    // A connection that fails, but not for good yet.
    let mut computer = with_copy(failing());
    let now = computer.world.get().now / 1_000;
    computer.wait(13_000 - now);
    let mut device = stick_with(Speed::Super, 2);
    device.trainings = vec![Training::Compliance; 100].into();
    computer.plug(&[2], device);
    // The look for which nobody else asks.
    computer.pull(&[7]);
    computer.wait(5_000);
    let link =
        "WARN usb/1: port 2: keeps Hyle from choosing a stick, because its connection is not ready";
    assert_eq!(lines(&mut computer), [link, &reason]);

    // Nobody waits for the driver any more: it has called `looked`, or `usb-disks` has ended.
    let mut computer = computer_with_copy_only();
    computer.time_until_looked();
    computer.plug(&[5], failing());
    computer.wait(20_000);
    assert_eq!(lines(&mut computer), [""; 0]);
    let mut computer = with_copy(failing());
    computer.wait(5_000);
    computer.world.get().disks.end();
    computer.wait(20_000);
    assert_eq!(lines(&mut computer), [""; 0]);

    // A hub without its other half has its own line, wherever the driver is with it at that moment.
    for time in (100..1_800).step_by(50) {
        let mut computer = computer_with_copy_only();
        let now = computer.world.get().now / 1_000;
        computer.wait(time - now.min(time));
        if !computer.looked().is_empty() {
            break;
        }
        computer.plug(&[2], Device::fast_hub());
        computer.wait(20_000);
        assert_eq!(lines(&mut computer), [""; 0], "{time}");
    }
}

/// A computer with a stick at port 7.
fn computer_with_copy_only() -> Computer {
    Computer::with_disks(Build::default(), |world| {
        world.paper.plug(&[7], Some(stick(7)));
    })
}
