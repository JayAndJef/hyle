//! Devices with long descriptions, or with several configurations. The driver reads all of them before
//! it chooses one, because each can have storage ("looked" in `docs/spec/usb-devices.md`).

use proptest::collection::vec;
use proptest::prelude::*;
use usb::Service;

use crate::bus::{Device, Speed, Trick, configure};
use crate::paper::{Build, CommandTrick, STOP_ENDPOINT};
use crate::two_servers::{DOUBT, check_unknown, stick, with_copy};
use crate::world::Computer;

/// An interface that Hyle cannot use, as phones have.
const VENDOR: &[u8] = &[9, 4, 0, 0, 0, 0xff, 0xff, 0, 0];
/// One for storage.
const STORAGE: &[u8] = &[9, 4, 1, 0, 0, 8, 6, 0x50, 0];

const TOO_LONG: &str = "its description is too long or wrong, and the rest can be storage";
const TOO_MANY: &str = "it has more than 8 configurations, and the others can have storage";
const NOT_READABLE: &str = "a further configuration was not readable, and can have storage";
const NOT_USED: &str = "it has storage that Hyle cannot use";

/// Adds so many configurations without storage.
fn with_more(mut device: Device, count: usize) -> Device {
    for _ in 0..count {
        device.add_configuration(&[VENDOR]);
    }
    device
}

/// Checks that the device at port 5 keeps the driver from calling `looked`, for this reason.
#[track_caller]
fn check_open(mut computer: Computer, reason: &str) {
    computer.wait(16_000);
    let line = format!("{DOUBT}{reason}");
    let log = computer.world.get().log.clone();
    assert!(log.iter().any(|(_, other)| *other == line), "{log:?}");
    check_unknown(computer);
}

/// Which configurations the driver has asked the device at port 5 for, with how many bytes.
fn asked(computer: &Computer) -> Vec<(u8, u16)> {
    let world = computer.world.get();
    let requests = world.paper.requests.iter();
    let requests = requests.filter(|(way, request)| way[..] == [5] && request[..2] == [0x80, 6]);
    let configurations = requests.filter(|(_, request)| request[3] == 2);
    configurations
        .map(|(_, request)| (request[2], u16::from_le_bytes([request[6], request[7]])))
        .collect()
}

/// "Up to 16,384 bytes of it count, because cameras can have long ones."
#[test]
fn a_long_description_is_read_to_its_end() {
    for size in [3_000, 4_096, 4_097, 16_383, 16_384] {
        let mut camera = Device::printer();
        camera.stretch(size);
        assert_eq!(camera.configuration.len(), size);
        let mut computer = with_copy(camera);
        assert!(computer.time_until_looked() < 3_000);
        assert_eq!(asked(&computer), [(0, 9), (0, size as u16)]);

        // The last bytes count too.
        let mut camera = Device::printer();
        camera.stretch(size - 9);
        camera.configuration.extend(STORAGE);
        camera.count_configuration();
        check_open(with_copy(camera), NOT_USED);
    }
    for size in [16_385, 16_386, 20_000, 65_535] {
        let mut camera = Device::printer();
        camera.stretch(size);
        let computer = with_copy(camera);
        check_open(computer, TOO_LONG);
    }
}

/// "After the first configuration, it asks for each further one, before it chooses any."
#[test]
fn all_configurations_are_read() {
    let mut computer = with_copy(with_more(Device::printer(), 3));
    assert!(computer.time_until_looked() < 3_000);
    let each = |index| [(index, 9), (index, 18)];
    let all = [&[(0, 9), (0, 25)][..], &[1, 2, 3].map(each).concat()].concat();
    assert_eq!(asked(&computer), all);

    for number in 2..=8 {
        for device in [Device::printer(), Device::keyboard()] {
            let is_keyboard = device.interface.is_some();
            let mut device = with_more(device, number - 2);
            device.add_configuration(&[VENDOR, STORAGE]);
            let device = with_more(device, 8 - number);
            let mut computer = with_copy(device);
            if is_keyboard {
                computer.wait(1_000);
                computer.try_keyboard(&[5]);
            }
            check_open(computer, NOT_USED);
        }
    }

    // A further one can be long too.
    let mut phone = with_more(Device::printer(), 2);
    let mut long = Device::printer();
    long.stretch(16_384);
    phone.more[0] = long.configuration.clone();
    with_copy(phone.clone()).time_until_looked();
    long.configuration.extend([2, 0x24]);
    long.count_configuration();
    phone.more[1] = long.configuration;
    check_open(with_copy(phone), TOO_LONG);
}

