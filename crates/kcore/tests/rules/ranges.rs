//! Interrupts and Ports as capabilities. See `docs/spec/devices.md`, "Permissions
//! without an object", and `docs/spec/syscalls.md`, "narrow".

use abi::Error;
use kcore::cap::Rights;

use super::driver::{
    DISC, KEYBOARD, acknowledge, bind, driver_scene, name, narrow, port_in, port_out,
};
use super::scene::{
    BADGED_BELL, BELL, CLIENT, ENDPOINT, REPLIES, SPARE, TARGET, call, message, objects, recv,
    reply, result, returns, run, send, signal, succeeds, sweep_all, wait, waits,
};
use super::{READ, small_table};
use crate::common::device::Work;
use crate::common::model::{Capability, Held, Kind};
use crate::common::{
    CONNECTIONS, DEVICE, INTERRUPTS, LARGE, Os, PLACES, PORTS, ROOMY, ROOT, SMALL, SPACE, THREAD,
    at, check_devices, inside, own, some,
};

fn interrupts(first: u64, count: u64) -> Capability {
    Capability::range(Kind::Interrupts, first, count)
}

fn ports(first: u64, count: u64) -> Capability {
    Capability::range(Kind::Ports, first, count)
}

fn places(first: u64, count: u64) -> Capability {
    Capability::range(Kind::Devices, first, count)
}

/// "The first program gets: All of them, in slot 4", "in slot 5" and "in slot 7". Rule 11: they
/// are "below the root only as its last children".
#[test]
fn boot_hands_out_all_interrupts_ports_and_places() {
    check_devices(|os| {
        assert_eq!(os.cap(at(INTERRUPTS)), interrupts(0, 177));
        assert_eq!(os.cap(at(PORTS)), ports(0, 65_536));
        assert_eq!(os.cap(at(PLACES)), places(0, 65_536));
        // The kernel's own table was made after them, and still comes before them.
        let table = CONNECTIONS + 64;
        let slots = [THREAD, SMALL, 1, LARGE, SPACE].map(at);
        let mut expected = slots.to_vec();
        expected.extend([table, at(ROOMY), at(DEVICE)]);
        expected.extend([INTERRUPTS, PORTS, PLACES].map(at));
        assert_eq!(os.children(ROOT), expected);
        // "Slot 1 names the table itself", and all others are empty.
        assert_eq!(os.cap(table).address, CONNECTIONS);
        assert_eq!(os.cap(table).bits, 14);
        for index in 2..256 {
            assert_eq!(os.held(CONNECTIONS + 64 * index), Held::Empty);
        }
        assert!(!os.has_connection());
    });
}

/// "`narrow(source, target, first, count)` puts a capability for a part of a range into
/// an empty slot. The new one is a child of the source."
#[test]
fn narrow_makes_a_child_for_a_part() {
    check_devices(|os| {
        driver_scene(os);
        // The timer from the example.
        assert_eq!(narrow(os, PORTS, SPARE, 0x40, 4), Ok(()));
        assert_eq!(narrow(os, INTERRUPTS, SPARE + 1, 0, 1), Ok(()));
        assert_eq!(os.cap(at(SPARE)), ports(0x40, 4));
        assert_eq!(os.cap(at(SPARE + 1)), interrupts(0, 1));
        assert_eq!(os.children(at(PORTS)), [at(SPARE)]);
        assert_eq!(os.children(at(INTERRUPTS)), [at(SPARE + 1)]);
        // The source keeps all of its range, so two can hold the same port.
        assert_eq!(os.cap(at(PORTS)), ports(0, 65_536));
        assert_eq!(narrow(os, PORTS, SPARE + 2, 0x43, 2), Ok(()));
        // A part can be everything.
        assert_eq!(narrow(os, PORTS, SPARE + 3, 0, 65_536), Ok(()));
        assert_eq!(os.cap(at(SPARE + 3)), ports(0, 65_536));
    });
}

