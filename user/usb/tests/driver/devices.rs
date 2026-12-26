//! Devices that come and go: at each moment, several at once, and behind hubs.

use crate::bus::{Device, Speed, Trick};
use crate::paper::Build;
use crate::world::Computer;

#[test]
fn the_example_of_the_specification() {
    let mut computer = Computer::new(Build::default());
    computer.wait(100);
    computer.plug(&[7], Device::keyboard());
    computer.wait(400);
    assert_eq!(computer.log(), ["usb/1: port 7: a keyboard, 046d:c31c"]);
    computer.press(&[7], [2, 0, 0, 0, 0, 0, 0, 0]);
    computer.press(&[7], [2, 0, 4, 0, 0, 0, 0, 0]);
    computer.wait(50);
    assert_eq!(computer.keys(), [(0xe1, true), (4, true)]);
    computer.wait(490);
    assert_eq!(computer.keys(), [(4, true)]);
    computer.press(&[7], [0; 8]);
    computer.wait(20);
    assert_eq!(computer.keys(), [(4, false), (0xe1, false)]);
    computer.pull(&[7]);
    computer.wait(20);
    assert_eq!(computer.log(), ["usb/1: port 7: gone"]);
    assert_eq!(computer.world.get().paper.count_slots(), 0);
}

#[test]
fn the_steps_come_in_order() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[5], Device::keyboard_with(Speed::Full, 64, 8, 4));
    computer.wait(500);
    let paper = &computer.world.get().paper;
    let kinds: Vec<_> = paper.commands_done.iter().map(|done| done.0).collect();
    assert_eq!(kinds, [9, 11, 13, 12]);
    let requests: Vec<_> = paper.requests.iter().map(|(_, request)| *request).collect();
    let expected = [
        [0x80, 6, 0, 1, 0, 0, 8, 0],
        [0x80, 6, 0, 1, 0, 0, 18, 0],
        [0x80, 6, 0, 2, 0, 0, 9, 0],
        [0x80, 6, 0, 2, 0, 0, 34, 0],
        [0x00, 9, 1, 0, 0, 0, 0, 0],
        [0x21, 0x0b, 0, 0, 0, 0, 0, 0],
        [0x21, 0x0a, 0, 0, 0, 0, 0, 0],
    ];
    assert_eq!(requests, expected);
}

/// Where the devices of a test are, and how fast the hub before the last one is.
const PLACES: [(&[u8], Speed); 3] = [
    (&[5], Speed::High),
    (&[5, 2], Speed::High),
    (&[5, 2], Speed::Full),
];

#[test]
fn a_device_can_go_at_any_moment() {
    for (way, speed) in PLACES {
        for time in (0..700_000).step_by(1_709) {
            let mut computer = Computer::new(Build::default());
            computer.plug(&[8], Device::keyboard());
            if way.len() > 1 {
                computer.plug(&[5], Device::hub(speed, 4));
            }
            computer.wait(1_000);
            computer.log();
            computer.plug(way, Device::keyboard());
            let way = way.to_vec();
            let place = way.clone();
            computer.world.get().after(time, move |world| {
                assert!(world.paper.plug(&place, None).is_some());
            });
            computer.wait(700);
            // The one at port 8 did not notice anything.
            computer.try_keyboard(&[8]);
            computer.wait(600);
            let hubs = way.len();
            assert_eq!(computer.world.get().paper.count_slots(), hubs, "{time}");
            let log = computer.log();
            assert!(matches!(log.len(), 0 | 2), "{time}: {log:?}");
            // Another one works there.
            computer.plug(&way, Device::keyboard_with(Speed::Full, 64, 8, 4));
            computer.wait(1_000);
            computer.try_keyboard(&way);
            assert_eq!(computer.log().len(), 1);
        }
    }
}

