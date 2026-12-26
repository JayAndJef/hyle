//! Clearing an endpoint, on both sides. The stick on paper drops each packet that has the number of
//! the one before, and the controller does the same with what it receives.

use protocol::usb_devices::{Ending, Task};

use crate::bus::{Device, MS, Reply, Speed, Step};
use crate::controller::{CONFIGURE, RESET_ENDPOINT, SET_DEQUEUE, STOP_ENDPOINT, Trouble, Wrong};
use crate::devices::type_for;
use crate::offers::{SPEEDS, check_stick, with_stick};
use crate::orders::{stick, transfer};
use crate::server::News;
use crate::stick::{Upset, Way, pattern};
use crate::world::Computer;

const CLEARS: [(Way, Task); 2] = [
    (Way::Send, Task::ClearSending),
    (Way::Receive, Task::ClearReceiving),
];

/// The requests since this one that clear something: the request, and the interface or endpoint.
fn clearing(computer: &Computer, port: u8, from: usize) -> Vec<(u8, u16)> {
    let mut world = computer.get();
    let requests = &world.controller.bus.device(&[port]).requests[from..];
    let requests = requests.iter().filter(|setup| setup.kind & 0x80 == 0);
    requests.map(|setup| (setup.request, setup.index)).collect()
}

fn count_requests(computer: &Computer, port: u8) -> usize {
    let mut world = computer.get();
    world.controller.bus.device(&[port]).requests.len()
}

/// Moves so many packets, the last one short.
fn move_packets(computer: &mut Computer, port: u8, way: Way, count: usize) {
    if count == 0 {
        return;
    }
    let packet = stick(&mut computer.get(), &[port]).sending.packet;
    let bytes = pattern(count, count * packet - 1);
    let done = transfer(computer, &[port], way, &bytes, 1_000);
    assert_eq!(done.ending, Ending::Worked);
}

/// How an endpoint stands before it is cleared.
#[derive(Clone, Copy, Debug)]
enum Before {
    Works,
    Fails(Upset),
    /// It was cleared a moment ago, and nothing has moved since. Before that, it worked, or had
    /// failed like this.
    IsClear(Option<Upset>),
}

fn prepare(computer: &mut Computer, port: u8, way: Way, before: Before) {
    match before {
        Before::Works => {}
        Before::Fails(upset) => {
            stick(&mut computer.get(), &[port]).upset(way, 0, upset);
            let done = transfer(computer, &[port], way, &pattern(1, 100), 200);
            assert_ne!(done.ending, Ending::Worked);
        }
        Before::IsClear(upset) => {
            if let Some(upset) = upset {
                prepare(computer, port, way, Before::Fails(upset));
            }
            let done = computer.order(7, CLEARS[way as usize].1, &[], 1_000);
            assert_eq!(done.ending, Ending::Worked);
        }
    }
    stick(&mut computer.get(), &[port]).calm();
}

const BEFORE: [Before; 8] = [
    Before::Works,
    Before::Fails(Upset::Stall),
    Before::Fails(Upset::Silent),
    Before::Fails(Upset::Lost),
    Before::Fails(Upset::Hang),
    Before::IsClear(None),
    Before::IsClear(Some(Upset::Stall)),
    Before::IsClear(Some(Upset::Hang)),
];

/// "Both sides count packets with one bit […]. After this, both must begin at 0 again. Otherwise
/// the device takes the next packet for a repetition, and drops it without a word."
#[test]
fn both_sides_begin_at_0() {
    for speed in SPEEDS {
        for (way, clear) in CLEARS {
            for before in BEFORE {
                for count in 0..4 {
                    let (mut computer, port) = with_stick(speed);
                    move_packets(&mut computer, port, way, count);
                    prepare(&mut computer, port, way, before);
                    stick(&mut computer.get(), &[port]).take();
                    let from = count_requests(&computer, port);
                    let commands = computer.get().controller.commands.len();

                    let done = computer.order(7, clear, &[], 1_000);
                    let name = format!("{way:?}, {before:?}, {count} packets, {speed:?}");
                    assert_eq!((done.ending, done.bytes), (Ending::Worked, 0), "{name}");
                    let address = if way == Way::Send { 0x02 } else { 0x81 };
                    assert_eq!(clearing(&computer, port, from), [(1, address)], "{name}");

                    // "If the endpoint has halted with an error, it uses the command "Reset
                    // Endpoint". That command fails for an endpoint that has only been stopped
                    // […]. Then it uses "Configure Endpoint"."
                    let commands = computer.get().controller.commands[commands..].to_vec();
                    let has_halted = matches!(before, Before::Fails(upset) if upset != Upset::Hang);
                    if has_halted {
                        assert!(!commands.contains(&CONFIGURE), "{name}: {commands:?}");
                    } else {
                        assert!(commands.contains(&CONFIGURE), "{name}: {commands:?}");
                    }
                    check_stick(&mut computer, &[port], 7);
                }
            }
        }
    }
}

/// "Sends the request "Bulk-Only Mass Storage Reset" to the device, and then clears both endpoints,
/// first the one for receiving."
#[test]
fn a_reset() {
    for speed in SPEEDS {
        for sending in BEFORE {
            for receiving in BEFORE {
                for count in [1, 2] {
                    let (mut computer, port) = with_stick(speed);
                    move_packets(&mut computer, port, Way::Send, count);
                    move_packets(&mut computer, port, Way::Receive, 3 - count);
                    prepare(&mut computer, port, Way::Send, sending);
                    prepare(&mut computer, port, Way::Receive, receiving);
                    stick(&mut computer.get(), &[port]).take();
                    let from = count_requests(&computer, port);
                    let done = computer.order(7, Task::Reset, &[], 1_000);
                    let name = format!("{sending:?}, {receiving:?}, {speed:?}");
                    assert_eq!((done.ending, done.bytes), (Ending::Worked, 0), "{name}");
                    assert_eq!(
                        clearing(&computer, port, from),
                        [(0xff, 0), (1, 0x81), (1, 0x02)],
                        "{name}"
                    );
                    check_stick(&mut computer, &[port], 7);
                }
            }
        }
    }
}

