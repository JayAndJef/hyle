//! Each request: its answer, its errors, and the order in which they count.

use pci::{Mistake, Settings};
use runtime::stand_in::StandIn;

use super::machine::{Bar, Function, MASTER, MEMORY, PORTS};
use super::*;

/// The highest number that a program can have.
const LAST_PROGRAM: u64 = (1 << 48) - 1;

#[test]
fn everybody_can_ask_for_the_version() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    for program in [INIT, 7, LAST_PROGRAM] {
        assert_eq!(world.ask(program, DESCRIBE, []), success([12, 2]));
    }
}

#[test]
fn unknown_operations() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    // There is no `buffer`. The numbers up to 15 are kept for later, and 21 is the last one.
    let others = [0xb_0000, 0xd_0010, 0x10, 0xffff, 1 << 32 | 0xc_0010];
    let labels = (1..16).chain(22..40).map(|number| 0xc_0000 + number);
    for label in labels.chain([0xc_ffff]).chain(others) {
        for program in [INIT, 7] {
            // This counts before wrong arguments.
            let answer = world.ask(program, label, [1 << 40, 9, 9, 9]);
            assert_eq!(answer, failure(UNKNOWN_OPERATION), "{label:#x}");
        }
    }
}

#[test]
fn words_that_are_not_used() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    // The first number is how many words the operation uses.
    let operations = [
        (0, DESCRIBE),
        (1, NEXT_DEVICE),
        (2, AREA),
        (2, HAND_OVER),
        (1, TAKE_BACK),
        (2, READ_SETTING),
        (2, SWITCH_ON),
    ];
    for (used, label) in operations {
        for unused in used..4 {
            // The words that are used are wrong too, and so is the caller.
            let mut words = [u64::MAX; 4];
            words[used..].fill(0);
            words[unused] = 1;
            for program in [INIT, 7, 8] {
                assert_eq!(world.ask(program, label, words), wrong(0), "{label:#x}");
            }
        }
    }
}

#[test]
fn badges_that_nobody_has() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    for badge in [0, 1 << 48 | 1, 1 << 62 | 1] {
        for label in [DESCRIBE, NEXT_DEVICE, 0xc_ffff] {
            let answer = world.ask(badge, label, [0, 0, 0, 1]);
            assert_eq!(answer, failure(NOT_ALLOWED), "{badge:#x}");
        }
    }
}

#[test]
fn only_init_decides_who_gets_a_device() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    // Program 7 has a device, and program 8 has none.
    for program in [2, 7, 8, LAST_PROGRAM] {
        let ask = |label, words: [u64; 2]| world.ask(program, label, words);
        for (label, second) in [(NEXT_DEVICE, 0), (AREA, 0), (HAND_OVER, 9), (TAKE_BACK, 0)] {
            // For each place: a bridge, a device, and none. No other error comes before.
            for place in [0, 0x18, 0x20] {
                assert_eq!(ask(label, [place, second]), failure(NOT_ALLOWED));
            }
            // Only wrong arguments do.
            assert_eq!(ask(label, [0x1_0000, second]), wrong(1));
        }
        assert_eq!(ask(AREA, [0x18, 6]), wrong(2));
        assert_eq!(ask(HAND_OVER, [0x18, 1]), wrong(2));
    }
    // The device still belongs to program 7.
    assert_eq!(world.ask(7, READ_SETTING, [0, 2]), success([0x1af4]));
}

#[test]
fn only_a_driver_reads_settings_and_switches_on() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    for program in [INIT, 2, 8] {
        let answer = world.ask(program, READ_SETTING, [0, 2]);
        assert_eq!(answer, failure(NOT_ALLOWED));
        assert_eq!(world.ask(program, SWITCH_ON, []), failure(NOT_ALLOWED));
        // Wrong arguments come first.
        assert_eq!(world.ask(program, READ_SETTING, [4_096, 2]), wrong(1));
        assert_eq!(world.ask(program, READ_SETTING, [0, 3]), wrong(2));
        assert_eq!(world.ask(program, READ_SETTING, [1, 2]), wrong(1));
    }
    assert!(world.function(DISK).is_off());
}

#[test]
fn next_device_at_its_limits() {
    let root = StandIn::root();
    // The very last place: bus 255, device 31, function 7.
    let functions = [
        (0, Function::host()),
        (0x08, Function::bridge(255)),
        (0xfff8, card().with_others()),
        (0xffff, card()),
    ];
    let world = World::new(&root, functions);
    let last = success([1, 0xffff, 0x8139_10ec, 0x02_0000]);
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [0xfff9]), last);
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [0xffff]), last);
    for place in [0x1_0000, 1 << 32, u64::MAX] {
        assert_eq!(world.ask(INIT, NEXT_DEVICE, [place]), wrong(1));
    }
}

