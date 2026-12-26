//! Keys: which calls a report leads to, the repetition with its exact times, and the crashes of
//! the keyboard server and of the clock.

use protocol::Error;
use usb::End;

use crate::bus::{Device, Speed, Trick};
use crate::paper::Build;
use crate::world::Computer;

/// One report with these keys.
fn report(bits: u8, keys: &[u8]) -> [u8; 8] {
    let mut report = [0; 8];
    report[0] = bits;
    report[2..2 + keys.len()].copy_from_slice(keys);
    report
}

/// A computer whose registers take no time, with keyboards at these ports. They ask every
/// millisecond.
fn computer(ports: &[u8]) -> Computer {
    let mut computer = Computer::new(Build::default());
    for port in ports {
        computer.plug(&[*port], Device::keyboard_with(Speed::Full, 8, 8, 1));
    }
    // The last alarm for them is over too.
    computer.wait(6_000);
    assert_eq!(computer.log().len(), ports.len());
    computer.world.get().tick = 0;
    computer
}

/// The same, only to the millisecond. An alarm that is set anew can be so much late.
fn roughly(computer: &mut Computer, start: u64) -> Vec<(u64, u8, bool)> {
    let keys = since(computer, start).into_iter();
    keys.map(|(time, usage, is_down)| (time / 1_000, usage, is_down))
        .collect()
}

/// Sends a report, and returns the time of the first key that arrives.
fn press(computer: &mut Computer, port: u8, report: [u8; 8]) -> u64 {
    computer.keys();
    computer.press(&[port], report);
    computer.wait(3);
    computer.world.get().keys[0].0
}

/// Returns the keys since the last call, with their times after `start`.
fn since(computer: &mut Computer, start: u64) -> Vec<(u64, u8, bool)> {
    let keys = std::mem::take(&mut computer.world.get().keys);
    let keys = keys.into_iter();
    keys.map(|(time, usage, is_down)| (time - start, usage, is_down))
        .collect()
}

#[test]
fn a_key_comes_again_at_exact_times() {
    let mut computer = computer(&[5]);
    let start = press(&mut computer, 5, report(0, &[4]));
    computer.wait(496);
    assert_eq!(since(&mut computer, start), [(0, 4, true)]);
    computer.wait(162);
    let expected = [500_000, 540_000, 580_000, 620_000, 660_000];
    let expected = expected.map(|time| (time, 4, true));
    assert_eq!(since(&mut computer, start), expected);
    // It ends with the key, and does not come back.
    computer.press(&[5], report(0, &[]));
    computer.wait(2_000);
    let keys = since(&mut computer, start);
    assert_eq!((keys.len(), keys[0].2), (1, false));
}

#[test]
fn only_the_last_key_comes_again() {
    let mut computer = computer(&[5, 6]);
    press(&mut computer, 5, report(0, &[4]));
    computer.wait(300);
    // The next one has its own 500 ms, also on another keyboard.
    let start = press(&mut computer, 6, report(0, &[5]));
    computer.wait(540);
    let expected = [(0, 5, true), (500, 5, true), (540, 5, true)];
    assert_eq!(roughly(&mut computer, start), expected);
    // Letting go of another one changes nothing.
    computer.press(&[5], report(0, &[]));
    computer.wait(40);
    let keys = roughly(&mut computer, start);
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[1], (580, 5, true));
    // Letting go of the last one does not bring back the one before.
    press(&mut computer, 5, report(0, &[4]));
    press(&mut computer, 5, report(0, &[4, 6]));
    press(&mut computer, 5, report(0, &[4]));
    computer.keys();
    computer.wait(1_000);
    assert_eq!(computer.keys(), []);
}

#[test]
fn keys_with_a_bit_do_not_come_again() {
    let mut computer = computer(&[5]);
    press(&mut computer, 5, report(0xff, &[]));
    computer.wait(1_000);
    let expected = (0xe0..=0xe7).map(|usage| (usage, true));
    assert_eq!(computer.keys(), expected.collect::<Vec<_>>());
    press(&mut computer, 5, report(0, &[]));
    assert_eq!(computer.keys().len(), 8);
    // One that is pressed later ends the repetition of another key.
    press(&mut computer, 5, report(0, &[4]));
    press(&mut computer, 5, report(2, &[4]));
    assert_eq!(computer.keys(), [(0xe1, true)]);
    computer.wait(1_000);
    assert_eq!(computer.keys(), []);
    // If it is there already, the key comes again.
    press(&mut computer, 5, report(2, &[4, 5]));
    computer.wait(520);
    assert_eq!(computer.keys(), [(5, true), (5, true)]);
}

