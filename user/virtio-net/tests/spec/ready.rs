//! Getting the card ready: features, queues, the largest packet, and where the registers are.

use virtio_net::End;

use crate::card::{
    ACCESS_PLATFORM, COMMON_CAPABILITY, Layout, MAC, MTU, NOTIFY_CAPABILITY, OTHERS,
    OWN_CAPABILITY, RECEIVE, SEND, STATUS, STATUS_CAPABILITY, TABLE_CAPABILITY, VERSION_1,
    put_structure,
};
use crate::net::{ARRIVED, EXCHANGE, Known};
use crate::world::{MS, Program, SECOND, Shared, packet};

const ALL: u64 = VERSION_1 | MAC | STATUS;

fn known(world: &Shared) -> Known {
    world.net().known.expect("`net` has no card")
}

#[test]
fn everything_in_the_right_order() {
    let world = Shared::new();
    let mut program = Program::new(&world).unwrap();
    {
        let world = world.get();
        assert_eq!((world.card.resets, world.card.times_ready), (1, 1));
        assert_eq!((world.switched_on, world.attempts.len()), (1, 0));
        assert_ne!(world.messages, 0);
    }
    program.settle().unwrap();
    let expected = Known {
        number: 0x5254_0012_3456,
        has_cable: true,
        largest: 1_514,
    };
    assert_eq!(known(&world), expected);
    assert_eq!(world.net().labels()[0], ARRIVED);
    assert_eq!(world.get().attempts.len(), 1);
    assert_eq!(world.card().held(RECEIVE), 64);
    program.check_traffic(1);
}

#[test]
fn the_example_of_the_page() {
    let world = Shared::new();
    world.net().send(&packet(300, 1));
    let mut program = Program::start(&world).unwrap();
    {
        let net = world.net();
        assert_eq!(net.asked[0].words, [0x5254_0012_3456, 1, 1_514, 0]);
        assert_eq!(
            (net.asked[1].label, net.asked[1].words),
            (EXCHANGE, [0, 64, 0, 0])
        );
    }
    assert_eq!(world.card().sent, [packet(300, 1)]);
    let before = world.net().asked.len();
    program.arrive(&packet(342, 2));
    let net = world.net();
    assert_eq!(net.asked.len(), before + 1);
    assert_eq!(net.asked[before].words, [1, 64, 0, 0]);
    assert_eq!(net.got, [packet(342, 2)]);
}

#[test]
fn it_takes_exactly_these_features() {
    for others in [0, OTHERS] {
        for optional in [0, STATUS, ACCESS_PLATFORM, STATUS | ACCESS_PLATFORM] {
            let offers = VERSION_1 | MAC | optional;
            let world = Shared::new();
            world.card().offers = offers | others;
            Program::start(&world).unwrap().check_traffic(3);
            assert_eq!(world.card().accepted, offers);
        }
    }
}

#[test]
fn a_card_without_these_features_cannot_be_used() {
    for missing in [VERSION_1, MAC, VERSION_1 | MAC] {
        let world = Shared::new();
        world.card().offers = (ALL | ACCESS_PLATFORM | MTU | OTHERS) & !missing;
        assert_eq!(Program::new(&world).err(), Some(End::Unusable));
        assert!(world.card().is_reset());
    }
}

#[test]
fn a_card_that_goes_around_the_iommu() {
    for (is_limited, extra, is_right) in [
        (true, 0, false),
        (true, ACCESS_PLATFORM, true),
        (false, 0, true),
        (false, ACCESS_PLATFORM, true),
    ] {
        let world = Shared::new();
        world.get().is_limited = is_limited;
        world.get().root.server().limit_devices(is_limited);
        world.card().offers = ALL | extra;
        let program = Program::start(&world);
        if is_right {
            program.unwrap().check_traffic(4);
            assert_eq!(world.card().accepted, ALL | extra);
        } else {
            assert_eq!(program.err(), Some(End::Unusable));
            assert!(world.card().is_reset());
        }
    }
}

#[test]
fn a_card_that_refuses_the_features() {
    let world = Shared::new();
    world.card().refuses_features = true;
    assert_eq!(Program::new(&world).err(), Some(End::Unusable));
    assert!(!world.card().is_live());
}

