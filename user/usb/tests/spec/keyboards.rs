//! Reports, repetitions, and a keyboard server that is missing.

use std::collections::BTreeSet;

use proptest::collection::vec;
use proptest::prelude::*;
use protocol::Error;

use crate::bus::{Device, MS, Packet, Speed, Step, configuration, endpoint, human, interface};
use crate::controller::Shape;
use crate::world::{Computer, Key};

const FREE: [u8; 8] = [0; 8];

/// A computer with a keyboard at port 3 that works.
fn with(keyboard: Device) -> Computer {
    let mut computer = Computer::new(Shape::default());
    computer.plug(&[3], keyboard);
    computer.start().unwrap();
    computer.run(1_000);
    assert!(computer.is_in_use(&[3]), "{:?}", computer.lines());
    computer
}

/// A report with these bits and keys.
fn held(bits: u8, keys: &[u8]) -> [u8; 8] {
    let mut report = [0; 8];
    report[0] = bits;
    report[2..2 + keys.len()].copy_from_slice(keys);
    report
}

/// The example of the page.
#[test]
fn the_example() {
    let mut computer = with(Device::keyboard());
    assert_eq!(computer.lines(), ["usb/1: port 3: a keyboard, 046d:c31c"]);
    computer.report(&[3], &held(2, &[]));
    assert_eq!(computer.keys(), [(0xe1, true)]);
    let pressed_at = computer.get().now;
    computer.report(&[3], &held(2, &[4]));
    computer.run(500);
    let keys = computer.get().keys.clone();
    let [first, second, ..] = keys[..] else {
        panic!("{keys:?}");
    };
    assert_eq!((first.usage, first.is_down), (4, true));
    assert_eq!((second.usage, second.is_down), (4, true));
    // At most every 10 ms, and a little time to answer.
    assert!(first.at - pressed_at < 12 * MS);
    let time = second.at - first.at;
    assert!((490 * MS..=520 * MS).contains(&time), "{time}");
    computer.keys();
    computer.report(&[3], &FREE);
    assert_eq!(computer.keys(), [(4, false), (0xe1, false)]);
    computer.run(5_000);
    assert_eq!(computer.keys(), []);
}

/// "one with a bit for each of the keys Ctrl, Shift, Alt and "Windows" on both sides".
#[test]
fn the_keys_with_a_bit() {
    let mut computer = with(Device::keyboard());
    for bit in 0..8 {
        computer.report(&[3], &held(1 << bit, &[]));
        // "The eight keys with a bit do not come again."
        computer.run(1_000);
        computer.report(&[3], &FREE);
        assert_eq!(computer.keys(), [(0xe0 + bit, true), (0xe0 + bit, false)]);
    }
    // The byte after it has no meaning.
    let mut report = held(1, &[4]);
    report[1] = 0xff;
    computer.report(&[3], &report);
    assert_eq!(computer.keys(), [(0xe0, true), (4, true)]);
}

/// "A number that comes twice counts once." "The numbers 0, 2 and 3 never stand for a key." "the
/// keyboard sends the number 1 for all six. Then the six keys stay as they were, and only the
/// bits count."
#[test]
fn special_reports() {
    let mut computer = with(Device::keyboard());
    let mut check = |report: [u8; 8], expected: &[(u8, bool)]| {
        computer.report(&[3], &report);
        assert_eq!(computer.keys(), expected, "{report:?}");
    };
    check(held(0, &[9, 9, 0, 9]), &[(9, true)]);
    check(held(0, &[0, 0, 9]), &[]);
    check(held(0, &[9, 7, 8, 7]), &[(7, true), (8, true)]);
    check(held(1, &[1; 6]), &[(0xe0, true)]);
    check(held(0, &[1; 6]), &[(0xe0, false)]);
    check(held(0, &[7, 8, 9]), &[]);
    check(held(0, &[2, 3, 7, 2, 3, 0]), &[(8, false), (9, false)]);
    check(held(0, &[2, 3, 7, 2, 3, 0xff]), &[(0xff, true)]);
    check(FREE, &[(7, false), (0xff, false)]);
}