#[test]
fn a_late_driver_repeats_nothing_twice() {
    let mut computer = computer(&[5]);
    let start = press(&mut computer, 5, report(0, &[4]));
    computer.wait(500);
    assert_eq!(since(&mut computer, start).len(), 2);
    // It wakes up after 10 repetitions. One comes now, and the next one 40 ms later.
    computer.sleep(400);
    computer.wait(39);
    assert_eq!(roughly(&mut computer, start), [(902, 4, true)]);
    computer.wait(2);
    assert_eq!(roughly(&mut computer, start), [(942, 4, true)]);
    // It wakes up when the key is up already. That comes first.
    computer.press(&[5], report(0, &[]));
    computer.sleep(1_000);
    computer.wait(100);
    assert_eq!(computer.keys(), [(4, false)]);
}

#[test]
fn too_many_keys() {
    let mut computer = computer(&[5]);
    let six = [4, 5, 6, 7, 8, 9];
    press(&mut computer, 5, report(0, &six));
    assert_eq!(computer.keys(), six.map(|usage| (usage, true)));
    press(&mut computer, 5, report(2, &[1; 6]));
    assert_eq!(computer.keys(), [(0xe1, true)]);
    press(&mut computer, 5, report(0, &six));
    assert_eq!(computer.keys(), [(0xe1, false)]);
    // Numbers that stand for no key, and one that comes twice.
    press(&mut computer, 5, report(0, &[4, 4, 2, 3, 0, 9]));
    assert_eq!(computer.keys(), [5, 6, 7, 8].map(|usage| (usage, false)));
}

#[test]
fn a_keyboard_that_goes_lets_go_of_its_keys() {
    let mut computer = computer(&[5, 6]);
    press(&mut computer, 6, report(0, &[9]));
    press(&mut computer, 5, report(0b11, &[4, 5]));
    computer.keys();
    computer.pull(&[5]);
    computer.wait(1_000);
    let expected = [(4, false), (5, false), (0xe0, false), (0xe1, false)];
    assert_eq!(computer.keys(), expected);
    assert_eq!(computer.log(), ["usb/1: port 5: gone"]);
}

#[test]
fn the_keyboard_server_can_be_missing() {
    let mut computer = computer(&[5, 6]);
    computer.world.get().keyboard = None;
    for usage in 4..9 {
        computer.press(&[5], report(0, &[usage]));
        computer.wait(20);
    }
    // Shift stays down on one keyboard, and Ctrl on the other.
    computer.press(&[5], report(2, &[8, 9]));
    computer.press(&[6], report(1, &[]));
    computer.wait(700);
    assert_eq!(computer.keys(), []);
    computer.world.get().start_keyboard();
    computer.press(&[5], report(2, &[8, 9, 10]));
    computer.wait(20);
    assert_eq!(computer.keys(), [(0xe0, true), (0xe1, true), (10, true)]);
    computer.press(&[5], report(0, &[8]));
    computer.wait(20);
    assert_eq!(computer.keys(), [(9, false), (10, false), (0xe1, false)]);
}

#[test]
fn the_keyboard_server_can_crash() {
    let mut computer = computer(&[5]);
    let start = press(&mut computer, 5, report(2, &[4]));
    computer.wait(100);
    computer.keys();
    computer.world.get().start_keyboard();
    // The new one hears first which keys with a bit are down, and then the key again.
    computer.wait(420);
    let expected = [(500_000, 0xe1, true), (500_000, 4, true)];
    assert_eq!(since(&mut computer, start), expected);
    // The key that has changed now does not come twice.
    computer.world.get().start_keyboard();
    computer.press(&[5], report(3, &[4]));
    computer.wait(5);
    assert_eq!(computer.keys(), [(0xe1, true), (0xe0, true)]);
    computer.world.get().start_keyboard();
    computer.press(&[5], report(1, &[4]));
    computer.wait(5);
    assert_eq!(computer.keys(), [(0xe0, true), (0xe1, false)]);
}

