//! What the driver does for the orders to send and to receive, and how they end.

use protocol::usb_devices::{Ending, MAX_BYTES, Task};

use crate::bus::{Device, MS, Speed};
use crate::devices::with_keyboard;
use crate::offers::{SPEEDS, check_stick, with_stick};
use crate::server::Done;
use crate::stick::{Stick, Upset, Way, pattern};
use crate::world::{Computer, World};

/// Sizes around those of packets, of Pages and of the pieces of RAM that a driver can get.
const SIZES: [usize; 16] = [
    1, 63, 64, 65, 511, 512, 513, 1_023, 1_024, 1_025, 4_096, 16_383, 16_384, 16_385, 65_535,
    65_536,
];

pub fn stick<'a>(world: &'a mut World, place: &[u8]) -> &'a mut Stick {
    world.controller.bus.device(place).as_stick()
}

/// Returns the task that moves so many bytes in this direction.
pub fn task(way: Way, bytes: u64) -> Task {
    match way {
        Way::Send => Task::Send { bytes },
        Way::Receive => Task::Receive { bytes },
    }
}

/// Sends or receives these bytes, and gives them to the stick before if they come from there.
pub fn transfer(
    computer: &mut Computer,
    place: &[u8],
    way: Way,
    bytes: &[u8],
    milliseconds: u32,
) -> Done {
    let data = match way {
        Way::Send => bytes,
        Way::Receive => {
            stick(&mut computer.get(), place).give(bytes, false);
            &[]
        }
    };
    computer.order(7, task(way, bytes.len() as u64), data, milliseconds)
}

/// "Sends the bytes at the start of the buffer to the device. 1 to 65,536."
#[test]
fn sending_every_size() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        for size in SIZES {
            let bytes = pattern(size, size);
            let done = computer.send(7, &bytes);
            let name = format!("{size} bytes at {speed:?}");
            assert_eq!(
                (done.ending, done.bytes),
                (Ending::Worked, size as u64),
                "{name}"
            );
            let mut world = computer.get();
            let stick = stick(&mut world, &[port]);
            // All packets are full, apart from the last one, and none is empty.
            let packet = stick.sending.packet;
            let expected: Vec<usize> = bytes.chunks(packet).map(<[u8]>::len).collect();
            assert_eq!(stick.packets, expected, "{name}");
            assert!(stick.take() == bytes, "{name}");
            assert_eq!(stick.dropped, 0, "{name}");
        }
    }
}

/// "Receives up to so many bytes, 1 to 65,536, and puts them at the start of the buffer."
#[test]
fn receiving_every_size() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        for size in SIZES {
            let bytes = pattern(size, size);
            let done = transfer(&mut computer, &[port], Way::Receive, &bytes, 5_000);
            let name = format!("{size} bytes at {speed:?}");
            assert_eq!(
                (done.ending, done.bytes),
                (Ending::Worked, size as u64),
                "{name}"
            );
            assert!(done.data == bytes, "{name}");
        }
        assert_eq!(stick(&mut computer.get(), &[port]).dropped, 0);
    }
}

/// "A packet that is not full ends the order." An empty one too.
#[test]
fn short_packets() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        let packet = stick(&mut computer.get(), &[port]).receiving.packet;
        for ordered in [packet, 4 * packet, 20_000, 65_536] {
            for given in [
                0,
                1,
                13,
                packet - 1,
                packet,
                packet + 1,
                3 * packet,
                16_384 - packet,
                16_383,
                16_384,
                16_385,
                40_000,
                65_536 - packet,
                65_535,
            ] {
                if given >= ordered {
                    continue;
                }
                let bytes = pattern(given, given);
                stick(&mut computer.get(), &[port]).give(&bytes, true);
                let done = computer.receive(7, ordered as u64);
                let name = format!("{given} of {ordered} bytes at {speed:?}");
                assert_eq!(
                    (done.ending, done.bytes),
                    (Ending::Worked, given as u64),
                    "{name}"
                );
                assert!(done.data == bytes, "{name}");
                assert!(done.time < 500 * MS, "{name}: nobody has to wait");
            }
        }
        // The endpoint has never stood still.
        check_stick(&mut computer, &[port], 7);
    }
}