/// Every size that can matter, with what `net` must hear. `None` if the card cannot be used.
#[test]
fn the_largest_packet() {
    let cases = [
        (0, None),
        (68, None),
        (575, None),
        (576, Some((true, 590))),
        (577, Some((true, 591))),
        (1_280, Some((true, 1_294))),
        (1_499, Some((true, 1_513))),
        (1_500, Some((true, 1_514))),
        (1_501, Some((false, 1_514))),
        (9_000, Some((false, 1_514))),
        (65_535, Some((false, 1_514))),
    ];
    for (mtu, expected) in cases {
        let world = Shared::new();
        world.card().offers = ALL | MTU;
        world.card().mtu = mtu;
        let program = Program::start(&world);
        let Some((is_taken, largest)) = expected else {
            assert_eq!(program.err(), Some(End::Unusable), "{mtu}");
            assert!(world.card().is_reset());
            continue;
        };
        let mut program = program.unwrap();
        assert_eq!(world.card().accepted & MTU != 0, is_taken, "{mtu}");
        assert_eq!(known(&world).largest, largest, "{mtu}");
        let largest = usize::try_from(largest).unwrap();
        world.net().send(&packet(largest, 1));
        world.net().send(&packet(14, 3));
        program.settle().unwrap();
        assert_eq!(
            world.card().sent,
            [packet(largest, 1), packet(14, 3)],
            "{mtu}"
        );
    }
}

/// Section 5.1.4.2: whoever takes the feature must not send anything larger, also if `net` has a
/// mistake.
#[test]
fn a_packet_that_is_larger_than_the_card_allows() {
    for (mtu, length) in [(576, 591), (576, 1_514), (1_499, 1_514)] {
        let world = Shared::new();
        world.card().offers = ALL | MTU;
        world.card().mtu = mtu;
        let mut program = Program::start(&world).unwrap();
        world.net().send(&packet(length, 2));
        world.net().send(&packet(14, 3));
        // The card panics if it gets the first one.
        program.settle().unwrap();
        assert_eq!(world.card().sent, [packet(14, 3)], "{mtu}");
    }
}

#[test]
fn without_the_feature_the_size_means_nothing() {
    let world = Shared::new();
    world.card().mtu = 100;
    Program::start(&world).unwrap();
    assert_eq!(known(&world).largest, 1_514);
}

#[test]
fn queues_of_every_size() {
    let sizes = [1, 2, 4, 8, 16, 32, 64, 128, 256, 1_024, 32_768];
    for (index, size) in sizes.into_iter().enumerate() {
        let other = sizes[sizes.len() - 1 - index];
        let world = Shared::new();
        world.card().sizes = [size, other];
        let mut program = Program::start(&world).unwrap();
        // The card checks what the driver writes.
        assert_eq!(world.card().held(RECEIVE), usize::from(size.min(64)));
        assert_eq!(world.card().size(SEND), usize::from(other.min(64)));
        for seed in 0..5 {
            program.check_traffic(seed);
        }
    }
}

#[test]
fn a_card_that_lacks_a_queue() {
    for sizes in [[0, 256], [256, 0], [0, 0]] {
        let world = Shared::new();
        world.card().sizes = sizes;
        assert_eq!(Program::new(&world).err(), Some(End::Unusable), "{sizes:?}");
        assert!(!world.card().is_live());
    }
}

/// Section 4.1.4.3.1 allows only powers of 2.
#[test]
fn a_size_that_no_queue_can_have() {
    for size in [3, 48, 63, 65, 100, 65_535] {
        for queue in [RECEIVE, SEND] {
            let world = Shared::new();
            world.card().sizes[queue] = size;
            // The card panics if the driver writes something that is wrong.
            let end = Program::new(&world).err();
            assert!(matches!(end, None | Some(End::Broken | End::Unusable)));
        }
    }
}

#[test]
fn a_card_that_takes_no_number_of_a_message() {
    let world = Shared::new();
    world.card().refuses_vectors = true;
    assert!(Program::new(&world).is_err());
    assert!(!world.card().is_live());
}

#[test]
fn numbers_that_no_card_can_have() {
    for number in [
        [0; 6],
        [1, 0, 0, 0, 0, 1],
        [0xff; 6],
        [0x53, 0x54, 0, 1, 2, 3],
    ] {
        let world = Shared::new();
        world.card().number = number;
        // The page does not say which code this gives, but `net` must not see such a number.
        let end = Program::start(&world).err();
        assert!(
            matches!(end, Some(End::Broken | End::Unusable)),
            "{number:x?}: {end:?}"
        );
        assert!(world.net().asked.is_empty());
    }
    for number in [[0, 0, 0, 0, 0, 1], [0xfe, 0xff, 0xff, 0xff, 0xff, 0xff]] {
        let world = Shared::new();
        world.card().number = number;
        Program::start(&world).unwrap();
        assert_eq!(known(&world).number.to_be_bytes()[2..], number);
    }
}