/// "all `count` numbers from `first` on exist and are in its range (`OutOfRange`)", at
/// the limits of both kinds. Some sums do not fit into 64 bits, and some numbers look
/// right if only their lower 8, 16 or 32 bits count.
#[test]
fn a_range_ends_where_its_numbers_end() {
    check_devices(|os| {
        driver_scene(os);
        let far = u64::MAX;
        for (source, limit) in [(INTERRUPTS, 177), (PORTS, 65_536), (PLACES, 65_536)] {
            for (first, count) in [
                (0, 1),
                (limit - 1, 1),
                (limit - 2, 2),
                (1, limit - 1),
                (0, limit),
            ] {
                assert_eq!(narrow(os, source, SPARE, first, count), Ok(()));
                assert_eq!(os.cap(at(SPARE)).range, Some((first, count)));
                assert_eq!(os.delete(own(SPARE)), Ok(()));
            }
            for (first, count) in [
                (limit, 1),
                (limit - 1, 2),
                (0, limit + 1),
                (1, limit),
                (limit + 1, 1),
                (far, 1),
                (far, 2),
                (far - 1, 3),
                (1, far),
                (0, far),
                (2, far - 1),
                (far, far),
                (1 << 63, 1 << 63),
                (65_536, 1),
                (0, 1 << 16 | 1),
                (1 << 32, 1),
                (0, 1 << 32 | 1),
                (1 << 32 | 1, 1),
            ] {
                let narrowed = narrow(os, source, SPARE, first, count);
                assert_eq!(narrowed, Err(Error::OutOfRange), "{first:#x}, {count:#x}");
            }
        }
        // No interrupt, although the lower 8 bits are one.
        for (first, count) in [(256, 1), (257, 1), (1, 257)] {
            let narrowed = narrow(os, INTERRUPTS, SPARE, first, count);
            assert_eq!(narrowed, Err(Error::OutOfRange));
        }
        assert!(os.is_empty(SPARE));
    });
}

/// A narrowed range can be narrowed again, and never becomes wider.
#[test]
fn a_part_can_only_become_smaller() {
    check_devices(|os| {
        driver_scene(os);
        let kinds = [
            (INTERRUPTS, Kind::Interrupts),
            (PORTS, Kind::Ports),
            (PLACES, Kind::Devices),
        ];
        for (source, kind) in kinds {
            assert_eq!(narrow(os, source, SPARE, 100, 8), Ok(()));
            assert_eq!(narrow(os, SPARE, SPARE + 1, 102, 4), Ok(()));
            assert_eq!(os.children(at(SPARE)), [at(SPARE + 1)]);
            for (first, count) in [
                (102, 5),
                (101, 5),
                (101, 1),
                (106, 1),
                (105, 2),
                (0, 1),
                (0, 177),
                (100, 8),
                (0, 4),
            ] {
                let narrowed = narrow(os, SPARE + 1, SPARE + 2, first, count);
                assert_eq!(narrowed, Err(Error::OutOfRange), "{first}, {count}");
            }
            for (first, count) in [(102, 4), (102, 1), (105, 1), (103, 2)] {
                assert_eq!(narrow(os, SPARE + 1, SPARE + 2, first, count), Ok(()));
                let expected = Capability::range(kind, first, count);
                assert_eq!(os.cap(at(SPARE + 2)), expected);
                assert_eq!(os.delete(own(SPARE + 2)), Ok(()));
            }
            assert_eq!(os.revoke(own(source)), Ok(()));
        }
    });
}