/// "A shorter report is ignored. Some keyboards send more than 8 bytes. So `usb` […] uses the
/// first 8."
#[test]
fn reports_of_other_lengths() {
    let mut computer = with(Device::keyboard_with(Speed::Full, 64, 64, 1));
    let long = |keys: &[u8], length: usize| {
        let mut report = held(0, keys).to_vec();
        report.resize(length, 0x55);
        report
    };
    computer.report(&[3], &long(&[4], 64));
    assert_eq!(computer.keys(), [(4, true)]);
    for length in 0..8 {
        computer.report(&[3], &[0xff; 8][..length]);
        assert_eq!(computer.keys(), [], "{length} bytes");
    }
    for (key, length) in (5..).zip([8, 9, 16, 21, 63, 64]) {
        computer.report(&[3], &long(&[key], length));
        assert_eq!(computer.keys(), [(key - 1, false), (key, true)]);
    }
}

/// Every size of packets that an endpoint for interrupts can have, and "for as many as the
/// largest packet of the endpoint has, up to 64".
#[test]
fn packets_of_all_sizes() {
    for (speed, packet, report, interval) in [
        (Speed::Low, 8, 8, 1),
        (Speed::Low, 8, 8, 255),
        (Speed::Full, 8, 8, 1),
        (Speed::Full, 16, 9, 10),
        (Speed::Full, 32, 32, 255),
        (Speed::Full, 64, 64, 32),
        (Speed::High, 64, 8, 1),
        (Speed::High, 64, 64, 4),
        (Speed::High, 64, 64, 9),
        (Speed::High, 64, 512, 7),
    ] {
        let mut computer = with(Device::keyboard_with(speed, packet, report, interval));
        for key in 4..9 {
            computer.get().report(&[3], &held(0, &[key]));
            computer.run(300);
            computer.get().report(&[3], &FREE);
            computer.run(300);
            let name = format!("{speed:?}, {report} bytes, interval {interval}");
            assert_eq!(computer.keys(), [(key, true), (key, false)], "{name}");
        }
    }
}

/// An interval of 0 is forbidden, and so is a packet without bytes. Neither may harm anybody
/// else.
#[test]
fn endpoints_that_are_forbidden() {
    for (packet, interval) in [(8, 0), (0, 10), (7, 10), (0xffff, 10), (0x1800, 10)] {
        for speed in [Speed::Low, Speed::Full, Speed::High] {
            let size = if speed == Speed::High { 64 } else { 8 };
            let mut computer = Computer::started();
            computer.plug(&[1], Device::keyboard_with(speed, size, packet, interval));
            computer.plug(&[2], Device::keyboard());
            computer.run(20_000);
            computer.check_keyboard(&[2]);
        }
    }
}

/// "`usb` uses the first part of a device that says it is a keyboard with the simple "boot"
/// protocol: class 3, subclass 1, protocol 1, with an endpoint for interrupts towards the
/// computer."
#[test]
fn keyboards_with_several_parts() {
    let mouse = [interface(0, 1, [3, 1, 2]), human(), endpoint(0x81, 4, 10)].concat();
    let media = [interface(0, 1, [3, 0, 0]), human(), endpoint(0x82, 16, 10)].concat();
    let keys = |number, address| {
        let mut out = endpoint(5, 8, 10);
        out[2] = 5;
        [
            interface(number, 2, [3, 1, 1]),
            human(),
            // An endpoint for the lights comes first.
            out,
            endpoint(address, 8, 10),
        ]
        .concat()
    };
    // A part of a device that says "keyboard", but has only an endpoint for much data.
    let mut wrong = [interface(2, 1, [3, 1, 1]), endpoint(0x84, 64, 0)].concat();
    let last = wrong.len() - 4;
    wrong[last] = 2;
    // Something that nobody knows, with a class of its own.
    let unknown = vec![5, 0x24, 1, 2, 3];
    for (value, parts, number, address) in [
        (1, vec![mouse.clone(), keys(1, 0x83)], 1, 0x83),
        (
            3,
            vec![media.clone(), unknown, mouse, keys(7, 0x8f)],
            7,
            0x8f,
        ),
        (0xff, vec![keys(0, 0x81), media], 0, 0x81),
        (1, vec![wrong, keys(3, 0x85)], 3, 0x85),
    ] {
        let count = u8::try_from(parts.len()).unwrap();
        let whole = configuration(value, count, &parts);
        let keyboard = Device::keyboard_from(Speed::Full, 8, number, whole, address);
        let mut computer = with(keyboard);
        assert_eq!(computer.get().controller.bus.device(&[3]).configured, value);
        computer.check_keyboard(&[3]);
    }
}