#[test]
fn the_class_has_all_three_bytes() {
    let root = StandIn::root();
    let odd = Function::new(0xfffe, 0xffff, 0xfe_dcba);
    let world = World::new(&root, [(0x40, odd)]);
    let answer = world.ask(INIT, NEXT_DEVICE, [0]);
    assert_eq!(answer, success([1, 0x40, 0xffff_fffe, 0xfe_dcba]));
}

#[test]
fn sizes_of_areas() {
    let root = StandIn::root();
    let one = Function::new(1, 1, 0x01_0000)
        .with_bar(0, Bar::Short(0xfebf_fff0, 16))
        .with_bar(1, Bar::Short(0x8000_0000, 1 << 31))
        .with_bar(2, Bar::Ports(0xc000, 32))
        .with_bar(3, Bar::Short(0, 1 << 20))
        .with_bar(5, Bar::Short(0xfe00_0000, 4_096));
    let two = Function::new(1, 1, 0x01_0000)
        .with_bar(0, Bar::Long(0x40_0000_0000, 1 << 33))
        .with_bar(2, Bar::Long(0x7f_ffff_f000, 4_096))
        .with_bar(4, Bar::Long(0x1_0000_0000, 1 << 32));
    let three = Function::new(1, 1, 0x01_0000).with_bar(0, Bar::Long(0x40_0000_0000, 1 << 38));
    let world = World::new(&root, [(0x08, one), (0x10, two), (0x18, three)]);
    let expected = [
        (0x08, 0, 0xfebf_fff0, 16),
        (0x08, 1, 0x8000_0000, 1 << 31),
        (0x08, 3, 0, 1 << 20),
        (0x08, 5, 0xfe00_0000, 4_096),
        (0x10, 0, 0x40_0000_0000, 1 << 33),
        (0x10, 2, 0x7f_ffff_f000, 4_096),
        (0x10, 4, 0x1_0000_0000, 1 << 32),
        (0x18, 0, 0x40_0000_0000, 1 << 38),
    ];
    for (place, number, address, size) in expected {
        let answer = world.ask(INIT, AREA, [place, number]);
        assert_eq!(answer, success([address, size]), "{place:#x}, {number}");
    }
    // Ports, no area, and the second halves.
    for (place, number) in [
        (0x08, 2),
        (0x08, 4),
        (0x10, 1),
        (0x10, 3),
        (0x10, 5),
        (0x18, 1),
        (0x18, 2),
    ] {
        let (label, [_, size, ..]) = world.ask(INIT, AREA, [place, number]);
        assert_eq!((label, size), (0, 0), "{place:#x}, {number}");
    }
}

#[test]
fn asking_for_an_area_leaves_the_device_as_it_was() {
    let root = StandIn::root();
    for command in [0, MEMORY, PORTS | MEMORY, PORTS | MEMORY | MASTER, 0x0547] {
        let device = disk()
            .with_bar(0, Bar::Ports(0xc000, 128))
            .with_command(command);
        let before = device.all();
        let world = World::new(&root, [(DISK, device)]);
        for number in 0..6 {
            assert_eq!(world.ask(INIT, AREA, [0x18, number]).0, 0);
            assert_eq!(world.function(DISK).all(), before, "{command:#x}, {number}");
        }
    }
}

#[test]
fn the_last_area_claims_to_have_64_bits() {
    let root = StandIn::root();
    let mut device = disk();
    // There is no place for the second half.
    device.set(0x24, &0xfe00_0004_u32.to_le_bytes());
    let before = device.all();
    let world = World::new(&root, [(DISK, device)]);
    assert_eq!(world.ask(INIT, AREA, [0x18, 5]).0, 0);
    assert_eq!(world.function(DISK).all(), before);
}

#[test]
fn errors_of_area() {
    let root = StandIn::root();
    let functions = [
        (0, Function::host()),
        (0x08, Function::bridge(1)),
        (0x18, disk()),
    ];
    let world = World::new(&root, functions);
    let area = |place, number| world.ask(INIT, AREA, [place, number]);
    assert_eq!(area(0x1_0000, 6), wrong(1));
    assert_eq!(area(0xffff, 6), wrong(2));
    assert_eq!(area(0x18, u64::MAX), wrong(2));
    assert_eq!(area(0x18, 256), wrong(2));
    assert_eq!(area(0x18, 1 << 32), wrong(2));
    assert_eq!(area(0xffff, 5), failure(NOT_FOUND));
    // Not even another function of the same device.
    assert_eq!(area(0x19, 0), failure(NOT_FOUND));
    assert_eq!(area(0, 0), failure(NOT_ALLOWED));
    assert_eq!(area(0x08, 0), failure(NOT_ALLOWED));
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(area(0x18, 1), failure(ALREADY_EXISTS));
    assert_eq!(world.machine().writes, 0);
    assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    assert_eq!(area(0x18, 1), success([0xfebd_1000, 4_096]));
}