/// The checks of `narrow` in their order. "errors in the numbers it was given, errors
/// of finding its slots in the order they are listed, then the other checks".
#[test]
fn narrow_checks_in_order() {
    check_devices(|os| {
        driver_scene(os);
        // 128 does not exist, 50 is empty, and `ENDPOINT` holds another kind.
        let gone = [128, name(128, 1)];
        // 1. The count, before slots that are not found.
        for (source, target) in [(128, 128), (50, 128), (ENDPOINT, ENDPOINT), (PORTS, 50)] {
            let narrowed = narrow(os, source, target, u64::MAX, 0);
            assert_eq!(narrowed, Err(Error::InvalidCount));
        }
        // 2. Finding both slots, in this order, before what they hold.
        assert_eq!(narrow(os, name(50, 1), 128, 0, 1), Err(Error::EmptySlot));
        assert_eq!(
            narrow(os, name(ENDPOINT, 1), 128, 0, 1),
            Err(Error::WrongKind)
        );
        for target in gone {
            for source in [50, ENDPOINT, PORTS] {
                let narrowed = narrow(os, source, target, 65_536, 1);
                assert_eq!(narrowed, Err(Error::InvalidSlot));
            }
        }
        assert_eq!(narrow(os, PORTS, name(50, 1), 0, 1), Err(Error::EmptySlot));
        // 3. What the source holds, before the range and the target.
        assert_eq!(narrow(os, 50, ENDPOINT, u64::MAX, 1), Err(Error::EmptySlot));
        for source in [1, SMALL, DEVICE, ENDPOINT] {
            let narrowed = narrow(os, source, ENDPOINT, u64::MAX, 1);
            assert_eq!(narrowed, Err(Error::WrongKind));
        }
        // 4. The range, before the target.
        assert_eq!(
            narrow(os, PORTS, ENDPOINT, 65_536, 1),
            Err(Error::OutOfRange)
        );
        // 5. The target, also if it is the source.
        assert_eq!(narrow(os, PORTS, ENDPOINT, 0, 1), Err(Error::SlotInUse));
        assert_eq!(narrow(os, PORTS, PORTS, 0, 1), Err(Error::SlotInUse));
    });
}

/// "Both kinds can be copied […]. They have no rights and no badge." syscalls.md: "For
/// kinds without rights, `rights` is ignored", and a badge gives `InvalidBadge`.
#[test]
fn a_copy_has_the_whole_range() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, PORTS, SPARE, 0x60, 5), Ok(()));
        for source in [SPARE, INTERRUPTS] {
            let cap = os.cap(at(source));
            for rights in some([Rights::NONE, READ, Rights::ALL]) {
                assert_eq!(os.copy(own(source), own(TARGET), rights, 0), Ok(()));
                assert_eq!(os.cap(at(TARGET)), cap);
                assert_eq!(os.children(at(source)), [at(TARGET)]);
                assert_eq!(os.delete(own(TARGET)), Ok(()));
            }
            for badge in [1, u64::MAX] {
                let copied = os.copy(own(source), own(TARGET), Rights::ALL, badge);
                assert_eq!(copied, Err(Error::InvalidBadge));
            }
        }
        // A copy without any right allows as much as its source.
        assert_eq!(os.copy(own(SPARE), own(TARGET), Rights::NONE, 0), Ok(()));
        let work = Work::In {
            port: 0x64,
            size: 1,
        };
        assert_eq!(port_in(os, TARGET, 0x64, 1), Ok(work));
        assert_eq!(narrow(os, TARGET, TARGET + 1, 0x61, 1), Ok(()));
    });
}

/// "Both kinds can be […] moved": the place in the tree and the children stay.
#[test]
fn a_range_can_be_moved() {
    check_devices(|os| {
        driver_scene(os);
        small_table(os, 60);
        assert_eq!(narrow(os, PORTS, SPARE, 0x60, 5), Ok(()));
        assert_eq!(narrow(os, SPARE, SPARE + 1, 0x64, 1), Ok(()));
        assert_eq!(os.move_cap(own(SPARE), inside(60, 3)), Ok(()));
        assert!(os.is_empty(SPARE));
        let moved = os.find(inside(60, 3)).unwrap();
        assert_eq!(os.cap(moved), ports(0x60, 5));
        assert_eq!(os.children(at(PORTS)), [moved]);
        assert_eq!(os.children(moved), [at(SPARE + 1)]);
        // It works from there, and so does the one that boot has made.
        let work = Work::In {
            port: 0x60,
            size: 4,
        };
        assert_eq!(port_in(os, name(60, 3), 0x60, 4), Ok(work));
        assert_eq!(os.move_cap(own(INTERRUPTS), own(TARGET)), Ok(()));
        let children = os.children(ROOT);
        let expected = [TARGET, PORTS, PLACES].map(at);
        assert_eq!(children[children.len() - 3..], expected);
        assert_eq!(acknowledge(os, TARGET, KEYBOARD), Ok(None));
        assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Err(Error::EmptySlot));
    });
}