/// The request goes to the interface of the stick, and to its endpoints, whatever their numbers.
#[test]
fn a_reset_of_another_part() {
    use crate::bus::{bulk, configuration, interface};
    use crate::stick::Stick;
    let parts = [
        interface(0, 0, [255, 0, 0]),
        interface(3, 2, [8, 6, 0x50]),
        bulk(0x8c, 512, None),
        bulk(0x05, 512, None),
    ];
    let own = Stick::new(3, 0x05, 0x8c, 512);
    let device = Device::stick_from(Speed::High, 7, configuration(1, 2, &parts), own);
    let mut computer = Computer::started();
    computer.plug_stick(&[3], device);
    let from = count_requests(&computer, 3);
    let done = computer.order(7, Task::Reset, &[], 1_000);
    assert_eq!(done.ending, Ending::Worked);
    assert_eq!(
        clearing(&computer, 3, from),
        [(0xff, 3), (1, 0x8c), (1, 0x05)]
    );
    check_stick(&mut computer, &[3], 7);
}

/// A device that refuses to be cleared, does not answer, or hangs. The order ends with the result
/// that belongs to that, and a later one can still work.
#[test]
fn requests_that_fail() {
    for speed in SPEEDS {
        for (task, step, skip) in [
            (Task::ClearSending, Step::ClearHalt, 0),
            (Task::ClearReceiving, Step::ClearHalt, 0),
            (Task::Reset, Step::MassReset, 0),
            (Task::Reset, Step::ClearHalt, 0),
            (Task::Reset, Step::ClearHalt, 1),
        ] {
            for (reply, ending) in [
                (Reply::Stall, Ending::Refused),
                (Reply::Silent, Ending::LineFailed),
                (Reply::Hang, Ending::TookTooLong),
            ] {
                for before in [
                    Before::Works,
                    Before::Fails(Upset::Stall),
                    Before::Fails(Upset::Hang),
                ] {
                    let (mut computer, port) = with_stick(speed);
                    move_packets(&mut computer, port, Way::Send, 1);
                    prepare(&mut computer, port, Way::Send, before);
                    prepare(&mut computer, port, Way::Receive, before);
                    {
                        let mut world = computer.get();
                        let device = world.controller.bus.device(&[port]);
                        device.faults.push(crate::bus::Fault {
                            step,
                            skip,
                            count: 1,
                            reply: reply.clone(),
                        });
                    }
                    let done = computer.order(7, task, &[], 2_000);
                    let name = format!("{task:?}, {step:?}, {reply:?}, {before:?}, {speed:?}");
                    assert_eq!((done.ending, done.bytes), (ending, 0), "{name}");
                    if ending == Ending::TookTooLong {
                        // One request has 1 second, and the order 2.
                        let time = done.time / MS;
                        assert!((1_000..=4_100).contains(&time), "{name}: {time} ms");
                    }
                    let done = computer.order(7, Task::Reset, &[], 2_000);
                    assert_eq!(done.ending, Ending::Worked, "{name}");
                    stick(&mut computer.get(), &[port]).calm();
                    check_stick(&mut computer, &[port], 7);
                }
            }
        }
    }
}

/// "If it only refuses to stop an endpoint, or does not answer that in time, `usb` lets it forget
/// the whole device, and all others go on." The other commands for clearing can fail as well. In
/// every case, the server does not wait for ever, and nobody else suffers.
#[test]
fn commands_that_fail() {
    for command in [STOP_ENDPOINT, RESET_ENDPOINT, SET_DEQUEUE, CONFIGURE] {
        for code in [None, Some(5), Some(17)] {
            for upset in [Upset::Hang, Upset::Stall] {
                let (mut computer, port) = with_stick(Speed::High);
                computer.plug_stick(&[2], Device::stick(Speed::High, 9));
                computer.news();
                stick(&mut computer.get(), &[port]).upset(Way::Send, 1, upset);
                computer.get().controller.trouble = Trouble {
                    wrong: vec![Wrong {
                        command,
                        skip: 0,
                        count: 1,
                        code,
                    }],
                    ..Trouble::default()
                };
                let bytes = pattern(1, 3_000);
                {
                    let server = &mut computer.get().server;
                    server.order(7, Task::Send { bytes: 3_000 }, &bytes, 300);
                    server.order(7, Task::ClearSending, &[], 1_000);
                }
                type_for(&mut computer, 9_000);
                let name = format!("{command} with {code:?}, {upset:?}");
                let has_failed = computer.get().controller.trouble.wrong[0].count == 0;
                assert!(computer.get().server.working().is_none(), "{name}");
                let news = computer.news();
                let is_gone = news.contains(&News::Gone(1));
                if command == STOP_ENDPOINT && has_failed {
                    assert!(is_gone, "{name}: {news:?}");
                    let world = computer.get();
                    let slots = world.controller.used_slots();
                    assert!(slots == 2 || slots == 3, "{name}: {slots}");
                }
                computer.get().controller.trouble.wrong.clear();
                computer.get().server.drop_plans();
                check_stick(&mut computer, &[2], 9);
                computer.pull(&[port]);
                computer.run(1_000);
                computer.news();
                computer.plug_stick(&[port], Device::stick(Speed::High, 8));
                check_stick(&mut computer, &[port], 8);
                assert_eq!(computer.get().controller.used_slots(), 3, "{name}");
            }
        }
    }
}