/// So many orders that the queues of both endpoints begin anew several times.
#[test]
fn many_orders() {
    for speed in SPEEDS {
        let (mut computer, port) = with_stick(speed);
        for round in 0..700 {
            let size = if round % 7 == 0 { 40_000 } else { 31 + round };
            let bytes = pattern(round, size);
            let way = [Way::Send, Way::Receive][round % 2];
            let done = transfer(&mut computer, &[port], way, &bytes, 1_000);
            assert_eq!(
                (done.ending, done.bytes),
                (Ending::Worked, size as u64),
                "round {round} at {speed:?}"
            );
            match way {
                Way::Send => {
                    assert!(stick(&mut computer.get(), &[port]).take() == bytes);
                }
                Way::Receive => assert!(done.data == bytes, "round {round} at {speed:?}"),
            }
        }
    }
}

/// Clears an endpoint, and checks that both work.
fn repair(computer: &mut Computer, port: u8, way: Way) {
    let clear = match way {
        Way::Send => Task::ClearSending,
        Way::Receive => Task::ClearReceiving,
    };
    let done = computer.order(7, clear, &[], 1_000);
    assert_eq!((done.ending, done.bytes), (Ending::Worked, 0));
    stick(&mut computer.get(), &[port]).gives.clear();
    check_stick(computer, &[port], 7);
}

/// The table of the results, after no packet, after an odd number and after an even one.
#[test]
fn the_results() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for (upset, ending) in [
                (Upset::Stall, Ending::Refused),
                (Upset::Silent, Ending::LineFailed),
                (Upset::Lost, Ending::LineFailed),
                (Upset::Hang, Ending::TookTooLong),
            ] {
                for after in [0, 1, 2, 7, 16, 17, 33] {
                    let (mut computer, port) = with_stick(speed);
                    let packet = stick(&mut computer.get(), &[port]).sending.packet;
                    stick(&mut computer.get(), &[port]).upset(way, after, upset);
                    let bytes = pattern(after, 65_536.min(40 * packet));
                    let done = transfer(&mut computer, &[port], way, &bytes, 300);
                    let name = format!("{way:?}, {upset:?} after {after} at {speed:?}");
                    let moved = after * packet;
                    assert_eq!((done.ending, done.bytes), (ending, moved as u64), "{name}");
                    if ending == Ending::TookTooLong {
                        // "A limit […] always has its full time, and never more than twice that."
                        let time = done.time / MS;
                        assert!((300..=610).contains(&time), "{name}: {time} ms");
                    } else {
                        assert!(done.time < 100 * MS, "{name}: nobody has to wait");
                    }
                    match way {
                        Way::Send => {
                            // The answer to one more packet can have been lost.
                            let more = if upset == Upset::Lost { packet } else { 0 };
                            let taken = stick(&mut computer.get(), &[port]).take();
                            assert!(taken == bytes[..moved + more], "{name}");
                        }
                        Way::Receive => assert!(done.data == bytes[..moved], "{name}"),
                    }
                    repair(&mut computer, port, way);
                }
            }
        }
    }
}

/// "After the results 1, 2 and 3 of an order to send or receive, the endpoint stands still." The
/// other one does not, and the rest of the order is given up.
#[test]
fn an_endpoint_that_stands_still() {
    for speed in SPEEDS {
        for way in [Way::Send, Way::Receive] {
            for upset in [Upset::Stall, Upset::Silent, Upset::Rest(700 * MS)] {
                let (mut computer, port) = with_stick(speed);
                let packet = stick(&mut computer.get(), &[port]).sending.packet;
                stick(&mut computer.get(), &[port]).upset(way, 3, upset);
                let bytes = pattern(9, 10 * packet);
                let done = transfer(&mut computer, &[port], way, &bytes, 300);
                assert_ne!(done.ending, Ending::Worked);
                // Now the stick would go on.
                let left = stick(&mut computer.get(), &[port]).gives.len();
                computer.run(2_000);
                {
                    let mut world = computer.get();
                    let stick = stick(&mut world, &[port]);
                    assert_eq!(stick.gives.len(), left, "{way:?}, {upset:?}, {speed:?}");
                    let taken = if way == Way::Send { 3 * packet } else { 0 };
                    assert_eq!(stick.taken.len(), taken, "{way:?}, {upset:?}, {speed:?}");
                    stick.take();
                    stick.gives.clear();
                }
                // The other endpoint goes on without a break, as after a refused read.
                let other = match way {
                    Way::Send => Way::Receive,
                    Way::Receive => Way::Send,
                };
                let bytes = pattern(4, 3 * packet + 13);
                let done = transfer(&mut computer, &[port], other, &bytes, 300);
                assert_eq!(
                    (done.ending, done.bytes),
                    (Ending::Worked, bytes.len() as u64)
                );
                if other == Way::Send {
                    assert!(stick(&mut computer.get(), &[port]).take() == bytes);
                } else {
                    assert!(done.data == bytes);
                }
                repair(&mut computer, port, way);
            }
        }
    }
}