/// "Up to 16,384 bytes of it count, because cameras can have long ones."
#[test]
fn long_descriptions() {
    let filler = |length: usize| {
        let mut parts = Vec::new();
        while parts.len() + 200 < length {
            parts.extend([200, 0x24].iter().chain(&[7; 198]));
        }
        let rest = length - parts.len();
        parts.extend([u8::try_from(rest).unwrap(), 0x24]);
        parts.resize(length, 9);
        parts
    };
    let keys = [interface(1, 1, [3, 1, 1]), human(), endpoint(0x82, 8, 10)].concat();
    // The head has 9 bytes, and the keyboard 25.
    for (before, after, works) in [
        (500, 0, true),
        (990, 0, true),
        (990, 2_000, true),
        (300, 60_000, true),
        (1_020, 0, true),
        (3_000, 0, true),
        (16_300, 0, true),
        (16_384, 0, false),
        (20_000, 0, false),
    ] {
        let mut parts = vec![filler(before), keys.clone()];
        for _ in 0..after / 250 {
            parts.push(filler(250));
        }
        let whole = configuration(1, 2, &parts);
        let mut computer = Computer::started();
        computer.plug(&[3], Device::keyboard_from(Speed::Full, 64, 1, whole, 0x82));
        computer.run(20_000);
        if works {
            computer.check_keyboard(&[3]);
        } else {
            assert!(!computer.is_in_use(&[3]));
        }
        let keyboard = computer.get();
        let keyboard = &keyboard.controller.bus.devices[&vec![3]];
        let longest = keyboard.requests.iter().map(|setup| setup.length).max();
        assert!(longest <= Some(16_384));
    }
}

/// "asks the keyboard to report only changes. A keyboard may refuse the second request."
#[test]
fn a_keyboard_that_repeats_its_reports() {
    let mut computer = with(Device::keyboard());
    assert_eq!(
        computer
            .get()
            .controller
            .bus
            .device(&[3])
            .as_keyboard()
            .idle,
        None
    );
    computer.check_keyboard(&[3]);

    let mut computer = with(Device::keyboard().fails(Step::Idle, 100, crate::bus::Reply::Stall));
    computer
        .get()
        .controller
        .bus
        .device(&[3])
        .as_keyboard()
        .idle = Some(8 * MS);
    computer.report(&[3], &held(0, &[4]));
    computer.run(480);
    assert_eq!(computer.keys(), [(4, true)]);
    // The same report again does not begin the 500 ms again.
    computer.run(100);
    assert!(computer.keys().len() >= 2);
}

/// The times of the presses of a key, from the first one on.
fn times(keys: &[Key], usage: u8) -> Vec<u64> {
    let own = keys.iter().filter(|key| key.usage == usage && key.is_down);
    let times: Vec<_> = own.map(|key| key.at).collect();
    times.iter().map(|time| (time - times[0]) / MS).collect()
}

/// "the key that was pressed last comes again after 500 ms, and then every 40 ms, until it is let
/// go or another one is pressed."
#[test]
fn a_key_comes_again() {
    let mut computer = with(Device::keyboard());
    computer.get().report(&[3], &held(0, &[4]));
    computer.run(1_310);
    let keys = std::mem::take(&mut computer.get().keys);
    let expected = (0..=20).map(|number| if number == 0 { 0 } else { 460 + 40 * number });
    for (time, expected) in times(&keys, 4).into_iter().zip(expected) {
        assert!(time.abs_diff(expected) <= 15, "{time}, not {expected}");
    }
    assert!((20..=22).contains(&keys.len()), "{}", keys.len());

    // Another one takes its place.
    computer.get().report(&[3], &held(0, &[4, 5]));
    computer.run(700);
    let keys = std::mem::take(&mut computer.get().keys);
    assert_eq!(times(&keys, 4), []);
    let again = times(&keys, 5);
    assert!((490..=520).contains(&again[1]), "{again:?}");

    // The first one is let go, which changes nothing.
    computer.get().report(&[3], &held(0, &[5]));
    computer.run(400);
    let keys = std::mem::take(&mut computer.get().keys);
    assert!(times(&keys, 5).len() >= 9, "{keys:?}");

    // The last one is let go. The page says "until it is let go", so no other one takes over.
    computer.get().report(&[3], &held(0, &[6, 5]));
    computer.run(100);
    computer.get().report(&[3], &held(0, &[5]));
    computer.run(20);
    computer.keys();
    computer.run(2_000);
    assert_eq!(computer.keys(), []);
}