#[test]
fn errors_of_hand_over() {
    let root = StandIn::root();
    let functions = [
        (0, Function::host()),
        (0x08, Function::bridge(1)),
        (0x18, disk()),
        (0x20, card()),
    ];
    let world = World::new(&root, functions);
    let hand_over = |place, program| world.ask(INIT, HAND_OVER, [place, program]);
    assert_eq!(hand_over(0x1_0000, 0), wrong(1));
    for program in [0, 1, 1 << 48, u64::MAX] {
        // This counts before the place that does not exist, and before the bridge.
        assert_eq!(hand_over(0x28, program), wrong(2));
        assert_eq!(hand_over(0, program), wrong(2));
    }
    assert_eq!(hand_over(0x28, 7), failure(NOT_FOUND));
    assert_eq!(hand_over(0, 7), failure(NOT_ALLOWED));
    assert_eq!(hand_over(0x08, 7), failure(NOT_ALLOWED));
    assert_eq!(hand_over(0x18, 7), success([]));
    // The same again, to another program, and another device for the same program.
    assert_eq!(hand_over(0x18, 7), failure(ALREADY_EXISTS));
    assert_eq!(hand_over(0x18, 8), failure(ALREADY_EXISTS));
    assert_eq!(hand_over(0x20, 7), failure(ALREADY_EXISTS));
    // Those before still come before.
    assert_eq!(hand_over(0x28, 7), failure(NOT_FOUND));
    assert_eq!(hand_over(0x08, 7), failure(NOT_ALLOWED));
    assert_eq!(hand_over(0x20, LAST_PROGRAM), success([]));
    let answer = world.ask(LAST_PROGRAM, READ_SETTING, [0, 2]);
    assert_eq!(answer, success([0x10ec]));
}

