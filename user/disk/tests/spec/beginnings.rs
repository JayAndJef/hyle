//! Getting the disk ready. The disk on paper checks the order that virtio demands, so many tests
//! here only show that a certain disk works, or fails without harm.

use disk::Trouble;
use protocol::{Error, Failure};

use super::computer::{MS, layout};
use super::device::{self, NEVER, SEG_MAX, SIZE_MAX, VERSION_1};
use super::layout::{Bar, COMMON, Layout, NOTIFY, OWN};
use super::*;

/// Checks that every request fails that needs the disk, that none takes for ever, and that the
/// server goes on.
#[track_caller]
fn check_fails(world: &mut World) {
    for _ in 0..2 {
        assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
        assert!(world.took <= 11 * SECOND);
        assert_eq!(world.read(0, 1), failure(DISK_FAILED));
        assert_eq!(world.write(0, &pattern(1, 0)), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, FLUSH, []), failure(DISK_FAILED));
        assert_eq!(world.ask(FILES, DESCRIBE, []), success([13, 2]));
        assert_eq!(world.ask(FILES, BUFFER, []).0, 0);
    }
    assert_eq!(world.state().device.requests, []);
}

#[test]
fn the_disk_stays_untouched_until_the_first_request() {
    let mut world = World::new(Device::new(4));
    assert_eq!(world.state().device.accesses, 0);
    assert_eq!(world.state().switched_on, 0);
    assert_eq!(world.ask(FILES, SIZE, []), success([4, 1]));
    assert!(world.state().device.is_ready());
    // It gets ready once, and not for each request.
    let resets = world.state().device.resets;
    world.check_works();
    assert_eq!(world.state().device.resets, resets);
}

#[test]
fn a_disk_that_is_still_in_use() {
    // The driver before has crashed, and the firmware can leave a disk like this too.
    let mut device = Device::new(4);
    device.leave_in_use();
    device.reset_time = 300 * MS;
    let mut world = World::new(device);
    world.check_works();
}

#[test]
fn a_disk_with_every_feature() {
    // Whether there is an IOMMU makes no difference to a disk that knows of it.
    for is_limited in [false, true] {
        let mut device = Device::new(20);
        // All bits, apart from the one that forbids something to this driver. The disk on paper
        // refuses those that it does not know itself, so the server may not take what it does not
        // understand.
        device.offered = !device::READ_ONLY;
        device.limits = (0x1_0000, 126);
        let mut world = World::new(device);
        world.state().is_limited = is_limited;
        world.check_works();
        let accepted = world.state().device.accepted;
        assert_eq!(accepted & VERSION_1, VERSION_1);
        assert_eq!(accepted & device::TRANSLATED, device::TRANSLATED);
    }
}

/// It would use the addresses of the server as physical ones.
#[test]
fn a_disk_that_goes_around_the_iommu() {
    let mut device = Device::new(20);
    device.offered &= !device::TRANSLATED;
    let mut world = World::new(device);
    world.state().is_limited = true;
    check_fails(&mut world);
    assert_eq!(world.state().switched_on, 0);
    assert!(world.state().reports.contains(&Trouble::GoesAround));
}

#[test]
fn limits_for_the_pieces_of_a_request() {
    for limits in [(4_096, 16), (0x1_0000, 1), (u32::MAX, u32::MAX)] {
        let mut device = Device::new(20);
        device.offered |= SIZE_MAX | SEG_MAX;
        device.limits = limits;
        let mut world = World::new(device);
        let new = pattern(16, 3);
        assert_eq!(world.write(2, &new), success([]), "{limits:?}");
        assert_eq!(world.contents(2, 16), new);
        assert_eq!(world.read(3, 16), success([]));
        assert_eq!(world.bytes(BUFFER_SIZE), world.contents(3, 16));
    }
}

#[test]
fn features_that_do_not_fit() {
    for offered in [0, device::FLUSH, device::TRANSLATED] {
        let mut device = Device::new(4);
        device.offered = offered;
        check_fails(&mut World::new(device));
    }
}

#[test]
fn a_disk_that_refuses_the_features() {
    let mut device = Device::new(4);
    device.refuses_features = true;
    let mut world = World::new(device);
    check_fails(&mut world);
    assert!(world.state().reports.contains(&Trouble::Refused));
    assert!(!world.state().device.is_ready());
    // It can change its mind, and the next request begins from the start.
    world.state().device.refuses_features = false;
    world.check_works();
}