/// A key with a bit is no "other one" that ends the repetitions: "The eight keys with a bit do not
/// come again."
#[test]
fn shift_during_repetitions() {
    let mut computer = with(Device::keyboard());
    computer.report(&[3], &held(0, &[4]));
    computer.run(600);
    computer.report(&[3], &held(2, &[4]));
    computer.keys();
    computer.run(400);
    let keys = computer.keys();
    assert!(keys.iter().all(|key| *key == (4, true)));
}

/// "`usb` looks at all reports that have arrived before it repeats a key, and never makes up for
/// repetitions that it has missed. So a late `usb` does not repeat a key that is up already."
#[test]
fn a_driver_that_wakes_up_late() {
    for lag in [100, 300, 700] {
        let mut computer = with(Device::keyboard());
        computer.report(&[3], &held(0, &[4]));
        computer.run(1_000);
        computer.keys();
        // Let go while the driver does not run.
        computer.get().lag = lag * MS;
        let now = computer.get().now;
        computer
            .get()
            .at(now + 50 * MS, |world| world.report(&[3], &FREE));
        computer.run(3_000);
        let keys = computer.keys();
        assert!(keys.len() <= 3, "{keys:?}");
        let up = keys.iter().position(|key| !key.1).unwrap();
        assert_eq!(up, keys.len() - 1, "{keys:?}");
    }
    let mut computer = with(Device::keyboard());
    computer.report(&[3], &held(0, &[4]));
    computer.run(600);
    computer.keys();
    computer.get().lag = 1_000 * MS;
    computer.run(1_100);
    computer.get().lag = 0;
    assert!(computer.keys().len() <= 3, "missed ones do not come later");
}

/// "After an error in a report, `usb` makes the endpoint usable again and asks for the next one.
/// After 3 errors in a row, it lets go of all keys, and begins with the device as if it were new."
#[test]
fn errors_in_reports() {
    for (error, clears) in [(Packet::Stall, true), (Packet::Silent, true)] {
        let mut computer = with(Device::keyboard());
        for count in [1, 2, 1, 2, 2] {
            computer.report(&[3], &held(2, &[4]));
            assert_eq!(computer.keys(), [(0xe1, true), (4, true)]);
            let resets = computer.get().controller.bus.device(&[3]).resets;
            let before = computer
                .get()
                .controller
                .bus
                .device(&[3])
                .count(Step::ClearHalt);
            for _ in 0..count {
                let mut world = computer.get();
                world
                    .controller
                    .bus
                    .device(&[3])
                    .queue
                    .push_back(error.clone());
            }
            computer.run(200);
            // Both keys are held down all the time.
            assert_eq!(computer.keys(), [], "{error:?}");
            let after = computer
                .get()
                .controller
                .bus
                .device(&[3])
                .count(Step::ClearHalt);
            assert!(after - before == count || !clears);
            assert_eq!(computer.get().controller.bus.device(&[3]).resets, resets);
            computer.report(&[3], &FREE);
            assert_eq!(computer.keys(), [(4, false), (0xe1, false)], "{error:?}");
        }
        computer.report(&[3], &held(2, &[4]));
        computer.keys();
        for _ in 0..3 {
            let mut world = computer.get();
            world
                .controller
                .bus
                .device(&[3])
                .queue
                .push_back(error.clone());
        }
        computer.run(1_500);
        let mut keys = computer.keys();
        keys.sort_unstable();
        assert_eq!(keys, [(4, false), (0xe1, false)], "{error:?}");
        assert_eq!(computer.get().controller.bus.device(&[3]).resets, 2);
        computer.check_keyboard(&[3]);
    }
}