#[test]
fn more_than_8_configurations_are_not_read() {
    let mut computer = with_copy(with_more(Device::printer(), 7));
    computer.time_until_looked();
    for count in [9, 10, 255] {
        let mut device = with_more(Device::keyboard(), 8);
        device.description[17] = count;
        let mut computer = with_copy(device);
        computer.wait(1_000);
        computer.try_keyboard(&[5]);
        let last = asked(&computer).into_iter().max();
        assert_eq!(last, Some((7, 18)));
        check_open(computer, TOO_MANY);
    }
}

/// "An error at a further configuration does not count as a failed attempt: a keyboard still works."
#[test]
fn a_further_configuration_can_be_unreadable() {
    let tricks = [
        Trick::Stall,
        Trick::Error(4),
        Trick::Never,
        Trick::Lie(Vec::new()),
        Trick::Lie(vec![0; 9]),
        Trick::Lie(vec![0xff; 18]),
    ];
    // The start can name fewer bytes than it has itself.
    let short = [
        Trick::Lie(vec![9, 2, 8, 0, 1, 1, 0, 0, 0]),
        Trick::Lie(vec![8, 2, 9, 0, 1, 1, 0, 0]),
    ];
    let starts = short
        .iter()
        .flat_map(|trick| [5, 7, 9].map(|request| (request, trick.clone())));
    let all = tricks
        .iter()
        .flat_map(|trick| (5..=10).map(move |request| (request, trick.clone())));
    for (request, trick) in all.chain(starts) {
        // The requests 1 to 4 read the first configuration, and each further one takes two.
        let mut device = with_more(Device::keyboard(), 3);
        device.tricks.insert(request, trick);
        let mut computer = with_copy(device);
        computer.wait(2_500);
        computer.try_keyboard(&[5]);
        // Nobody asks for the rest after an error, and there was only one attempt.
        assert_eq!(asked(&computer).len(), request - 2);
        check_open(computer, NOT_READABLE);
    }
    // Two attempts have failed already.
    let mut device = with_more(Device::keyboard(), 1);
    for request in [1, 3, 9] {
        device.tricks.insert(request, Trick::Stall);
    }
    let mut computer = with_copy(device);
    computer.wait(3_000);
    computer.try_keyboard(&[5]);
    check_open(computer, NOT_READABLE);
}

/// After a strange request, some devices do not answer any more until they are reset.
#[test]
fn a_device_can_break_at_a_further_configuration() {
    for trick in [Trick::Stall, Trick::Never] {
        for request in 5..=10 {
            let mut device = with_more(Device::keyboard(), 3);
            // The request with this number is the last one before the reset. Then the next attempt
            // asks for the address.
            device.tricks.insert(request, trick.clone());
            device.tricks.insert(request + 1, trick.clone());
            let mut computer = with_copy(device);
            computer.wait(5_000);
            computer.try_keyboard(&[5]);
            assert!(asked(&computer).iter().any(|(index, _)| *index != 0));
            check_open(computer, NOT_READABLE);
        }
        // Everything was read before it broke. So nothing is open.
        let mut device = with_more(Device::keyboard(), 3);
        device.tricks.insert(11, trick);
        let mut computer = with_copy(device);
        computer.time_until_looked();
        computer.try_keyboard(&[5]);
        // The second attempt leaves the further ones out.
        assert_eq!(asked(&computer).len(), 8 + 2);
    }
}

/// "One attempt has 5 seconds for everything together." The further configurations may need more, and
/// the keyboard still works.
#[test]
fn further_configurations_can_be_too_slow_together() {
    for count in 1..=7 {
        for failures in 0..3 {
            let mut computer = Computer::with_disks(Build::default(), |world| {
                world.paper.request_time = 600_000;
                let mut device = with_more(Device::keyboard(), count);
                // Each attempt begins with the address.
                for number in 0..failures {
                    device.tricks.insert(1 + 2 * number, Trick::Stall);
                }
                world.paper.plug(&[5], Some(device));
            });
            computer.wait(20_000);
            computer.try_keyboard(&[5]);
        }
    }
}