/// The imitation checks that the driver keeps the other bits.
#[test]
fn the_driver_tells_a_device_that_it_gives_up() {
    let mut device = Device::new(4);
    device.refuses_features = true;
    let mut world = World::new(device);
    assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
    assert!(world.state().device.has_given_up);
}

#[test]
fn a_disk_that_refuses_the_interrupt() {
    let mut device = Device::new(4);
    device.refuses_vector = true;
    let mut world = World::new(device);
    check_fails(&mut world);
    world.state().device.refuses_vector = false;
    world.check_works();
}

#[test]
fn sizes_of_the_queue() {
    // Three places are the fewest that a request can have, and the size is a power of 2.
    for size in [4, 8, 16, 64, 128, 1_024, 32_768] {
        let mut device = Device::new(20);
        device.queue_max = size;
        let mut world = World::new(device);
        world.check_works();
        let new = pattern(16, 3);
        assert_eq!(world.write(4, &new), success([]), "{size}");
        assert_eq!(world.contents(4, 16), new);
    }
}

#[test]
fn queues_that_are_too_small() {
    for size in [0, 1] {
        let mut device = Device::new(4);
        device.queue_max = size;
        check_fails(&mut World::new(device));
    }
    let mut device = Device::new(4);
    device.queue_count = 0;
    device.queue_max = 0;
    check_fails(&mut World::new(device));
}

#[test]
fn more_requests_than_the_queue_has_places() {
    let mut device = Device::new(4);
    device.queue_max = 4;
    device.time = 1;
    let mut world = World::new(device);
    for number in 0..200 {
        assert_eq!(world.read(number % 4, 1), success([]));
        let first = usize::try_from(number % 4).unwrap();
        assert_eq!(world.bytes(BLOCK), world.contents(first, 1));
    }
}

/// The numbers in the rings have 16 bits, and begin again after 65,535.
#[test]
fn more_requests_than_16_bits_can_count() {
    let mut device = Device::new(1);
    device.time = 1;
    let mut world = World::new(device);
    assert_eq!(world.write(0, &pattern(1, 1)), success([]));
    for _ in 0..65_540_u32 {
        assert_eq!(world.ask_at_once(FILES, FLUSH, []), success([]));
        world.state().device.requests.clear();
    }
    world.fill(&[0; BLOCK]);
    assert_eq!(world.read(0, 1), success([]));
    assert_eq!(world.bytes(BLOCK), pattern(1, 1));
    assert_eq!(world.state().device.resets, 1);
}

#[test]
fn the_size_changes_while_the_server_reads_it() {
    let mut device = Device::new(4);
    // First, the lower half is 0xffff_fff8 and the upper one 0. Then there are 32 sectors more
    // than 2^32, so a mixture would be nearly twice as much.
    device.capacity = 0xffff_fff8;
    device.changes = (1, (1 << 32) + 32);
    let mut world = World::new(device);
    assert_eq!(world.ask(FILES, SIZE, []), success([(1 << 29) + 4, 1]));
}

#[test]
fn the_size_changes_all_the_time() {
    let mut device = Device::new(4);
    device.changes = (u32::MAX, 32);
    let mut world = World::new(device);
    // Any answer is right, but there must be one.
    let answer = world.ask(FILES, SIZE, []);
    assert!([success([4, 1]), failure(DISK_FAILED)].contains(&answer));
    world.state().device.changes = (0, 0);
    world.check_works();
}

/// Returns a disk with this layout.
fn with_layout(layout: Layout) -> Device {
    let mut device = Device::new(20);
    device.layout = layout;
    device
}

#[test]
fn registers_in_one_small_area() {
    let mut bars = [Bar::None; 6];
    bars[0] = Bar::Short(0xfe00_0000, 0x1000);
    let layout = Layout {
        bars,
        common: (0, 0x40, 56),
        own: (0, 0x100, 60),
        reason: (0, 0x1ff, 1),
        notify: (0, 0x802, 8),
        multiplier: 2,
        notify_off: 3,
        table: (0, 0xc00),
        messages: 1,
        ..Layout::default()
    };
    World::new(with_layout(layout)).check_works();
}

#[test]
fn registers_above_4_gib() {
    let mut bars = [Bar::None; 6];
    bars[0] = Bar::Long(0x38_0000_0000, 0x1_0000);
    bars[2] = Bar::Long(0x7f_ffff_f000, 0x1000);
    bars[4] = Bar::Ports(0xc000);
    bars[5] = Bar::Short(0xfebd_0000, 0x4000);
    let layout = Layout {
        bars,
        common: (0, 0x8000, 0x1000),
        own: (5, 0x3000, 0x100),
        reason: (0, 0, 4),
        notify: (2, 0, 0x1000),
        table: (0, 0xf000),
        messages: 256,
        ..Layout::default()
    };
    World::new(with_layout(layout)).check_works();
}