/// A shorter report is no error, so it does not count towards the 3.
#[test]
fn errors_that_are_not_in_a_row() {
    let mut computer = with(Device::keyboard());
    for round in 0..10 {
        let mut world = computer.get();
        let device = world.controller.bus.device(&[3]);
        device.queue.push_back(Packet::Stall);
        device.queue.push_back(Packet::Silent);
        drop(world);
        computer.run(200);
        computer.report(&[3], &held(0, &[4 + round]));
        computer.report(&[3], &FREE);
        assert_eq!(computer.keys(), [(4 + round, true), (4 + round, false)]);
    }
    assert_eq!(computer.get().controller.bus.device(&[3]).resets, 1);
}

/// "`usb` connects to `keyboard` when the first key is pressed. If there is no such service, the
/// key is lost, and `usb` tries it again with the next one."
#[test]
fn without_a_keyboard_server() {
    let mut computer = Computer::new(Shape::default());
    computer.get().has_keyboard = false;
    computer.plug(&[3], Device::keyboard());
    computer.start().unwrap();
    computer.run(1_000);
    assert_eq!(computer.get().connections, 0);
    computer.report(&[3], &held(0, &[4]));
    assert!(computer.get().connections >= 1);
    computer.report(&[3], &FREE);
    computer.report(&[3], &held(2, &[]));
    computer.report(&[3], &held(2, &[4]));
    assert_eq!(computer.keys(), []);
    computer.get().has_keyboard = true;
    // "It then first tells the new server which of the eight keys with a bit are held down." The
    // page says so after `Gone`. Here the server never heard of Shift either.
    computer.report(&[3], &held(2, &[4, 5]));
    let keys = computer.keys();
    assert_eq!(keys.last(), Some(&(5, true)));
    assert!(!keys.contains(&(4, true)), "a key that was lost: {keys:?}");
}

/// "After `Gone`, it does the same. It then first tells the new server which of the eight keys
/// with a bit are held down. It leaves out the others, because the new server would take them for
/// keys that somebody has pressed now."
#[test]
fn a_new_keyboard_server() {
    let mut computer = with(Device::keyboard());
    computer.plug(&[1], Device::keyboard());
    computer.run(1_000);
    computer.report(&[3], &held(0x22, &[4, 5]));
    computer.report(&[1], &held(0x80, &[]));
    computer.keys();
    computer.get().end_keyboard();
    computer.run(100);
    computer.get().has_keyboard = true;
    let connections = computer.get().connections;
    computer.report(&[3], &held(0x22, &[4, 5, 6]));
    let keys = computer.keys();
    let (last, bits) = keys.split_last().unwrap();
    assert_eq!(*last, (6, true), "{keys:?}");
    let bits: BTreeSet<_> = bits.iter().copied().collect();
    let expected = [(0xe1, true), (0xe5, true), (0xe7, true)];
    assert_eq!(bits, BTreeSet::from(expected), "{keys:?}");
    assert_eq!(computer.get().connections, connections + 1);
    computer.report(&[1], &held(0x81, &[]));
    assert_eq!(computer.keys(), [(0xe0, true)]);
}

/// Any other error of the server costs only this key.
#[test]
fn a_server_that_refuses() {
    let mut computer = with(Device::keyboard());
    computer.get().key_error = Some(Error::LimitReached);
    computer.report(&[3], &held(0, &[4]));
    computer.report(&[3], &FREE);
    computer.get().key_error = None;
    computer.check_keyboard(&[3]);
}

/// "Without a clock, it still serves the devices that it knows, but gets no new ones ready and
/// repeats no key."
#[test]
fn without_a_clock() {
    let mut computer = with(Device::keyboard());
    computer.get().end_clock();
    computer.run(100);
    computer.check_keyboard(&[3]);
    computer.report(&[3], &held(0, &[4]));
    computer.run(3_000);
    assert_eq!(computer.keys(), [(4, true)]);
    computer.plug(&[1], Device::keyboard());
    computer.run(5_000);
    assert!(!computer.is_in_use(&[1]));
    computer.report(&[3], &FREE);
    assert_eq!(computer.keys(), [(4, false)]);
    // A new one comes.
    computer.get().has_clock = true;
    computer.run(3_000);
    computer.check_keyboard(&[1]);
    computer.check_keyboard(&[3]);
}