/// The page says "How many thousandths of a second it may take", so a stick that needs a little
/// less is right.
#[test]
fn slow_sticks_that_are_still_in_time() {
    for (limit, rest) in [(2, 1), (50, 45), (1_000, 950), (30_000, 29_500)] {
        for way in [Way::Send, Way::Receive] {
            let (mut computer, port) = with_stick(Speed::High);
            stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Rest(rest * MS));
            let bytes = pattern(5, 1_300);
            let done = transfer(&mut computer, &[port], way, &bytes, limit);
            assert_eq!(
                (done.ending, done.bytes),
                (Ending::Worked, 1_300),
                "{rest} of {limit} ms"
            );
            check_ended(&mut computer, port, way, &done, &bytes);
        }
        let (mut computer, port) = with_stick(Speed::High);
        stick(&mut computer.get(), &[port]).upset(Way::Send, 1, Upset::Hang);
        let bytes = pattern(5, 1_300);
        let done = transfer(&mut computer, &[port], Way::Send, &bytes, limit);
        assert_eq!((done.ending, done.bytes), (Ending::TookTooLong, 512));
        let time = done.time / MS;
        let limit = u64::from(limit);
        assert!(
            (limit..=2 * limit + 10).contains(&time),
            "{time} of {limit}"
        );
    }
}

fn check_ended(computer: &mut Computer, port: u8, way: Way, done: &Done, bytes: &[u8]) {
    let moved = usize::try_from(done.bytes).unwrap();
    match way {
        Way::Send => {
            let taken = stick(&mut computer.get(), &[port]).take();
            assert!(taken == bytes[..moved], "{} and {moved}", taken.len());
        }
        Way::Receive => assert!(done.data == bytes[..moved]),
    }
}

/// The stick goes on, refuses or fails at the very moment at which the time is over. Whatever the
/// driver says then, it is true, and it works afterwards.
#[test]
fn answers_at_the_last_moment() {
    for (last, delay) in [
        (None, 0),
        (Some(Upset::Stall), 0),
        (Some(Upset::Silent), 0),
        (None, 1),
        (Some(Upset::Stall), 1),
        (None, 5),
    ] {
        for way in [Way::Send, Way::Receive] {
            for time in (98_000..102_500).step_by(70) {
                let (mut computer, port) = with_stick(Speed::High);
                computer.get().controller.trouble.delay = delay * MS;
                {
                    let mut world = computer.get();
                    let stick = stick(&mut world, &[port]);
                    stick.upset(way, 1, Upset::Rest(time));
                    if let Some(last) = last {
                        stick.upset(way, 1, last);
                    }
                }
                let bytes = pattern(6, 2_000);
                let done = transfer(&mut computer, &[port], way, &bytes, 100);
                match (done.ending, last) {
                    (Ending::Worked, None) => assert_eq!(done.bytes, 2_000),
                    (Ending::Refused, Some(Upset::Stall))
                    | (Ending::LineFailed, Some(Upset::Silent)) => assert_eq!(done.bytes, 1_024),
                    (Ending::TookTooLong, _) => {}
                    other => panic!("{other:?}"),
                }
                check_ended(&mut computer, port, way, &done, &bytes);
                stick(&mut computer.get(), &[port]).calm();
                computer.run(20);
                if done.ending == Ending::Worked {
                    check_stick(&mut computer, &[port], 7);
                } else {
                    // The page wants nothing but this before the next order.
                    repair(&mut computer, port, way);
                }
            }
        }
    }
}