#[test]
fn at_most_32_devices_are_handed_over() {
    let root = StandIn::root();
    // 16 devices with two functions, one more, and a bridge.
    let mut functions = vec![(0xf8, card()), (0xf0, Function::bridge(9))];
    for device in 0..16 {
        functions.push((device * 8, card().with_others()));
        functions.push((device * 8 + 1, card()));
    }
    let world = World::new(&root, functions);
    let hand_over = |place, program| world.ask(INIT, HAND_OVER, [place, program]);
    for number in 0..32 {
        let place = number / 2 * 8 + number % 2;
        assert_eq!(hand_over(place, 100 + number), success([]));
        assert_eq!(world.ask(100 + number, SWITCH_ON, []), success([]));
    }
    assert_eq!(hand_over(0xf8, 7), failure(LIMIT_REACHED));
    // The errors before it.
    assert_eq!(hand_over(0xf8, 100), failure(ALREADY_EXISTS));
    assert_eq!(hand_over(0, 7), failure(ALREADY_EXISTS));
    assert_eq!(hand_over(0xf0, 7), failure(NOT_ALLOWED));
    assert_eq!(hand_over(0xe8, 7), failure(NOT_FOUND));
    // One place is free again.
    assert_eq!(world.ask(INIT, TAKE_BACK, [9]), success([]));
    assert_eq!(hand_over(0xf8, 7), success([]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert_eq!(hand_over(9, 8), failure(LIMIT_REACHED));
}

#[test]
fn errors_of_take_back() {
    let root = StandIn::root();
    let functions = [
        (0, Function::host()),
        (0x08, Function::bridge(1)),
        (0x18, disk()),
    ];
    let world = World::new(&root, functions);
    let take_back = |place| world.ask(INIT, TAKE_BACK, [place]);
    assert_eq!(take_back(0x1_0000), wrong(1));
    assert_eq!(take_back(u64::MAX), wrong(1));
    assert_eq!(take_back(0x10), failure(NOT_FOUND));
    assert_eq!(take_back(0), failure(NOT_ALLOWED));
    assert_eq!(take_back(0x08), failure(NOT_ALLOWED));
    assert_eq!(world.machine().writes, 0);
    // It works as often as somebody asks.
    assert_eq!(take_back(0x18), success([]));
    assert_eq!(take_back(0x18), success([]));
}

#[test]
fn read_setting_with_every_width() {
    let root = StandIn::root();
    let mut device = disk();
    device.set(0x40, &[0x10, 0, 0x12, 0x34, 0x56, 0x78]);
    device.set(4_092, &[0xfc, 0xfd, 0xfe, 0xff]);
    let bytes = device.all();
    let world = World::new(&root, [(0x08, card()), (DISK, device)]);
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    // The command has changed since, and all else is as before.
    let expected = |first: usize, count: usize| {
        let bytes = bytes[first..first + count].iter().rev();
        bytes.fold(0, |value, byte| value << 8 | u64::from(*byte))
    };
    for (first, count) in [
        (0, 1),
        (0, 2),
        (0, 4),
        (1, 1),
        (2, 2),
        (0x42, 1),
        (0x42, 2),
        (0x43, 1),
        (0x44, 4),
        (0x2c, 4),
        (4_095, 1),
        (4_094, 2),
        (4_092, 4),
    ] {
        let words = [first, count].map(|number| u64::try_from(number).unwrap());
        let answer = world.ask(7, READ_SETTING, words);
        assert_eq!(answer, success([expected(first, count)]), "{first:#x}");
        // The bytes are registers, so the server must read them in the same way.
        let read = (
            DISK,
            u32::try_from(first).unwrap(),
            u16::try_from(count).unwrap(),
        );
        assert_eq!(world.machine().last_read, Some(read));
        assert_eq!(world.machine().writes, 0);
    }
}

#[test]
fn errors_of_read_setting() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    let read = |first, count| world.ask(7, READ_SETTING, [first, count]);
    // The first byte is too high. That counts before everything else.
    for first in [4_096, 4_097, 0x1_0000, 1 << 32, u64::MAX] {
        for count in [0, 1, 4, 8] {
            assert_eq!(read(first, count), wrong(1));
        }
    }
    for count in [0, 3, 5, 8, 256, 0x1_0001, u64::MAX] {
        assert_eq!(read(1, count), wrong(2));
    }
    for (first, count) in [(1, 2), (1, 4), (2, 4), (4_095, 2), (4_094, 4), (4_093, 4)] {
        assert_eq!(read(first, count), wrong(1));
    }
}

#[test]
fn a_computer_without_the_area() {
    let root = StandIn::root();
    let machine = Shared(Rc::new(RefCell::new(Machine::default())));
    let calls = Root::with_calls(root.client(SERVER));
    let server = PciServer::new(calls, root.notification(), machine.clone(), None, drop);
    let world = World {
        root: &root,
        server: StandIn::with_replies(server.unwrap()),
        machine,
    };
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [0]), success([0]));
    assert_eq!(world.ask(INIT, AREA, [0, 0]), failure(NOT_FOUND));
    assert_eq!(world.ask(INIT, HAND_OVER, [0, 7]), failure(NOT_FOUND));
    assert_eq!(world.ask(INIT, TAKE_BACK, [0]), failure(NOT_FOUND));
}

#[test]
fn the_setting_for_the_area() {
    let read = |word: &'static str| {
        let mut mistakes = Vec::new();
        let settings = Settings::read([word], |mistake| mistakes.push(mistake));
        let area = settings.area.map(|area| {
            let address = area.address.get();
            (address, area.first_bus, area.bus_count)
        });
        (area, mistakes)
    };
    let right = [
        ("area=2952790016,0,256", (2_952_790_016, 0, 256)),
        ("area=2952790016,255,1", (2_952_790_016, 255, 1)),
        ("area=1099511627776,16,64", (1 << 40, 16, 64)),
    ];
    for (word, area) in right {
        assert_eq!(read(word), (Some(area), vec![]), "{word}");
    }
    let wrong = [
        "area=",
        "area=2952790016",
        "area=2952790016,0",
        "area=2952790016,0,256,1",
        "area=2952790016,0,",
        "area=2952790016,0,0",
        "area=2952790016,0,257",
        "area=2952790016,256,1",
        "area=0xb0000000,0,256",
        "area=2952790016 0 256",
        "area=-1,0,256",
        "area=99999999999999999999999999,0,256",
        "area=no",
    ];
    for word in wrong {
        assert_eq!(read(word), (None, vec![Mistake::WrongValue(word)]));
    }
    assert_eq!(read("bus=3"), (None, vec![Mistake::Unknown("bus=3")]));
    let none = Settings::read([], |mistake| panic!("{mistake:?}"));
    assert_eq!(none.area, None);
}