/// "Its children become children of its parent, in the same place". So parts of a range
/// that boot has made become the last children of the root.
#[test]
fn deleting_a_range_hands_on_its_parts() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, PORTS, SPARE, 0x60, 5), Ok(()));
        for (target, first) in [(SPARE + 1, 0x60), (SPARE + 2, 0x64)] {
            assert_eq!(narrow(os, SPARE, target, first, 1), Ok(()));
        }
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        // The later one is the first child, and ranges need no order.
        let parts = [SPARE + 2, SPARE + 1].map(at);
        assert_eq!(os.children(at(PORTS)), parts);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, DISC, 1), Ok(()));
        for slot in [PORTS, INTERRUPTS] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        let children = os.children(ROOT);
        let expected = [at(SPARE), parts[0], parts[1], at(PLACES)];
        assert_eq!(children[children.len() - 4..], expected);
        // All ports are gone for good, and one is left.
        let work = Work::Out {
            port: 0x64,
            size: 1,
            value: 0xfe,
        };
        assert_eq!(port_out(os, SPARE + 2, 0x64, 1, 0xfe), Ok(work));
        assert_eq!(os.dying(), []);
    });
}

/// "Both kinds can be […] revoked". Everything made from a range goes, wherever it is.
#[test]
fn revoking_a_range_takes_back_all_parts() {
    check_devices(|os| {
        driver_scene(os);
        small_table(os, 60);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, 16, 8), Ok(()));
        assert_eq!(narrow(os, SPARE, name(60, 1), DISC, 1), Ok(()));
        assert_eq!(
            os.copy(inside(60, 1), inside(60, 2), Rights::ALL, 0),
            Ok(())
        );
        assert_eq!(narrow(os, INTERRUPTS, SPARE + 1, 0, 16), Ok(()));
        assert_eq!(os.revoke(own(SPARE)), Ok(()));
        assert_eq!(os.cap(at(SPARE)), interrupts(16, 8));
        for index in [1, 2] {
            let slot = os.find(inside(60, index)).unwrap();
            assert_eq!(os.held(slot), Held::Empty);
        }
        assert_eq!(os.cap(at(SPARE + 1)), interrupts(0, 16));
        assert_eq!(os.revoke(own(INTERRUPTS)), Ok(()));
        assert!(os.is_empty(SPARE) && os.is_empty(SPARE + 1));
        assert_eq!(os.cap(at(INTERRUPTS)), interrupts(0, 177));
    });
}