/// The number has 6 bytes, so the driver must look at the generation. Otherwise it can get a
/// part of the old number and a part of the new one.
#[test]
fn a_number_that_changes_while_the_driver_reads_it() {
    let old = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
    let new = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    for reads in 0..14 {
        let world = Shared::new();
        world.card().renumber = Some((reads, new));
        if Program::start(&world).is_ok() {
            let number = &known(&world).number.to_be_bytes()[2..];
            assert!(number == old || number == new, "after {reads}: {number:x?}");
        }
    }
}

#[test]
fn a_card_whose_settings_never_rest() {
    let world = Shared::new();
    world.card().is_restless = true;
    let before = world.get().now;
    // It may use the card or not, but must come to an end.
    if let Err(end) = Program::new(&world) {
        assert!(matches!(end, End::Broken | End::Unusable));
    }
    assert!(world.get().now - before <= 6 * SECOND);
}

#[test]
fn how_long_a_reset_may_take() {
    for (takes, is_right) in [
        (0, true),
        (1, true),
        (300 * MS, true),
        (4_900 * MS, true),
        (5_200 * MS, false),
        (60 * SECOND, false),
    ] {
        let world = Shared::new();
        world.card().reset_takes = Some(takes);
        let before = world.get().now;
        let program = Program::new(&world);
        let time = world.get().now - before;
        assert_eq!(program.err(), (!is_right).then_some(End::Broken), "{takes}");
        assert!(time <= 5_100 * MS, "{time}");
        if is_right {
            assert!(
                time <= takes + 100 * MS,
                "it sleeps for {time} instead of {takes}"
            );
        }
    }
}

#[test]
fn all_registers_in_one_page() {
    let world = Shared::with(Layout::small());
    let mut program = Program::start(&world).unwrap();
    program.check_traffic(5);
    world.card().plug(false);
    program.settle().unwrap();
    assert!(!known(&world).has_cable);
}

/// Changes the settings of the usual card, and tries to use it.
fn with_settings(change: impl Fn(&mut Vec<u8>)) -> Result<Shared, End> {
    let mut layout = Layout::usual();
    change(&mut layout.settings);
    let world = Shared::with(layout);
    let mut program = Program::start(&world)?;
    program.check_traffic(6);
    Ok(world)
}

/// Section 4.1.4.1 says what a driver must ignore, and what it must accept.
#[test]
fn structures_that_the_driver_must_ignore() {
    // Another structure comes first, and names a place that nobody has.
    let first = |kind, area| {
        move |settings: &mut Vec<u8>| {
            settings[0x34] = 0xc0;
            put_structure(settings, 0xc0, [0x98, 16, kind, area], 0x10_0000, 0x1000);
        }
    };
    // Kinds that are reserved, or not needed here.
    for kind in [0, 5, 6, 7, 8, 9, 10, 255] {
        with_settings(first(kind, 4)).unwrap();
    }
    // Areas that are reserved.
    for kind in 1..=4 {
        for area in [6, 7, 255] {
            with_settings(first(kind, area)).unwrap();
        }
    }
    // Another capability that is not of virtio.
    with_settings(|settings| {
        settings[0x34] = 0xc0;
        settings[0xc0..0xc4].copy_from_slice(&[1, 0x98, 3, 0]);
    })
    .unwrap();
    // The lowest two bits of a pointer are reserved.
    with_settings(|settings| settings[0x34] |= 3).unwrap();
}

#[test]
fn a_second_structure_of_the_same_kind_does_not_count() {
    with_settings(|settings| {
        settings[COMMON_CAPABILITY + 1] = 0xc0;
        for (index, kind) in (1..=4).enumerate() {
            let place = 0xc0 + 16 * index;
            let next = if index == 3 { 0 } else { place + 16 };
            let next = u8::try_from(next).unwrap();
            put_structure(settings, place, [next, 16, kind, 4], 0x10_0000, 0x1000);
        }
    })
    .unwrap();
}

#[test]
fn structures_that_are_larger() {
    with_settings(|settings| {
        for place in [NOTIFY_CAPABILITY, OWN_CAPABILITY, COMMON_CAPABILITY] {
            // The length of the capability, and that of the structure.
            settings[place + 12..place + 16].copy_from_slice(&0x10_0000_u32.to_le_bytes());
        }
        settings[COMMON_CAPABILITY + 2] = 24;
        settings[OWN_CAPABILITY + 2] = 18;
    })
    .unwrap();
}