#[test]
fn another_device_can_take_its_place_at_any_moment() {
    for (way, speed) in PLACES {
        for time in (0..700_000).step_by(2_311) {
            let mut computer = Computer::new(Build::default());
            if way.len() > 1 {
                computer.plug(&[5], Device::hub(speed, 4));
            }
            computer.wait(1_000);
            computer.log();
            computer.plug(way, Device::keyboard());
            let place = way.to_vec();
            computer.world.get().after(time, move |world| {
                assert!(world.paper.plug(&place, None).is_some());
                let device = Device::keyboard_with(Speed::Full, 64, 16, 2);
                world.paper.plug(&place, Some(device));
            });
            computer.wait(2_200);
            computer.try_keyboard(way);
            let log = computer.log();
            assert!(log.iter().all(|line| !line.contains("WARN")), "{log:?}");
            assert_eq!(computer.world.get().paper.count_slots(), way.len());
        }
    }
}

#[test]
fn a_hub_can_go_at_any_moment() {
    for speed in [Speed::High, Speed::Full] {
        for time in (0..1_400_000).step_by(4_703) {
            let mut computer = Computer::new(Build::default());
            computer.plug(&[8], Device::keyboard());
            computer.wait(500);
            computer.plug(&[5], Device::hub(speed, 4));
            computer.plug(&[5, 1], Device::keyboard());
            computer.plug(&[5, 3], Device::hub(speed, 2));
            computer.plug(&[5, 3, 2], Device::keyboard());
            computer.world.get().after(time, |world| {
                assert!(world.paper.plug(&[5], None).is_some());
            });
            computer.wait(1_600);
            computer.try_keyboard(&[8]);
            computer.wait(500);
            assert_eq!(computer.world.get().paper.count_slots(), 1, "{time}");
            let log = computer.log();
            // Whatever has come is also gone.
            let gone = log.iter().filter(|line| line.contains("gone")).count();
            assert_eq!(2 * gone + 1, log.len(), "{time}: {log:?}");
            computer.plug(&[5], Device::keyboard());
            computer.wait(400);
            computer.try_keyboard(&[5]);
        }
    }
}

#[test]
fn a_device_must_stay_for_a_while() {
    let mut computer = Computer::new(Build::default());
    computer.wait(100);
    // It loses the contact every 60 ms.
    for _ in 0..20 {
        computer.plug(&[5], Device::keyboard());
        computer.wait(60);
        computer.pull(&[5]);
        computer.wait(1);
    }
    assert!(computer.world.get().paper.commands_done.is_empty());
    computer.plug(&[5], Device::keyboard());
    computer.wait(99);
    let resets = |computer: &Computer| {
        let mut world = computer.world.get();
        world.paper.device(&[5]).unwrap().resets
    };
    assert_eq!(resets(&computer), 0);
    computer.wait(15);
    assert_eq!(resets(&computer), 1);
    computer.wait(400);
    computer.try_keyboard(&[5]);
}

#[test]
fn each_device_gets_a_ring_that_begins_anew() {
    let mut computer = Computer::new(Build::default());
    // The driver has 17 places, and takes one after the other.
    for _ in 0..18 {
        computer.plug(&[5], Device::keyboard());
        computer.wait(500);
        // Now the ring for reports has begun again from its start once.
        for _ in 0..8 {
            computer.try_keyboard(&[5]);
        }
        computer.pull(&[5]);
        computer.wait(100);
    }
}

/// A keyboard goes, and another one comes after the driver has looked at the port, and before it
/// tells the hub that it knows of the change. The hub never reports the second one.
#[test]
fn a_change_behind_a_hub_can_hide_another_one() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[5], Device::hub(Speed::High, 4));
    computer.plug(&[5, 2], Device::keyboard());
    computer.wait(1_500);
    computer.try_keyboard(&[5, 2]);
    {
        let mut world = computer.world.get();
        let port = world.paper.device(&[5]).unwrap().port(2).unwrap();
        port.early = Some(Box::new(Device::keyboard()));
    }
    computer.pull(&[5, 2]);
    computer.wait(500);
    computer.try_keyboard(&[5, 2]);
}