#[test]
fn the_keyboard_server_can_refuse() {
    let mut computer = computer(&[5]);
    computer.world.get().refusal = Some(Error::LimitReached.into());
    computer.press(&[5], report(0, &[4]));
    computer.wait(20);
    computer.world.get().refusal = None;
    computer.press(&[5], report(0, &[]));
    computer.wait(20);
    assert_eq!(computer.keys(), [(4, false)]);
}

#[test]
fn everything_has_its_full_time_after_a_crash_of_the_clock() {
    let mut computer = computer(&[5]);
    press(&mut computer, 5, report(0, &[4]));
    computer.wait(400);
    computer.keys();
    let mut world = computer.world.get();
    let start = world.now;
    world.end_clock();
    world.has_clock = true;
    drop(world);
    computer.wait(541);
    let expected = [(500_000, 4, true), (540_000, 4, true)];
    assert_eq!(since(&mut computer, start), expected);
}

#[test]
fn without_a_clock_the_driver_still_types() {
    let mut computer = computer(&[5]);
    press(&mut computer, 5, report(0, &[4]));
    computer.keys();
    computer.world.get().end_clock();
    computer.plug(&[6], Device::keyboard());
    computer.wait(1_500);
    assert_eq!(computer.keys(), []);
    computer.press(&[5], report(0, &[5]));
    computer.wait(700);
    assert_eq!(computer.keys(), [(4, false), (5, true)]);
    assert!(computer.usb.misses_clock());
    assert_eq!(computer.log(), Vec::<String>::new());
    computer.world.get().has_clock = true;
    computer.wait(525);
    assert_eq!(computer.keys(), [(5, true)]);
    assert!(!computer.usb.misses_clock());
    assert_eq!(computer.log().len(), 1);
    computer.press(&[5], report(0, &[]));
    computer.wait(20);
    computer.try_keyboard(&[6]);
}

#[test]
fn the_clock_can_crash_at_any_time() {
    for time in (0..400).step_by(7) {
        let mut computer = Computer::new(Build::default());
        computer.plug(&[5], Device::hub(Speed::High, 4));
        computer.plug(&[5, 1], Device::keyboard());
        computer.plug(&[6], Device::keyboard());
        computer.wait(time);
        computer.world.get().end_clock();
        computer.wait(130);
        computer.world.get().has_clock = true;
        computer.wait(2_500);
        assert_eq!(computer.log().len(), 3, "{time}");
        computer.try_keyboard(&[5, 1]);
        computer.try_keyboard(&[6]);
    }
}

#[test]
fn all_queues_go_round() {
    let mut computer = computer(&[5, 6]);
    // The ring for reports has 15 entries, and that for events 256.
    for number in 0..700_u16 {
        let usage = 4 + (number % 90) as u8;
        for port in [5, 6] {
            computer.press(&[port], report(0, &[usage + port]));
            computer.wait(3);
            computer.press(&[port], report(0, &[]));
            computer.wait(3);
            let usage = usage + port;
            assert_eq!(computer.keys(), [(usage, true), (usage, false)]);
        }
    }
}

#[test]
fn many_reports_at_once() {
    let mut computer = computer(&[5]);
    for number in 0..500_u16 {
        computer.press(&[5], report(0, &[4 + (number % 90) as u8]));
    }
    // The driver does not run for a while. The controller goes on only when it has asked again.
    computer.sleep(100);
    computer.wait(600);
    assert_eq!(computer.keys().len(), 999);
}

#[test]
fn a_driver_with_nothing_to_do_sleeps() {
    let mut computer = computer(&[5]);
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.wait(2_000);
    let (calls, alarms) = (computer.calls, computer.world.get().alarms);
    computer.wait(100_000);
    // It only looks at the controller every 2 seconds.
    assert!((50..70).contains(&(computer.calls - calls)));
    assert!((50..70).contains(&(computer.world.get().alarms - alarms)));
    // Without a device, it does not even do that.
    computer.pull(&[5]);
    computer.pull(&[6]);
    computer.wait(3_000);
    let (calls, alarms) = (computer.calls, computer.world.get().alarms);
    computer.wait(100_000);
    assert_eq!(computer.calls, calls);
    assert_eq!(computer.world.get().alarms, alarms);
}