/// A length that changes between two requests, or that does not fit to what comes.
#[test]
fn lengths_can_lie() {
    let head = |total: u16| {
        let [low, high] = total.to_le_bytes();
        Trick::Lie(vec![9, 2, low, high, 1, 2, 0, 0, 0])
    };
    let whole = |total: u16, pieces: &[&[u8]]| {
        let mut bytes = configure(pieces);
        bytes[2..4].copy_from_slice(&total.to_le_bytes());
        Trick::Lie(bytes)
    };
    // The answer to the head, the answer to the second request, and why the device stays open.
    let cases = [
        // More comes with the first request than there is.
        (head(1_000), whole(18, &[VENDOR]), None),
        (head(65_535), whole(18, &[VENDOR]), None),
        // It has become longer.
        (head(18), whole(27, &[VENDOR, STORAGE]), Some(TOO_LONG)),
        (head(9), whole(27, &[VENDOR, STORAGE]), Some(TOO_LONG)),
        (head(18), whole(65_535, &[VENDOR]), Some(TOO_LONG)),
        // Storage behind the end that it names counts.
        (head(27), whole(18, &[VENDOR, STORAGE]), Some(NOT_USED)),
        (head(27), whole(0, &[VENDOR, STORAGE]), Some(NOT_USED)),
        // Parts of the length 0 or 1, and one that is longer than the rest.
        (head(27), whole(20, &[VENDOR, &[0, 4]]), Some(TOO_LONG)),
        (head(27), whole(20, &[VENDOR, &[1, 4]]), Some(TOO_LONG)),
        (head(27), whole(20, &[VENDOR, &[3, 4]]), Some(TOO_LONG)),
        (head(27), whole(10, &[&[0]]), Some(TOO_LONG)),
        (head(27), whole(20, &[VENDOR, &[255, 4]]), Some(TOO_LONG)),
    ];
    for (head, whole, reason) in cases {
        for index in 0..3 {
            let device = if index == 0 {
                Device::printer()
            } else {
                Device::keyboard()
            };
            let mut device = with_more(device, 2);
            device.tricks.insert(3 + 2 * index, head.clone());
            device.tricks.insert(4 + 2 * index, whole.clone());
            let mut computer = with_copy(device);
            if index != 0 {
                computer.wait(1_000);
                computer.try_keyboard(&[5]);
            }
            match reason {
                Some(reason) => check_open(computer, reason),
                None => assert!(computer.time_until_looked() < 3_000),
            }
        }
    }
}

/// Lets a device with several long configurations go at each step, and another one come there.
#[test]
fn a_device_can_go_at_each_configuration() {
    let phone = || {
        let mut phone = with_more(Device::keyboard(), 4);
        for more in &mut phone.more {
            let mut long = Device::printer();
            long.stretch(9_000);
            more.clone_from(&long.configuration);
        }
        phone
    };
    let start = || {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            world.paper.plug(&[7], Some(stick(7)));
            world.paper.plug(&[8], Some(Device::keyboard()));
        });
        computer.wait(700);
        computer
    };
    // How long it takes until the driver asks for the first configuration.
    let mut computer = start();
    computer.plug(&[5], phone());
    let before = computer.world.get().now;
    while asked(&computer).is_empty() {
        computer.wait(1);
    }
    let first = computer.world.get().now - before;
    let hangs = (5..=12).map(|request| (request, Trick::Never));
    for trick in hangs.map(Some).chain([None]) {
        // If it hangs, it goes before the driver gives the request up, and around that moment.
        let mut times: Vec<u64> = (0..60).map(|step| first - 1_500 + 100 * step).collect();
        if trick.is_some() {
            times.truncate(10);
            times.extend((0..30).map(|step| first + 998_000 + 500 * step));
        }
        for time in times {
            let mut computer = start();
            let mut device = phone();
            device.tricks.extend(trick.clone());
            computer.plug(&[5], device);
            computer.world.get().after(time, move |world| {
                assert!(world.paper.plug(&[5], None).is_some());
                world.paper.plug(&[5], Some(phone()));
            });
            computer.wait(1_900);
            assert_eq!(computer.end, None);
            computer.try_keyboard(&[8]);
            computer.try_keyboard(&[5]);
            assert_eq!(computer.models(), [7]);
            assert!(computer.time_until_looked() < 5_000);
        }
    }
}

