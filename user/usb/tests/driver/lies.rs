//! Devices, registers and events with random contents. Whatever they hold, the driver must not
//! panic, and must come to rest. If only a device lies, all others must go on.

use proptest::collection::vec;
use proptest::prelude::*;
use usb::{End, Settings, Signals};

use crate::bus::{Device, Speed, Trick, configure};
use crate::paper::Build;
use crate::world::{Computer, SETTINGS, try_start};

/// Plugs this device in, waits until the driver has decided, and checks that another keyboard
/// works all the time.
fn try_device(device: Device, way: &[u8]) -> Vec<String> {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[8], Device::keyboard());
    if way.len() > 1 {
        computer.plug(&[5], Device::hub(Speed::High, 4));
    }
    computer.wait(1_000);
    computer.log();
    computer.plug(way, device);
    for _ in 0..10 {
        computer.try_keyboard(&[8]);
        computer.wait(100);
    }
    computer.wait(20_000);
    computer.keys();
    computer.try_keyboard(&[8]);
    assert_eq!(computer.end, None);
    let log = computer.log();
    assert_eq!(log.len(), 1, "{log:?}");
    computer.pull(way);
    computer.wait(500);
    assert_eq!(computer.world.get().paper.count_slots(), way.len());
    log
}

/// Bytes that look a little like descriptions.
fn pieces() -> impl Strategy<Value = Vec<u8>> {
    let length = prop_oneof![Just(9_u8), Just(7), 0..12_u8, any::<u8>()];
    let kind = prop_oneof![Just(4_u8), Just(5), Just(2), any::<u8>()];
    let rest = vec(prop_oneof![0..10_u8, Just(0x81_u8), any::<u8>()], 0..9);
    let piece = (length, kind, rest).prop_map(|(length, kind, rest)| {
        let mut piece = vec![length, kind];
        piece.extend(rest);
        piece
    });
    vec(piece, 0..12).prop_map(|pieces| pieces.concat())
}

fn speed() -> impl Strategy<Value = Speed> {
    prop_oneof![Just(Speed::Low), Just(Speed::Full), Just(Speed::High)]
}

/// A keyboard with this speed.
fn keyboard(speed: Speed) -> Device {
    let packet = if speed == Speed::High { 64 } else { 8 };
    Device::keyboard_with(speed, packet, 8, 4)
}