/// "After `done`, the controller uses no RAM for this order any more. So `usb` calls it only after
/// the controller has said that the transfer is over, or that the endpoint has stopped." The one on
/// paper fills the RAM with garbage until then, and tells it late here.
#[test]
fn a_controller_that_tells_late() {
    for speed in SPEEDS {
        for delay in [1, 7, 60] {
            let (mut computer, port) = with_stick(speed);
            computer.get().controller.trouble.delay = delay * MS;
            for (round, size) in [36, 512, 70, 65_536, 40_000, 1].into_iter().enumerate() {
                for way in [Way::Send, Way::Receive] {
                    let bytes = pattern(round, size);
                    let done = transfer(&mut computer, &[port], way, &bytes, 1_000);
                    assert_eq!((done.ending, done.bytes), (Ending::Worked, size as u64));
                    check_ended(&mut computer, port, way, &done, &bytes);
                }
            }
            for way in [Way::Send, Way::Receive] {
                stick(&mut computer.get(), &[port]).upset(way, 1, Upset::Hang);
                let bytes = pattern(8, 5_000);
                let done = transfer(&mut computer, &[port], way, &bytes, 300);
                assert_eq!(done.ending, Ending::TookTooLong);
                check_ended(&mut computer, port, way, &done, &bytes);
                repair(&mut computer, port, way);
            }
        }
    }
}

/// A stick that sends more than was ordered. The controller stops at that (xHCI 4.10.2.4), and no
/// byte more than ordered arrives. The page has no result for it, so any but 0 is right.
#[test]
fn more_than_ordered() {
    for speed in SPEEDS {
        for (ordered, given) in [(36, 50), (1, 2), (1_030, 1_100), (65_530, 65_536)] {
            let (mut computer, port) = with_stick(speed);
            stick(&mut computer.get(), &[port]).give(&pattern(1, given), false);
            let done = computer.receive(7, ordered);
            assert_ne!(done.ending, Ending::Worked, "{given} of {ordered}");
            assert_ne!(done.ending, Ending::TookTooLong, "{given} of {ordered}");
            repair(&mut computer, port, Way::Receive);
        }
    }
}

/// A slow stick behind a fast hub, and a fast one behind two.
#[test]
fn sticks_behind_hubs() {
    for speed in [Speed::Full, Speed::High] {
        let mut computer = with_keyboard();
        computer.plug(&[3], Device::hub(Speed::High, 4));
        computer.run(1_500);
        computer.plug(&[3, 2], Device::hub(Speed::High, 4));
        computer.run(1_500);
        for (place, model) in [(&[3_u8, 4][..], 7), (&[3, 2, 1], 8)] {
            computer.plug_stick(place, Device::stick(speed, model));
            check_stick(&mut computer, place, model);
            for upset in [Upset::Stall, Upset::Silent, Upset::Hang] {
                for (way, clear) in [
                    (Way::Send, Task::ClearSending),
                    (Way::Receive, Task::ClearReceiving),
                ] {
                    stick(&mut computer.get(), place).upset(way, 1, upset);
                    let bytes = pattern(2, 3_000);
                    let data = if way == Way::Send { &bytes[..] } else { &[] };
                    stick(&mut computer.get(), place).give(&bytes, false);
                    let done = computer.order(model, task(way, 3_000), data, 200);
                    assert_ne!(done.ending, Ending::Worked);
                    stick(&mut computer.get(), place).gives.clear();
                    let done = computer.order(model, clear, &[], 1_000);
                    assert_eq!(done.ending, Ending::Worked);
                    check_stick(&mut computer, place, model);
                }
            }
        }
        let lines = computer.lines();
        assert!(
            lines.contains(&"usb/1: port 3.2.1: a stick, 0781:0008".to_owned()),
            "{lines:?}"
        );
    }
}

/// "Until `done`, `next` returns the same order again", and there is only one at a time. All orders
/// of the server are carried out, in their order, also if it needs time between them.
#[test]
fn a_row_of_orders() {
    for delay in [0, 3] {
        let (mut computer, port) = with_stick(Speed::High);
        computer.get().server.delay = delay * MS;
        let mut expected = Vec::new();
        for number in 0..20 {
            let bytes = pattern(number, 700 + number);
            let task = Task::Send {
                bytes: bytes.len() as u64,
            };
            computer.get().server.order(7, task, &bytes, 1_000);
            expected.extend(bytes);
        }
        computer.run_until(1_000, |world| world.server.is_idle());
        assert!(stick(&mut computer.get(), &[port]).take() == expected);
    }
    assert_eq!(MAX_BYTES, 65_536);
}