/// All devices share the RAM for a configuration. A device that was given up can still write into it,
/// so the next one waits. The keyboards and sticks that work do not.
#[test]
fn a_late_configuration_harms_nobody() {
    for stop in [None, Some(CommandTrick::Code(5)), Some(CommandTrick::Hangs)] {
        for request in [4, 6, 8] {
            let mut computer = Computer::with_disks(Build::default(), |world| {
                world.paper.plug(&[7], Some(stick(7)));
                world.paper.plug(&[8], Some(Device::keyboard()));
            });
            computer.wait(700);
            let tricks = stop.map(|trick| (STOP_ENDPOINT, 0, trick));
            computer.world.get().paper.command_tricks = tricks.into_iter().collect();
            let mut slow = with_more(Device::keyboard(), 2);
            slow.tricks.insert(request, Trick::Never);
            computer.plug(&[5], slow);
            // They all wait for the first one.
            let mut camera = with_more(Device::keyboard(), 2);
            camera.speed = Speed::Full;
            for more in &mut camera.more {
                let mut long = Device::printer();
                long.stretch(16_384);
                more.clone_from(&long.configuration);
            }
            computer.plug(&[6], camera);
            for _ in 0..12 {
                computer.try_keyboard(&[8]);
                computer.try_at(Service::Disks, &[7], 7);
            }
            computer.wait(4_000);
            computer.try_keyboard(&[5]);
            computer.try_keyboard(&[6]);
            assert_eq!(computer.end, None);
        }
    }
}

/// A configuration with any pieces, and perhaps with another length than it has.
fn configuration() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        3 => Just(VENDOR.to_vec()),
        1 => Just(STORAGE.to_vec()),
        1 => (0..=255_u8, any::<u8>(), 0..300_usize).prop_map(|(length, kind, size)| {
            let mut piece = vec![0; size.max(2)];
            piece[..2].copy_from_slice(&[length, kind]);
            piece
        }),
        1 => (1..90_usize).prop_map(|count| [&[200, 0x24][..], &[0; 198]].concat().repeat(count)),
    ];
    let total = prop_oneof![4 => Just(None), 1 => any::<u16>().prop_map(Some)];
    (vec(piece, 0..5), total).prop_map(|(pieces, total)| {
        let mut bytes = [&[9, 2, 0, 0, 1, 2, 0, 0, 0][..], &pieces.concat()].concat();
        let total = total.unwrap_or(bytes.len().min(0xffff) as u16);
        bytes[2..4].copy_from_slice(&total.to_le_bytes());
        bytes
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever the further configurations hold, the keyboard works, and `World::check_looked` sees
    /// whether the driver has missed storage.
    #[test]
    fn further_configurations_can_hold_anything(
        more in vec(configuration(), 0..9),
        count in prop_oneof![4 => Just(None), 1 => any::<u8>().prop_map(Some)],
        lies in vec((5..21_usize, vec(any::<u8>(), 0..40)), 0..2),
    ) {
        let mut device = Device::keyboard();
        device.description[17] = count.unwrap_or(more.len() as u8 + 1);
        device.more = more;
        // Nobody can know of more configurations than the device says.
        device.more.truncate(usize::from(device.description[17].max(1)) - 1);
        for (request, lie) in lies {
            // The answers behind the last configuration belong to other requests.
            if request < 3 + 2 * usize::from(device.description[17].clamp(1, 8)) {
                device.tricks.insert(request, Trick::Lie(lie));
            }
        }
        let mut computer = with_copy(device);
        computer.wait(3_000);
        computer.try_keyboard(&[5]);
        computer.wait(15_000);
        prop_assert_eq!(computer.end, None);
        prop_assert_eq!(computer.models(), [7]);
        let has_looked = !computer.looked().is_empty();
        let log = computer.log();
        let has_reason = log.iter().any(|line| line.starts_with(DOUBT));
        prop_assert_ne!(has_looked, has_reason, "{:?}", log);
    }
}