#[test]
fn many_devices_at_once() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[5], Device::hub(Speed::High, 7));
    computer.plug(&[6], Device::hub(Speed::Full, 7));
    computer.plug(&[7], Device::printer());
    for port in 1..=7 {
        computer.plug(&[5, port], Device::keyboard());
        computer.plug(&[6, port], Device::keyboard());
    }
    computer.wait(6_000);
    let log = computer.log();
    assert_eq!(log.len(), 17, "{log:?}");
    assert!(
        log.contains(&"usb/1: port 7: Hyle cannot use this device, 04f9:0027, class 7".to_owned())
    );
    for port in 1..=7 {
        computer.try_keyboard(&[5, port]);
        computer.try_keyboard(&[6, port]);
    }
    // There are 16 now. The next one waits until there is room.
    computer.plug(&[8], Device::keyboard());
    computer.wait(1_000);
    let expected = "WARN usb/1: port 8: there are 16 keyboards, hubs and sticks already";
    assert_eq!(computer.log(), [expected]);
    computer.wait(5_000);
    assert_eq!(computer.world.get().paper.device(&[8]).unwrap().resets, 1);
    computer.pull(&[6, 3]);
    computer.wait(1_000);
    computer.try_keyboard(&[8]);
    computer.pull(&[6]);
    computer.wait(1_000);
    assert_eq!(computer.world.get().paper.count_slots(), 9);
}

#[test]
fn a_device_that_says_nothing_holds_up_nobody() {
    let mut computer = Computer::new(Build::default());
    let mut silent = Device::keyboard();
    silent.always = Some(Trick::Never);
    computer.plug(&[5], silent);
    computer.wait(50);
    computer.plug(&[6], Device::keyboard());
    // One attempt takes about a second. Then it goes to the end of the row.
    computer.wait(1_400);
    computer.try_keyboard(&[6]);
}

#[test]
fn hubs_behind_hubs() {
    for (first, second) in [
        (Speed::High, Speed::High),
        (Speed::High, Speed::Full),
        (Speed::Full, Speed::Full),
    ] {
        let mut computer = Computer::new(Build {
            has_large_contexts: true,
            ..Build::default()
        });
        let mut way = vec![6];
        for depth in 0..5 {
            let speed = if depth < 2 { first } else { second };
            computer.plug(&way, Device::hub(speed, 15));
            computer.plug(&[&way[..], &[1]].concat(), Device::keyboard());
            way.push(15 - depth);
        }
        // A sixth hub is of no use, but a keyboard is.
        computer.plug(&way, Device::hub(second, 4));
        computer.wait(9_000);
        let log = computer.log();
        assert_eq!(log.len(), 11, "{log:?}");
        assert!(
            log.contains(
                &"usb/1: port 6.15.14.13.12.11: Hyle cannot use this device, 05e3:0608, class 9"
                    .to_owned()
            )
        );
        for depth in 1..=5 {
            computer.try_keyboard(&[&way[..depth], &[1]].concat());
        }
        computer.pull(&way);
        computer.wait(300);
        computer.plug(&way, Device::keyboard());
        computer.wait(1_000);
        computer.try_keyboard(&way);
        computer.log();
        // The log takes only so many lines within a minute.
        computer.wait(60_000);
        computer.pull(&[6]);
        computer.wait(500);
        assert_eq!(computer.world.get().paper.count_slots(), 0);
        assert_eq!(computer.log().len(), 11);
    }
}

#[test]
fn only_15_ports_of_a_hub_count() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[6], Device::hub(Speed::High, 20));
    computer.plug(&[6, 15], Device::keyboard());
    computer.plug(&[6, 16], Device::keyboard());
    computer.wait(2_000);
    assert_eq!(computer.log().len(), 2);
    computer.try_keyboard(&[6, 15]);
}