/// Each structure begins at a multiple of 4 only, so it can reach over the end of a Page.
#[test]
fn registers_on_two_pages() {
    for shift in [4, 8, 20, 24, 32, 36, 44, 52] {
        let layout = Layout {
            common: (4, 0x1000 - shift, 56),
            own: (4, 0x3000 - 4, 60),
            reason: (4, 0x2000, 4),
            notify: (4, 0x1ffe, 2),
            multiplier: 0,
            notify_off: 9,
            ..Layout::default()
        };
        World::new(with_layout(layout)).check_works();
    }
}

#[test]
fn a_place_for_the_queue_far_behind_the_first() {
    let mut bars = Layout::default().bars;
    bars[4] = Bar::Long(0xc000_0000, 0x10_0000);
    let layout = Layout {
        bars,
        notify: (4, 0x1_0000, 0x1_0000),
        multiplier: 0x1000,
        notify_off: 5,
        ..Layout::default()
    };
    World::new(with_layout(layout)).check_works();
}

#[test]
fn a_disk_that_also_knows_the_time_before_version_1() {
    let mut layout = Layout {
        model: 0x1001,
        padding: 4,
        ..Layout::default()
    };
    layout.bars[0] = Bar::Ports(0xc000);
    World::new(with_layout(layout)).check_works();
}

#[test]
fn entries_of_the_list_that_do_not_count() {
    // Reserved kinds, reserved areas, and another one of each kind behind the right one, which
    // lead to a place without registers.
    let nowhere = (4, 0x3800, 0x100);
    let layout = Layout {
        before: vec![(9, nowhere), (200, nowhere), (COMMON, (6, 0, 56))],
        after: vec![(COMMON, nowhere), (OWN, nowhere)],
        notify: (4, 0x3000, 0x800),
        ..Layout::default()
    };
    World::new(with_layout(layout)).check_works();
}

/// "The driver SHOULD use the first instance of each virtio structure type they can support"
/// (4.1.4.1). It cannot support one in an area with ports.
#[test]
fn the_first_place_for_the_queue_is_a_port() {
    let mut layout = Layout {
        before: vec![(NOTIFY, (0, 0, 4))],
        ..Layout::default()
    };
    layout.bars[0] = Bar::Ports(0xc000);
    World::new(with_layout(layout)).check_works();
}

#[test]
fn registers_that_are_missing_or_impossible() {
    type Change = fn(&mut Layout);
    let changes: [(&str, Change); 12] = [
        ("no common registers", |layout| layout.common.0 = 6),
        ("no place for the queue", |layout| layout.notify.0 = 7),
        ("no registers of the disk", |layout| layout.own.0 = 255),
        ("an area that does not exist", |layout| layout.common.0 = 2),
        ("the second half of an area", |layout| layout.own.0 = 5),
        ("behind the area", |layout| layout.common.1 = 0x10_0000),
        ("at the end of all addresses", |layout| {
            layout.common.1 = 0xffff_fffc;
            layout.bars[4] = Bar::Long(0xffff_ffff_ffff_0000, 0x4000);
        }),
        ("too short", |layout| layout.common.2 = 16),
        ("too short for the size", |layout| layout.own.2 = 4),
        ("nothing for the queue", |layout| layout.notify.2 = 0),
        ("the queue behind the structure", |layout| {
            layout.notify_off = 0xffff;
            layout.multiplier = u32::MAX;
        }),
        ("another place for the table", |layout| {
            layout.table = (3, 0)
        }),
    ];
    for (name, change) in changes {
        let mut device = Device::new(4);
        change(&mut device.layout);
        let mut world = World::new(device);
        assert_eq!(world.read(0, 1), failure(DISK_FAILED), "{name}");
        assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED), "{name}");
        assert_eq!(world.state().device.requests, [], "{name}");
        assert!(!world.state().device.is_ready(), "{name}");
    }
    // The reason of an interrupt is not needed, because the disk sends messages.
    let mut device = Device::new(4);
    device.layout.reason.0 = 7;
    World::new(device).check_works();
}