/// Each structure is missing once, or is too short, or lies outside of the areas.
#[test]
fn structures_that_cannot_be_right() {
    let expected = |end: Result<Shared, End>, what: &str| {
        assert_eq!(end.err(), Some(End::Unusable), "{what}");
    };
    for (place, name, least) in [
        (NOTIFY_CAPABILITY, "notify", 22_u32),
        (OWN_CAPABILITY, "own", 6),
        (COMMON_CAPABILITY, "common", 56),
    ] {
        let missing = with_settings(|settings| settings[place + 3] = 0x77);
        expected(missing, &format!("no {name}"));
        let short = with_settings(|settings| {
            settings[place + 12..place + 16].copy_from_slice(&(least - 1).to_le_bytes());
        });
        expected(short, &format!("{name} is too short"));
        let fits = with_settings(|settings| {
            settings[place + 12..place + 16].copy_from_slice(&least.to_le_bytes());
        });
        fits.unwrap();
    }
    expected(
        with_settings(|settings| settings[0x34] = 0),
        "no capability",
    );
    expected(
        with_settings(|settings| settings[6] = 0),
        "no list of capabilities",
    );
    expected(
        with_settings(|settings| settings[TABLE_CAPABILITY] = 5),
        "no table for interrupts",
    );
}

/// Section 2.5.1: a driver reads no field for which its structure is too short.
#[test]
fn fields_that_the_own_structure_does_not_have() {
    for (feature, least) in [(STATUS, 8), (MTU, 12)] {
        for length in 6..=least {
            let mut layout = Layout::usual();
            put_structure(
                &mut layout.settings,
                OWN_CAPABILITY,
                [0x60, 16, 4, 4],
                0x2000,
                length,
            );
            layout.own.length = length;
            let world = Shared::with(layout);
            world.card().offers = VERSION_1 | MAC | feature;
            // The card panics if the driver reads a field that is not there.
            let end = Program::start(&world).err();
            assert!(end.is_none() || end == Some(End::Unusable) && length < least);
        }
    }
}

/// The status of the interrupt is not needed with a table for messages.
#[test]
fn without_the_status_of_the_interrupt() {
    let world = with_settings(|settings| settings[STATUS_CAPABILITY + 3] = 0x77);
    assert!(matches!(world, Ok(_) | Err(End::Unusable)));
}

/// A list that leads back to itself must not hold up the driver.
#[test]
fn a_list_without_an_end() {
    for place in [0x51, 0x71, 0x85, 0x99] {
        for target in [0x50, 0x98, 0xff, 0x03, 0x40] {
            let end = with_settings(|settings| settings[place] = target).err();
            assert!(matches!(end, None | Some(End::Unusable)), "{end:?}");
        }
    }
}

/// Every byte that says where something is, with values that matter. Where the card is then,
/// something else answers. The driver must end, or find a card that it can use.
#[test]
fn wrong_bytes_in_the_settings() {
    let mut places: Vec<usize> = (0..0x40).collect();
    places.extend(COMMON_CAPABILITY..TABLE_CAPABILITY + 12);
    for (index, place) in places.into_iter().enumerate() {
        let right = Layout::usual().settings[place];
        for value in [0, 1, 2, 4, 0x0f, 0x7f, 0x80, 0xff, right ^ 0x10] {
            let mut layout = Layout::usual();
            layout.settings[place] = value;
            let world = Shared::with(layout);
            // An odd number gives junk, and 0 gives zeros.
            let junk = [0, 0x9e37_79b9_7f4a_7c15, 0x2545_f491_4f6c_dd1d];
            world.card().answers_junk = Some(junk[index % 3]);
            let before = world.get().now;
            let _ = Program::new(&world);
            assert!(world.get().now - before <= 6 * SECOND);
        }
    }
}

#[test]
fn registers_for_notifying_that_do_not_exist() {
    for places in [[0xffff, 0], [0, 0xffff], [0x400, 0], [0x3ff, 0x400]] {
        let world = Shared::new();
        world.card().notify_places = places;
        assert!(Program::new(&world).is_err(), "{places:x?}");
        assert!(!world.card().is_live());
    }
    // The last one that fits.
    let world = Shared::new();
    world.card().notify_places = [0x3ff, 0];
    Program::start(&world).unwrap().check_traffic(8);
}