/// "If that ends, it sets its alarm again at the new one, for the full time."
#[test]
fn a_new_clock() {
    let mut computer = with(Device::keyboard());
    computer.get().report(&[3], &held(0, &[4]));
    computer.run(300);
    let mut world = computer.get();
    world.end_clock();
    world.has_clock = true;
    drop(world);
    computer.run(700);
    let keys = std::mem::take(&mut computer.get().keys);
    assert!(times(&keys, 4).len() >= 4, "{keys:?}");
    // The same while a new device waits.
    computer.plug(&[1], Device::keyboard());
    for _ in 0..5 {
        computer.run(60);
        let mut world = computer.get();
        world.end_clock();
        world.has_clock = true;
    }
    computer.run(2_000);
    computer.check_keyboard(&[1]);
}

/// A computer whose counter stands still while the processor sleeps, with a keyboard at port 3.
fn not_steady() -> Computer {
    let mut computer = Computer::new(Shape::default());
    computer.get().is_steady = false;
    computer.plug(&[3], Device::keyboard());
    computer.start().unwrap();
    computer.run(3_000);
    computer
}

#[test]
fn a_counter_that_stands_still() {
    let mut computer = not_steady();
    computer.get().report(&[3], &held(0, &[4]));
    computer.run(1_000);
    let again = times(&computer.get().keys, 4);
    assert!(again[1] >= 490 && again.len() > 8, "{again:?}");
    computer.report(&[3], &FREE);
    computer.run(3_000);
    computer.check_keyboard(&[3]);
}

/// Somebody types `ab` slowly on such a computer. When the alarm comes that was set for the first
/// key, the counter catches up. That says nothing about how long the second key is held down.
#[test]
fn an_alarm_for_another_key() {
    let mut computer = not_steady();
    computer.report(&[3], &held(0, &[4]));
    computer.run(80);
    computer.report(&[3], &FREE);
    computer.run(280);
    computer.keys();
    computer.report(&[3], &held(0, &[5]));
    computer.run(400);
    assert_eq!(computer.keys(), [(5, true)]);
}

/// The six keys of a report. Two cases are left out, because the page does not name them: a single
/// 1 among others, and the numbers of the eight keys with a bit.
fn six() -> impl Strategy<Value = Vec<u8>> {
    let key = prop_oneof![Just(0), 2..10_u8, 4..0xe0_u8, 0xe8..=0xff_u8];
    prop_oneof![1 => Just(vec![1; 6]), 8 => vec(key, 6)]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 60, failure_persistence: None, ..ProptestConfig::default() })]

    /// Any reports: what the driver says is what the page says, in this order.
    #[test]
    fn any_reports(reports in vec((any::<u8>(), six()), 1..40)) {
        let mut computer = with(Device::keyboard());
        let (mut bits, mut keys) = (0, Vec::new());
        for (new_bits, mut new_keys) in reports {
            computer.report(&[3], &held(new_bits, &new_keys));
            if new_keys == [1; 6] {
                new_keys.clone_from(&keys);
            }
            new_keys.retain(|key| *key > 3);
            let mut seen = BTreeSet::new();
            new_keys.retain(|key| seen.insert(*key));
            let mut gone = BTreeSet::new();
            let mut pressed = Vec::new();
            for bit in 0..8 {
                let (old, new) = (bits >> bit & 1, new_bits >> bit & 1);
                if old > new {
                    gone.insert(0xe0 + bit);
                } else if new > old {
                    pressed.push(0xe0 + bit);
                }
            }
            gone.extend(keys.iter().filter(|key| !new_keys.contains(key)));
            pressed.extend(new_keys.iter().filter(|key| !keys.contains(key)));
            let told = computer.keys();
            let count = gone.len();
            prop_assert_eq!(told.len(), count + pressed.len());
            let ups: BTreeSet<_> = told[..count].iter().filter(|key| !key.1).map(|key| key.0).collect();
            prop_assert_eq!(ups, gone);
            let downs: Vec<_> = told[count..].iter().filter(|key| key.1).map(|key| key.0).collect();
            prop_assert_eq!(downs, pressed);
            (bits, keys) = (new_bits, new_keys);
        }
    }
}