#[test]
fn lists_that_go_in_a_circle() {
    // The first entry with registers is at 0x4c, and each has 20 bytes. In the first list, the
    // common registers are behind the circle. In the others, everything is there.
    let lists: [(&str, usize, u8, bool); 4] = [
        ("before the end", 0x4d, 0x40, false),
        ("to itself", 0x4d, 0x4c, false),
        ("at the end", 0x9d, 0x40, true),
        ("into the header", 0x9d, 0x10, true),
    ];
    for (name, place, link, is_complete) in lists {
        let mut device = Device::new(4);
        device.layout.patches = vec![(place, vec![link])];
        let mut world = World::new(device);
        if is_complete {
            world.check_works();
        } else {
            assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED), "{name}");
            check_fails(&mut world);
        }
    }
}

#[test]
fn settings_without_a_list() {
    let mut device = Device::new(4);
    // The status says that there is none.
    device.layout.patches = vec![(6, vec![0])];
    check_fails(&mut World::new(device));
}

#[test]
fn another_device() {
    let mut device = Device::new(4);
    // A network card.
    device.layout.model = 0x1041;
    let mut world = World::new(device);
    check_fails(&mut world);
    assert_eq!(world.state().device.accesses, 0);
}

#[test]
fn pci_does_not_help() {
    let mut world = World::new(Device::new(4));
    world.state().has_pci = false;
    check_fails(&mut world);
    world.state().has_pci = true;
    world.state().refuses_switch_on = Some(Failure::Error(Error::NotAllowed));
    check_fails(&mut world);
    assert!(!world.state().device.is_ready());
    world.state().refuses_switch_on = None;
    world.check_works();
}

#[test]
fn no_memory_for_the_disk() {
    // Whatever the root program refuses at first, the next request can work.
    for count in 0..8 {
        let mut world = World::new(Device::new(4));
        let server = protocol::ProgramNumber::new(SERVER).unwrap();
        let root = world.computer.0.root;
        root.server()
            .refuse_program_after(server, count, Error::OutOfMemory);
        // The server gets memory when it needs it, so either request can be the one that fails.
        let size = world.ask(FILES, SIZE, []);
        assert!([success([4, 1]), failure(DISK_FAILED)].contains(&size));
        let read = world.read(0, 1);
        if size == failure(DISK_FAILED) {
            assert_eq!(read, success([]), "{count}");
        }
        assert!([success([]), failure(DISK_FAILED)].contains(&read));
        world.check_works();
    }
}

#[test]
fn only_a_reset() {
    for time in [0, 100 * MS, 4_900 * MS] {
        let mut device = Device::new(4);
        device.leave_in_use();
        device.reset_time = time;
        let (computer, mut disk, _) = parts(device, true);
        assert_eq!(disk.reset(), Ok(()));
        let state = computer.state();
        assert!(state.now - SECOND >= time);
        // It does nothing but this reset.
        assert_eq!(state.device.next(), None);
        assert_eq!((state.device.resets, state.device.other_writes), (1, 0));
        assert_eq!(state.switched_on, 0);
        drop(state);
        let root = computer.0.root;
        assert!(
            root.server().device_pages(0x1000_0000).is_none(),
            "it needs no RAM"
        );
    }
}

#[test]
fn only_a_reset_that_does_not_end() {
    for has_clock in [true, false] {
        for time in [5_300 * MS, NEVER] {
            let mut device = Device::new(4);
            device.leave_in_use();
            device.reset_time = time;
            let (computer, mut disk, _) = parts(device, has_clock);
            assert_eq!(disk.reset(), Err(Trouble::NoReset));
            let state = computer.state();
            let took = state.now - SECOND;
            assert!((5 * SECOND..5_200 * MS).contains(&took), "{took}");
            assert_eq!(state.device.other_writes, 0);
        }
    }
}

#[test]
fn only_a_reset_of_a_disk_that_has_vanished() {
    let mut device = Device::new(4);
    device.is_gone = true;
    let (_, mut disk, _) = parts(device, true);
    assert!(disk.reset().is_err());
}

#[test]
fn where_the_registers_are_can_be_wrong_once() {
    let mut world = World::new(Device::new(4));
    let common = layout(&mut world.state()).common;
    layout(&mut world.state()).common = (6, 0, 56);
    assert_eq!(world.ask(FILES, SIZE, []), failure(DISK_FAILED));
    layout(&mut world.state()).common = common;
    // Whether the server looks again is not on the page. It must only go on answering.
    let answer = world.ask(FILES, SIZE, []);
    assert!([success([4, 1]), failure(DISK_FAILED)].contains(&answer));
}