/// "Both kinds can be […] sent": with `send`, with `call` and with the answer. "The copy
/// is a child of the sender's capability, so the sender can revoke it."
#[test]
fn a_range_can_be_sent() {
    check_devices(|os| {
        let [server, client, _] = driver_scene(os);
        assert_eq!(narrow(os, PORTS, SPARE, 0x3f8, 8), Ok(()));
        assert_eq!(narrow(os, INTERRUPTS, SPARE + 1, 4, 1), Ok(()));
        for (source, slot) in [(SPARE, TARGET), (SPARE + 1, TARGET + 1)] {
            let mut receives = recv(ENDPOINT, 0);
            receives.target = slot;
            waits(os, client, receives);
            let mut sends = send(ENDPOINT, 7);
            sends.capability = source;
            succeeds(os, server, sends);
            assert_eq!(message(os, client).arrived, 1);
            assert_eq!(os.cap(at(slot)), os.cap(at(source)));
            assert_eq!(os.children(at(source)), [at(slot)]);
        }
        // An answer brings one too.
        let mut asks = call(ENDPOINT, 1);
        asks.target = TARGET + 2;
        waits(os, client, asks);
        succeeds(os, server, recv(ENDPOINT, REPLIES[0]));
        let mut answers = reply(REPLIES[0], 5);
        answers.capability = SPARE;
        succeeds(os, server, answers);
        assert_eq!(os.cap(at(TARGET + 2)), ports(0x3f8, 8));

        run(os, client);
        let read = port_in(os, TARGET, 0x3fd, 1);
        let work = Work::In {
            port: 0x3fd,
            size: 1,
        };
        assert_eq!(read, Ok(work));
        assert_eq!(os.revoke(own(SPARE)), Ok(()));
        assert!(os.is_empty(TARGET) && os.is_empty(TARGET + 2));
        assert_eq!(port_in(os, TARGET, 0x3fd, 1), Err(Error::EmptySlot));
        assert_eq!(result(os, client), Err(Error::EmptySlot));
        assert_eq!(os.cap(at(TARGET + 1)), interrupts(4, 1));
    });
}

/// A range names no object, so calls that need one refuse it. The two kinds are not
/// mixed up either.
#[test]
fn a_range_is_no_object() {
    check_devices(|os| {
        let [server, _, _] = driver_scene(os);
        for slot in [INTERRUPTS, PORTS] {
            let wrong = Err(Error::WrongKind);
            assert_eq!(os.retype(own(slot), Kind::Page, 0, 1, own(50)), wrong);
            assert_eq!(os.map_page(slot, SPACE, 0x5000, READ), wrong);
            assert_eq!(os.map_table(slot, SPACE, 0x5000), wrong);
            assert_eq!(os.unmap(slot), wrong);
            assert_eq!(os.start(slot), wrong);
            for index in 1..=3 {
                assert_eq!(os.attach(CLIENT, index, slot), wrong);
            }
            for asks in [signal(slot), wait(slot), send(slot, 1), recv(slot, 0)] {
                returns(os, server, asks, wrong);
            }
            returns(os, server, recv(ENDPOINT, slot), wrong);
            assert_eq!(os.find(inside(slot, 1)).map(drop), wrong);
        }
        assert_eq!(port_in(os, INTERRUPTS, 0, 1), Err(Error::WrongKind));
        assert_eq!(bind(os, PORTS, KEYBOARD, 0), Err(Error::WrongKind));
        assert_eq!(acknowledge(os, PORTS, KEYBOARD), Err(Error::WrongKind));
    });
}

/// "Interrupts and Ports name no object, and never lie between two that do." So an
/// object below the root whose neighbour is a range still dies with its last
/// capability, and not before.
#[test]
fn an_object_next_to_a_range_dies() {
    check_devices(|os| {
        let [_, client, _] = driver_scene(os);
        let [bell] = objects(os, [BELL]);
        waits(os, client, wait(BELL));
        // What was made from `ROOMY` becomes children of the root, and the Notification
        // is the last of them.
        for slot in [DEVICE, ROOMY] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        let before_the_ranges = |os: &mut Os| {
            let children = os.children(ROOT);
            let position = children.iter().position(|slot| *slot == at(INTERRUPTS));
            children[position.unwrap() - 1]
        };
        assert_eq!(before_the_ranges(os), at(BELL));
        assert_eq!(os.delete(own(BELL)), Ok(()));
        assert_eq!(before_the_ranges(os), at(BADGED_BELL));
        assert_eq!(os.dying(), []);
        assert_eq!(os.delete(own(BADGED_BELL)), Ok(()));
        assert_eq!(os.dying(), [bell]);
        assert_eq!(before_the_ranges(os), bell);
        sweep_all(os);
        assert_eq!(result(os, client), Err(Error::Cancelled));
    });
}