#[test]
fn strange_descriptions() {
    let interface: &[u8] = &[9, 4, 3, 0, 1, 3, 1, 1, 0];
    let endpoint: &[u8] = &[7, 5, 0x81, 3, 8, 0, 10];
    let works = |pieces: &[&[u8]], number: u8| {
        let mut device = Device::keyboard();
        device.interface = Some(number);
        device.configuration = configure(pieces);
        let log = try_device(device, &[5, 2]);
        log[0].contains("a keyboard")
    };
    assert!(works(&[interface, endpoint], 3));
    // The keyboard is the second part, and the first endpoint goes the other way.
    let other: &[u8] = &[9, 4, 0, 0, 1, 3, 0, 0, 0];
    let out: &[u8] = &[7, 5, 0x01, 3, 8, 0, 10];
    assert!(works(
        &[other, &[7, 5, 0x82, 3, 8, 0, 10], interface, out, endpoint],
        3
    ));
    // A long one, with the keyboard at the start and at the end. Behind 16,384 bytes, the driver does
    // not look.
    let long = vec![200, 0x24]
        .into_iter()
        .chain([0; 198])
        .collect::<Vec<u8>>();
    for (count, is_read) in [(6, true), (81, true), (82, false)] {
        let filling = vec![&long[..]; count];
        let keyboard = [interface, endpoint];
        assert!(works(&[&keyboard[..], &filling[..]].concat(), 3));
        assert_eq!(works(&[&filling[..], &keyboard[..]].concat(), 3), is_read);
    }
    // Lengths that lie.
    assert!(!works(&[&[0, 0], interface, endpoint], 3));
    assert!(!works(&[&[1, 4], interface, endpoint], 3));
    assert!(!works(&[interface, &[255, 5, 0x81, 3, 8, 0, 10]], 3));
    assert!(!works(&[interface], 3));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 192, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn a_device_can_describe_anything(
        speed in speed(),
        pieces in pieces(),
        size in prop_oneof![Just(None), any::<u16>().prop_map(Some)],
        class in prop_oneof![Just(0_u8), Just(9), any::<u8>()],
        is_behind in any::<bool>(),
    ) {
        let mut device = keyboard(speed);
        device.configuration = configure(&[&pieces]);
        if let Some(size) = size {
            device.configuration[2..4].copy_from_slice(&size.to_le_bytes());
        }
        device.description[4] = class;
        // Whatever the driver takes for a keyboard has other endpoints than this one. So it
        // never sends a report, and only refuses.
        device.always = None;
        device.is_vague = true;
        try_device(device, if is_behind { &[5, 1] } else { &[5] });
    }

    #[test]
    fn a_device_can_answer_anything(
        speed in speed(),
        answers in vec(prop_oneof![Just(None), vec(any::<u8>(), 0..80).prop_map(Some)], 24),
        start in prop_oneof![Just(vec![]), Just(vec![18, 1]), Just(vec![9, 2]), Just(vec![9, 0x29, 4])],
    ) {
        let mut device = if speed == Speed::Low { keyboard(speed) } else { Device::hub(speed, 4) };
        device.is_vague = true;
        for (number, answer) in answers.into_iter().enumerate() {
            if let Some(answer) = answer {
                let lie = [&start[..], &answer].concat();
                device.tricks.insert(number, Trick::Lie(lie));
            }
        }
        let mut computer = Computer::new(Build::default());
        computer.plug(&[8], Device::keyboard());
        computer.wait(500);
        computer.world.get().paper.has_lying_hub = true;
        computer.plug(&[5], device);
        computer.wait(3_000);
        computer.plug(&[6], Device::keyboard());
        computer.wait(20_000);
        prop_assert_eq!(computer.end, None);
        computer.try_keyboard(&[8]);
        computer.try_keyboard(&[6]);
    }

    #[test]
    fn registers_can_show_anything(
        values in vec(prop_oneof![any::<u32>(), 0..32_u32, Just(0x0120_0020), Just(0x0800_0820), Just(u32::MAX)], 0..80),
        reset in any::<bool>(),
        has_table in any::<bool>(),
    ) {
        let settings = Settings { reset, ..SETTINGS };
        let build = Build { has_table, ..Build::default() };
        let (_, result) = try_start(build, settings, |world| {
            world.paper.junk = Some(values.into());
        });
        // By chance, they can look like a reset that has worked.
        prop_assert!(reset || !matches!(result, Err(End::Done)));
    }

    #[test]
    fn settings_can_hold_anything(
        changes in vec((prop_oneof![0..0x40_usize, 0x50..0xa0_usize], any::<u8>()), 1..20),
    ) {
        let (world, _) = try_start(Build::default(), SETTINGS, |world| {
            for (place, value) in changes {
                world.paper.settings[place] = value;
            }
            // Only the settings count here. No register answers.
            world.paper.junk = Some([].into());
        });
        prop_assert!(world.get().log.len() <= 1);
    }

    #[test]
    fn events_can_hold_anything(
        steps in vec(
            (
                // Mostly the places of real jobs.
                (0..26_u64, prop_oneof![Just(3_584_u64), Just(2_048), Just(2_304)], 0..32_u64),
                prop_oneof![4 => Just(1_u8), 1 => Just(6), 1 => Just(13), 1 => Just(19), 1 => Just(24), 2 => any::<u8>()],
                prop_oneof![4 => 0..20_u32, 1 => any::<u32>()],
                prop_oneof![6 => Just(32_u32), 6 => Just(33), 3 => Just(34), 1 => 0..64_u32],
                (prop_oneof![Just(1_u32), Just(3), 0..32_u32], prop_oneof![4 => 0..6_u32, 1 => 0..256_u32]),
                prop_oneof![Just(vec![18_u8, 1, 0, 2, 0, 0, 0, 8]), Just(vec![9, 2, 34, 0, 1, 1, 0, 0, 0, 9, 4, 0, 0, 1, 3, 1, 1, 0, 7, 5, 0x81, 3, 8, 0, 10]), vec(any::<u8>(), 0..40)],
                prop_oneof![Just(0_u64), 0..200_u64],
            ),
            1..150,
        ),
        ports in vec(prop_oneof![3 => Just(0x0022_0e03_u32), 1 => Just(0x0002_02e1), 1 => 0..0x7fff_ffff_u32], 0..60),
    ) {
        let mut computer = Computer::new(Build::default());
        computer.plug(&[5], Device::hub(Speed::High, 4));
        computer.plug(&[5, 1], Device::keyboard());
        computer.plug(&[6], Device::keyboard());
        computer.wait(700);
        computer.world.get().paper.haunt(ports);
        for ((frame, start, entry), code, left, kind, (index, slot), answer, time) in steps {
            let base = 0x1000_0000_u64;
            let pointer = match kind {
                34 => (slot + 4) << 24,
                _ => (base + 4_096 * frame + start + 16 * entry) as u32,
            };
            let world = computer.world.get();
            // The ring for events belongs to the controller.
            let page = base + 4_096 * frame.max(3);
            world.paper.scribble(page + 2_560, &answer);
            world.paper.scribble(page + 3_584, &answer);
            drop(world);
            let event = [pointer, 0, u32::from(code) << 24 | left & 0xff_ffff, kind << 10 | index << 16 | slot << 24];
            computer.world.get().paper.post(event);
            computer.handle(Signals { interrupt: true, ..Signals::default() });
            if computer.end.is_some() {
                break;
            }
            computer.wait(time);
        }
        prop_assert!(matches!(computer.end, None | Some(End::Broken)));
    }
}