#[test]
fn a_controller_can_break_in_silence() {
    for is_gone in [false, true] {
        let mut computer = computer(&[5]);
        computer.wait(10_000);
        let mut world = computer.world.get();
        world.paper.break_down();
        world.paper.interrupts = 0;
        if is_gone {
            world.paper.junk = Some([].into());
        }
        drop(world);
        computer.wait(2_000);
        assert_eq!(computer.end, Some(End::Broken));
    }
}

#[test]
fn a_device_gets_its_turn_when_the_clock_is_back() {
    let mut computer = computer(&[5]);
    let mut silent = Device::keyboard();
    silent.tricks.insert(3, Trick::Never);
    computer.plug(&[6], silent);
    computer.wait(50);
    computer.plug(&[7], Device::keyboard());
    computer.wait(500);
    // While the driver has no clock, the first one goes. So nothing has a time any more.
    computer.world.get().end_clock();
    computer.pull(&[6]);
    computer.wait(1_000);
    assert!(computer.usb.misses_clock());
    computer.world.get().has_clock = true;
    computer.wait(500);
    computer.try_keyboard(&[7]);
}

/// A computer whose counter stands still while the processor sleeps.
fn unsteady_computer(ports: &[u8]) -> Computer {
    let mut computer = computer(ports);
    computer.world.get().is_steady = false;
    computer.wait(3_000);
    computer
}

#[test]
fn a_counter_that_stands_still_makes_no_time_too_short() {
    // The second key comes at any moment of an alarm for the first one.
    for time in (0..60).chain([200, 499]) {
        let mut computer = unsteady_computer(&[5]);
        computer.press(&[5], report(0, &[4]));
        computer.wait(time);
        computer.press(&[5], report(0, &[4, 5]));
        computer.wait(2);
        let start = computer.world.get().keys.last().unwrap().0;
        computer.wait(700);
        let keys = &computer.world.get().keys;
        let again = keys.iter().find(|key| key.0 > start).unwrap();
        assert_eq!(again.1, 5);
        assert!(
            (500_000..512_000).contains(&(again.0 - start)),
            "{time}: {again:?}"
        );
    }
}

#[test]
fn a_counter_that_stands_still_makes_no_time_too_long() {
    for is_steady in [false, true] {
        let mut computer = unsteady_computer(&[5]);
        computer.world.get().is_steady = is_steady;
        let mut device = Device::keyboard();
        device.tricks.insert(3, Trick::Never);
        computer.plug(&[6], device);
        // One attempt fails after a second. Meanwhile, somebody types without a break.
        for number in 0..700_u16 {
            computer.press(&[5], report(0, &[4 + (number % 50) as u8]));
            computer.wait(3);
        }
        assert_eq!(computer.log().len(), 1);
        computer.try_keyboard(&[6]);
    }
}

#[cfg(feature = "testing")]
#[test]
fn a_test_can_ask_for_a_crash() {
    let crashes = |bits: u8, keys: &[u8]| {
        let mut computer = computer(&[5]);
        computer.press(&[5], report(bits, keys));
        let world = computer.world.clone();
        let run = std::panic::AssertUnwindSafe(move || computer.wait(20));
        let has_crashed = std::panic::catch_unwind(run).is_err();
        // The driver has seen the report, but no key has arrived.
        assert_eq!(world.get().keys.is_empty(), has_crashed);
        has_crashed
    };
    // Left and right count the same.
    assert!(crashes(0x07, &[0x45]) && crashes(0x70, &[4, 0x45]) && crashes(0xff, &[0x45]));
    assert!(!crashes(0x07, &[0x44]) && !crashes(0x03, &[0x45]));
    // Ctrl, Shift and Ctrl again are only two of them.
    assert!(!crashes(0x13, &[0x45]));
}