#[test]
fn ports_can_switch_themselves_off() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[5], Device::keyboard());
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.plug(&[6, 2], Device::keyboard());
    computer.wait(2_000);
    computer.press(&[5], [0, 0, 4, 0, 0, 0, 0, 0]);
    computer.press(&[6, 2], [0, 0, 5, 0, 0, 0, 0, 0]);
    computer.wait(50);
    computer.keys();
    computer.world.get().paper.switch_port_off(5);
    computer
        .world
        .get()
        .paper
        .device(&[6])
        .unwrap()
        .port(2)
        .unwrap()
        .switch_off();
    computer.wait(1_500);
    let mut keys = computer.keys();
    keys.sort_unstable();
    keys.dedup();
    assert!(keys.contains(&(4, false)) && keys.contains(&(5, false)));
    computer.try_keyboard(&[5]);
    computer.try_keyboard(&[6, 2]);
    // The same if a device wants too much power.
    computer.world.get().paper.overload_port(5);
    computer
        .world
        .get()
        .paper
        .device(&[6])
        .unwrap()
        .port(2)
        .unwrap()
        .overload();
    computer.wait(2_500);
    computer.try_keyboard(&[5]);
    computer.try_keyboard(&[6, 2]);
}

#[test]
fn a_hub_can_lose_its_power() {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.plug(&[6, 2], Device::keyboard());
    computer.wait(2_000);
    let change = |computer: &Computer, status| {
        let mut world = computer.world.get();
        let hub = world.paper.device(&[6]).unwrap().hub.as_mut().unwrap();
        for port in &mut hub.ports {
            port.lose_power();
            port.changes |= 1;
        }
        hub.status = status;
        hub.changes |= 1;
    };
    change(&computer, 1);
    computer.wait(1_000);
    assert_eq!(computer.world.get().paper.count_slots(), 1);
    change(&computer, 0);
    computer.wait(2_000);
    computer.try_keyboard(&[6, 2]);
}

#[test]
fn a_hub_can_fail() {
    for trick in [Trick::Never, Trick::Stall, Trick::Error(4)] {
        for count in [1, 2, 3, 5] {
            let mut computer = Computer::new(Build::default());
            computer.plug(&[6], Device::hub(Speed::High, 4));
            computer.plug(&[6, 2], Device::keyboard());
            computer.wait(2_000);
            computer.log();
            let mut world = computer.world.get();
            let hub = world.paper.device(&[6]).unwrap();
            for number in hub.asked..hub.asked + count {
                hub.tricks.insert(number, trick.clone());
            }
            drop(world);
            // This makes the driver ask the hub.
            computer.plug(&[6, 3], Device::keyboard());
            computer.wait(12_000);
            let context = format!("{trick:?}, {count}: {:?}", computer.log());
            assert_eq!(computer.world.get().paper.count_slots(), 3, "{context}");
            computer.try_keyboard(&[6, 2]);
            computer.try_keyboard(&[6, 3]);
        }
    }
}

#[test]
fn errors_in_the_reports_of_a_hub() {
    for count in [1, 2, 3, 4, 6] {
        let mut computer = Computer::new(Build::default());
        computer.plug(&[6], Device::hub(Speed::High, 4));
        computer.wait(1_000);
        computer.world.get().paper.device(&[6]).unwrap().errors = vec![Some(4); count].into();
        computer.plug(&[6, 3], Device::keyboard());
        computer.wait(6_000);
        computer.try_keyboard(&[6, 3]);
        let resets = computer.world.get().paper.device(&[6]).unwrap().resets;
        assert_eq!(resets, 1 + count / 3);
    }
}

#[test]
fn the_log_does_not_overflow() {
    let mut computer = Computer::new(Build::default());
    let mut lines = 0;
    for number in 0..40 {
        computer.plug(&[5], Device::keyboard());
        computer.wait(400);
        computer.pull(&[5]);
        computer.wait(100);
        let log = computer.log();
        lines += log.len();
        let is_notice = |line: &String| line.starts_with("WARN usb/1: too many lines");
        assert_eq!(log.iter().any(is_notice), number == 10, "{log:?}");
    }
    assert_eq!(lines, 21);
    computer.wait(60_000);
    computer.plug(&[5], Device::keyboard());
    computer.wait(400);
    assert_eq!(computer.log().len(), 1);
}
