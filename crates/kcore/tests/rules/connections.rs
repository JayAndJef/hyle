//! Which Notification hears of an interrupt, and until when. See `docs/spec/devices.md`,
//! "Interrupts", and `docs/spec/syscalls.md`, "bind and acknowledge" and "message_of".

use abi::Error;
use kcore::cap::Rights;

use super::driver::{
    DISC, KEYBOARD, MESSAGE, MISSING, NETWORK, SERIAL, acknowledge, bind, bits_in, connect,
    connection, connection_slot, driver_scene, message_of, name, narrow, port_out,
};
use super::scene::{
    BADGED_BELL, BELL, ENDPOINT, SPARE, TARGET, bits_of, destroy, result, run, state, succeeds,
    sweep_all, wait, waits,
};
use super::{READ, make, object_in};
use crate::common::device::Work;
use crate::common::model::{Kind, State};
use crate::common::wires::TIMER;
use crate::common::{
    CONNECTIONS, INTERRUPTS, Os, PORTS, SMALL, at, check_devices, check_devices_x86, own, some,
};

const WRITE: Rights = Rights {
    write: true,
    ..Rights::NONE
};

/// Copies the Notification without a badge into a slot, with this badge.
fn copy_bell(os: &mut Os, slot: u64, badge: u64) {
    let copied = os.copy(own(BELL), own(slot), Rights::ALL, badge);
    assert_eq!(copied, Ok(()));
}

/// The example of the page: a driver for the old PC timer, with slots 20 to 22 there.
#[test]
fn the_example_with_the_timer() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        let (timer_ports, timer, bell) = (SPARE, SPARE + 1, SPARE + 2);
        assert_eq!(narrow(os, PORTS, timer_ports, 0x40, 4), Ok(()));
        assert_eq!(narrow(os, INTERRUPTS, timer, 0, 1), Ok(()));
        copy_bell(os, bell, 1);
        // 1. "Interrupt 0 is connected and switched on".
        assert_eq!(bind(os, timer, 0, bell), Ok(Some(Work::Connect(0))));
        // "The first time, this can be a tick from before step 2".
        assert!(!os.interrupt(0));
        for (port, value) in [(0x43, 0x34), (0x40, 0x9c), (0x40, 0x2e)] {
            assert!(port_out(os, timer_ports, port, 1, value).is_ok());
        }
        // 4 and 5, twice.
        succeeds(os, driver, wait(bell));
        assert_eq!(bits_of(os, driver), 1);
        assert_eq!(acknowledge(os, timer, 0), Ok(None));
        waits(os, driver, wait(bell));
        assert!(!os.interrupt(0));
        assert_eq!(os.schedule(), Some(driver));
        assert_eq!(bits_of(os, driver), 1);
        assert_eq!(acknowledge(os, timer, 0), Ok(None));
        // Interrupt 1 is not its own.
        assert_eq!(bind(os, timer, 1, bell), Err(Error::OutOfRange));
    });
}

/// "`bind` puts a copy of the capability for the Notification into a table of the
/// kernel. The copy is a child of the one given". It keeps the badge and the rights.
#[test]
fn a_connection_is_a_child_of_the_capability_given() {
    check_devices(|os| {
        driver_scene(os);
        for number in some([0, KEYBOARD, NETWORK, DISC, 128, 175, TIMER]) {
            assert!(!os.has_connection());
            connect(os, number, BADGED_BELL);
            // Nobody has asked for a time, so the timer wakes nobody.
            assert_eq!(os.has_connection(), number != TIMER);
            assert_eq!(os.children(at(BADGED_BELL)), [connection_slot(number)]);
            assert_eq!(connection(os, number), Some(os.cap(at(BADGED_BELL))));
            let ended = bind(os, INTERRUPTS, number, 0);
            let work = (number < 128).then_some(Work::Mask(number));
            assert_eq!(ended, Ok(work));
            assert_eq!(connection(os, number), None);
        }
        // The Write right is enough, and the connection has no other.
        assert_eq!(os.copy(own(BELL), own(SPARE), WRITE, 4), Ok(()));
        connect(os, SERIAL, SPARE);
        assert_eq!(connection(os, SERIAL).unwrap().rights, Some(WRITE));
        assert!(!os.interrupt(SERIAL));
        assert_eq!(bits_in(os, BELL), 4);
    });
}

/// "When it comes, the kernel sets the bits of the badge there, as `signal` does." And
/// messages.md: "A capability without a badge sets bit 0."
#[test]
fn an_interrupt_sets_the_bits_of_the_badge() {
    check_devices(|os| {
        driver_scene(os);
        copy_bell(os, SPARE, 1 << 63);
        for (number, slot, bits) in [
            (KEYBOARD, BADGED_BELL, 0b110),
            (NETWORK, BELL, 0b111),
            (MESSAGE, SPARE, 1 << 63 | 0b111),
        ] {
            connect(os, number, slot);
            os.interrupt(number);
            assert_eq!(bits_in(os, BELL), bits);
        }
    });
}

/// "A number has at most one. A new `bind` replaces the old one."
#[test]
fn a_new_bind_replaces_the_old_one() {
    check_devices(|os| {
        driver_scene(os);
        make(os, Kind::Notification, 1, SPARE);
        let mut bits = 0;
        for (number, badge) in [(MESSAGE, 1), (KEYBOARD, 2), (NETWORK, 4)] {
            let own_copy = SPARE + badge;
            assert_eq!(
                os.copy(own(SPARE), own(own_copy), Rights::ALL, badge),
                Ok(())
            );
            connect(os, number, BELL);
            connect(os, number, own_copy);
            assert_eq!(os.children(at(own_copy)), [connection_slot(number)]);
            // Only the copy with a badge is left.
            assert_eq!(os.children(at(BELL)), [at(BADGED_BELL)]);
            os.interrupt(number);
            bits |= badge;
            assert_eq!((bits_in(os, BELL), bits_in(os, SPARE)), (0, bits));
            // The same capability again.
            connect(os, number, own_copy);
            assert_eq!(os.children(at(own_copy)), [connection_slot(number)]);
        }
    });
}

/// "`bind` with 0 instead of a Notification ends the connection." Then "a line is
/// switched off, and a message is ignored. `acknowledge` then does nothing."
#[test]
fn bind_with_0_ends_a_connection() {
    check_devices(|os| {
        driver_scene(os);
        for (number, is_line) in [(KEYBOARD, true), (NETWORK, true), (MESSAGE, false)] {
            connect(os, number, BELL);
            connect(os, SERIAL, BELL);
            let work = is_line.then_some(Work::Mask(number));
            assert_eq!(bind(os, INTERRUPTS, number, 0), Ok(work));
            // The other one stays.
            assert!(connection(os, number).is_none() && os.has_connection());
            assert_eq!(
                bind(os, INTERRUPTS, SERIAL, 0),
                Ok(Some(Work::Mask(SERIAL)))
            );
            assert!(!os.has_connection());
            // One that was on its way.
            assert_eq!(os.interrupt(number), is_line);
            assert_eq!(bits_in(os, BELL), 0);
            assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(None));
            // AMBIGUOUS: the kernel may ask to switch off a line that is off already.
            assert_eq!(bind(os, INTERRUPTS, number, 0), Ok(work));
        }
    });
}

/// "*revoking* that one ends the connection": the capability given, or one further up.
#[test]
fn revoking_ends_a_connection() {
    check_devices(|os| {
        driver_scene(os);
        for above in some([BADGED_BELL, BELL]) {
            for number in [KEYBOARD, NETWORK, MESSAGE] {
                connect(os, number, BADGED_BELL);
            }
            assert_eq!(os.revoke(own(above)), Ok(()));
            assert!(!os.has_connection());
            for number in [KEYBOARD, NETWORK, MESSAGE] {
                // The kernel learns that a line should be off when it comes.
                assert_eq!(os.interrupt(number), number != MESSAGE);
                assert_eq!(acknowledge(os, INTERRUPTS, number), Ok(None));
            }
            assert_eq!(bits_in(os, BELL), 0);
        }
        // The Untyped from which the Notification was made.
        let made = os.retype(own(SMALL), Kind::Notification, 0, 1, own(SPARE));
        assert_eq!(made, Ok(()));
        connect(os, KEYBOARD, SPARE);
        assert_eq!(os.revoke(own(SMALL)), Ok(()));
        assert!(!os.has_connection() && os.is_empty(SPARE));
        assert!(os.interrupt(KEYBOARD));
    });
}

/// "*Deleting* it does not, because the copy keeps the Notification alive."
#[test]
fn deleting_keeps_a_connection() {
    check_devices(|os| {
        driver_scene(os);
        let made = os.retype(own(SMALL), Kind::Notification, 0, 1, own(SPARE));
        assert_eq!(made, Ok(()));
        let bell = object_in(os, SPARE);
        connect(os, KEYBOARD, SPARE);
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(connection(os, KEYBOARD).unwrap().address, bell);
        assert_eq!(os.children(at(SMALL)), [connection_slot(KEYBOARD)]);
        assert!(!os.interrupt(KEYBOARD));
        assert_eq!(os.bits(bell), 1);
        // The connection was the last capability. Its RAM can be used again now.
        assert!(bind(os, INTERRUPTS, KEYBOARD, 0).is_ok());
        assert_eq!(os.children(at(SMALL)), []);
        assert_eq!(os.retype(own(SMALL), Kind::Page, 0, 2, own(50)), Ok(()));
        assert_eq!(os.dying(), []);
    });
}

/// Moving the capability that was given changes nothing about the connection.
#[test]
fn a_connection_follows_a_move() {
    check_devices(|os| {
        driver_scene(os);
        connect(os, NETWORK, BADGED_BELL);
        assert_eq!(os.move_cap(own(BADGED_BELL), own(TARGET)), Ok(()));
        assert_eq!(os.children(at(TARGET)), [connection_slot(NETWORK)]);
        assert!(os.interrupt(NETWORK));
        assert_eq!(bits_in(os, BELL), 0b110);
        assert_eq!(os.revoke(own(TARGET)), Ok(()));
        assert_eq!(connection(os, NETWORK), None);
    });
}

/// "The connection stays if the capability for the Interrupts is deleted or revoked. A driver
/// that has lost it can get one more signal from a line, because it cannot `acknowledge` it."
#[test]
fn a_connection_outlives_the_range() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, 0, 16), Ok(()));
        for (slot, number) in [(SPARE, KEYBOARD), (SPARE + 1, NETWORK)] {
            if slot != SPARE {
                assert_eq!(narrow(os, INTERRUPTS, slot, number, 1), Ok(()));
            }
            let work = Some(Work::Connect(number));
            assert_eq!(bind(os, slot, number, BADGED_BELL), Ok(work));
        }
        assert_eq!(os.delete(own(SPARE)), Ok(()));
        assert_eq!(os.revoke(own(INTERRUPTS)), Ok(()));
        for (slot, number) in [(SPARE, KEYBOARD), (SPARE + 1, NETWORK)] {
            assert!(connection(os, number).is_some());
            assert_eq!(os.interrupt(number), number == NETWORK);
            assert_eq!(bits_in(os, BELL), 0b110);
            assert_eq!(acknowledge(os, slot, number), Err(Error::EmptySlot));
        }
        // Whoever still has the numbers can go on.
        let work = Some(Work::Unmask(NETWORK));
        assert_eq!(acknowledge(os, INTERRUPTS, NETWORK), Ok(work));
    });
}

/// "Messages go on arriving until the connection ends."
#[test]
fn messages_go_on_without_the_range() {
    check_devices(|os| {
        let [driver, ..] = driver_scene(os);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, MESSAGE, 1), Ok(()));
        assert_eq!(bind(os, SPARE, MESSAGE, BADGED_BELL), Ok(None));
        assert_eq!(os.revoke(own(INTERRUPTS)), Ok(()));
        assert_eq!(acknowledge(os, SPARE, MESSAGE), Err(Error::EmptySlot));
        for _ in 0..3 {
            os.interrupt(MESSAGE);
            assert_eq!(bits_in(os, BELL), 0b110);
            // Takes the bits.
            succeeds(os, driver, wait(BELL));
            assert_eq!(bits_in(os, BELL), 0);
        }
        assert_eq!(bind(os, INTERRUPTS, MESSAGE, 0), Ok(None));
        os.interrupt(MESSAGE);
        assert_eq!(bits_in(os, BELL), 0);
    });
}

/// One capability can serve several interrupts, and revoking it ends all of them.
#[test]
fn one_capability_serves_several_interrupts() {
    check_devices(|os| {
        driver_scene(os);
        let numbers = [KEYBOARD, DISC, MESSAGE, 175];
        for number in numbers {
            connect(os, number, BADGED_BELL);
        }
        assert_eq!(os.children(at(BADGED_BELL)).len(), 4);
        assert!(bind(os, INTERRUPTS, DISC, 0).is_ok());
        assert_eq!(os.children(at(BADGED_BELL)).len(), 3);
        assert_eq!(os.revoke(own(BADGED_BELL)), Ok(()));
        assert!(!os.has_connection());
    });
}

/// The checks of `bind` in their order, with everything behind them wrong too.
#[test]
fn bind_checks_in_order() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, 0, 30), Ok(()));
        assert_eq!(os.copy(own(BELL), own(SPARE + 1), READ, 0), Ok(()));
        let read_only = SPARE + 1;
        let missing = MISSING[1];
        for (interrupts, number, notification, error) in [
            // 1. Finding the slots, first `interrupts`. 128 does not exist, 50 is
            // empty.
            (128, 999, name(50, 1), Error::InvalidSlot),
            (0, 999, BELL, Error::InvalidSlot),
            (name(50, 1), 999, 128, Error::EmptySlot),
            (name(ENDPOINT, 1), 999, 128, Error::WrongKind),
            (50, 999, 128, Error::InvalidSlot),
            (ENDPOINT, 999, name(50, 1), Error::EmptySlot),
            // Only the number 0 means none.
            (50, 999, name(1, 0), Error::InvalidSlot),
            // 2. What `interrupts` holds.
            (50, 999, 50, Error::EmptySlot),
            (PORTS, 999, 50, Error::WrongKind),
            (BELL, 999, 50, Error::WrongKind),
            // 3. The range, before what the computer has.
            (SPARE, 999, 50, Error::OutOfRange),
            (SPARE, 30, ENDPOINT, Error::OutOfRange),
            (SPARE, MESSAGE, read_only, Error::OutOfRange),
            (INTERRUPTS, 177, 50, Error::OutOfRange),
            (INTERRUPTS, u64::MAX, 0, Error::OutOfRange),
            (INTERRUPTS, 256 + KEYBOARD, 0, Error::OutOfRange),
            (INTERRUPTS, 1 << 32 | KEYBOARD, BELL, Error::OutOfRange),
            // 4. Whether there is such a line, before the Notification.
            (SPARE, missing, 50, Error::InvalidInterrupt),
            (SPARE, missing, ENDPOINT, Error::InvalidInterrupt),
            (SPARE, missing, read_only, Error::InvalidInterrupt),
            (SPARE, missing, 0, Error::InvalidInterrupt),
            // 5. The Notification.
            (SPARE, KEYBOARD, 50, Error::EmptySlot),
            (SPARE, KEYBOARD, ENDPOINT, Error::WrongKind),
            (SPARE, KEYBOARD, SPARE, Error::WrongKind),
            (SPARE, KEYBOARD, read_only, Error::MissingRight),
        ] {
            let bound = bind(os, interrupts, number, notification);
            assert_eq!(
                bound,
                Err(error),
                "bind({interrupts:#x}, {number:#x}, {notification:#x})"
            );
        }
        assert!(!os.has_connection());
    });
}

/// The checks of `acknowledge` and `message_of`, which are the same up to the range.
#[test]
fn acknowledge_and_message_of_check_in_order() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(narrow(os, INTERRUPTS, SPARE, 0, 140), Ok(()));
        for (interrupts, number, error) in [
            (128, 999, Error::InvalidSlot),
            (name(50, 1), 999, Error::EmptySlot),
            (50, 999, Error::EmptySlot),
            (PORTS, 999, Error::WrongKind),
            (BELL, KEYBOARD, Error::WrongKind),
            (SPARE, 140, Error::OutOfRange),
            (SPARE, 175, Error::OutOfRange),
            (INTERRUPTS, 177, Error::OutOfRange),
            (INTERRUPTS, 256 + MESSAGE, Error::OutOfRange),
            (INTERRUPTS, 1 << 32 | MESSAGE, Error::OutOfRange),
            (INTERRUPTS, u64::MAX, Error::OutOfRange),
        ] {
            assert_eq!(acknowledge(os, interrupts, number), Err(error));
            assert_eq!(message_of(os, interrupts, number), Err(error));
        }
        for number in MISSING {
            let done = acknowledge(os, INTERRUPTS, number);
            assert_eq!(done, Err(Error::InvalidInterrupt));
            for notification in [0, BELL] {
                let bound = bind(os, INTERRUPTS, number, notification);
                assert_eq!(bound, Err(Error::InvalidInterrupt));
            }
        }
        // "but `InvalidInterrupt` if the number is not from 128 to 175": also for a line,
        // and for the timer.
        for number in [0, KEYBOARD, DISC, 2, 24, 127, TIMER] {
            let asked = message_of(os, INTERRUPTS, number);
            assert_eq!(asked, Err(Error::InvalidInterrupt));
        }
    });
}

/// "`message_of(interrupts, number, devices, place)` returns the address and the value that
/// the device at this place must write to send this interrupt as a message": "the address in `rdi` and the value in
/// `rsi`". Without an IOMMU, it needs no connection.
///
/// AMBIGUOUS: `RegisterFormat` has two names for `rdi` and for `rsi`: the first two
/// arguments, or the badge and the label. On x86-64 they are the same, so this test uses
/// only that format.
#[test]
fn message_of_says_what_a_device_must_write() {
    check_devices_x86(|os| {
        driver_scene(os);
        let machine = os.layout.machine;
        assert_eq!(
            (machine.message_address, machine.first_vector),
            (0xfee0_3000, 64)
        );
        // The design: "Interrupt `n` has vector 64 + `n`", up to 239.
        for (number, vector) in [(128, 192), (MESSAGE, 194), (175, 239)] {
            let asked = message_of(os, INTERRUPTS, number);
            assert_eq!(asked, Ok((0xfee0_3000, vector)));
        }
        assert!(!os.has_connection());
    });
}

/// "A call that returns an error has changed nothing a program can observe."
#[test]
fn a_bind_that_fails_keeps_the_old_connection() {
    check_devices(|os| {
        driver_scene(os);
        assert_eq!(os.copy(own(BELL), own(SPARE), READ, 0), Ok(()));
        connect(os, KEYBOARD, BADGED_BELL);
        assert!(!os.interrupt(KEYBOARD));
        assert!(os.interrupt(KEYBOARD));
        for notification in [50, ENDPOINT, SPARE, 128] {
            assert!(bind(os, INTERRUPTS, KEYBOARD, notification).is_err());
        }
        assert_eq!(os.children(at(BADGED_BELL)), [connection_slot(KEYBOARD)]);
        // And what it knows of the line.
        let work = Some(Work::Unmask(KEYBOARD));
        assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(work));
        assert_eq!(bits_in(os, BELL), 0b110);
    });
}

/// "So one Thread can wait for several devices, and knows which of them called."
#[test]
fn two_devices_share_a_notification() {
    check_devices(|os| {
        let [driver, _, _] = driver_scene(os);
        copy_bell(os, SPARE, 1);
        copy_bell(os, SPARE + 1, 2);
        connect(os, KEYBOARD, SPARE);
        connect(os, NETWORK, SPARE + 1);
        assert!(os.interrupt(NETWORK));
        assert!(!os.interrupt(KEYBOARD));
        succeeds(os, driver, wait(BELL));
        assert_eq!(bits_of(os, driver), 3);
        // Each has its own `acknowledge`.
        let work = Some(Work::Unmask(NETWORK));
        assert_eq!(acknowledge(os, INTERRUPTS, NETWORK), Ok(work));
        assert!(os.interrupt(NETWORK));
        assert!(os.interrupt(KEYBOARD));
        assert_eq!(bits_in(os, BELL), 2);
        succeeds(os, driver, wait(BELL));
        let work = Some(Work::Unmask(KEYBOARD));
        assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(work));
        assert_eq!(bits_in(os, BELL), 1);
        // The end of one connection leaves the other.
        destroy(os, SPARE);
        assert!(os.interrupt(KEYBOARD));
        assert!(connection(os, NETWORK).is_some());
    });
}

/// A Notification whose last capability was a connection dies like others: it is dying
/// while a Thread waits there. An interrupt does not reach it any more.
#[test]
fn an_interrupt_does_not_reach_a_dying_notification() {
    check_devices(|os| {
        let [driver, client, _] = driver_scene(os);
        for ends_by_revoke in [false, true] {
            make(os, Kind::Notification, 1, SPARE);
            let bell = object_in(os, SPARE);
            connect(os, KEYBOARD, SPARE);
            waits(os, client, wait(SPARE));
            run(os, driver);
            if ends_by_revoke {
                destroy(os, SPARE);
            } else {
                assert_eq!(os.delete(own(SPARE)), Ok(()));
                assert_eq!(os.dying(), []);
                // A new connection takes the place of the last capability.
                connect(os, KEYBOARD, BELL);
                assert!(bind(os, INTERRUPTS, KEYBOARD, 0).is_ok());
            }
            assert_eq!(os.dying(), [bell]);
            assert!(!os.has_connection());
            assert!(os.interrupt(KEYBOARD));
            assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(None));
            assert_eq!(state(os, client), State::AwaitingSignal { at: bell });
            sweep_all(os);
            assert_eq!(result(os, client), Err(Error::Cancelled));
            assert_eq!(state(os, client), State::Ready);
        }
    });
}

/// As long as the connection exists, a Thread that waits is still woken, although nobody
/// has a capability for the Notification.
#[test]
fn a_connection_keeps_a_waiting_thread_reachable() {
    check_devices(|os| {
        let [driver, client, _] = driver_scene(os);
        make(os, Kind::Notification, 1, SPARE);
        assert_eq!(os.copy(own(SPARE), own(SPARE + 1), Rights::ALL, 8), Ok(()));
        connect(os, NETWORK, SPARE + 1);
        waits(os, client, wait(SPARE));
        run(os, driver);
        for slot in [SPARE, SPARE + 1] {
            assert_eq!(os.delete(own(slot)), Ok(()));
        }
        assert_eq!(os.dying(), []);
        assert!(os.interrupt(NETWORK));
        assert_eq!((bits_of(os, client), result(os, client)), (8, Ok(())));
        assert_eq!(state(os, client), State::Ready);
    });
}

/// AMBIGUOUS: the text does not say what a new `bind` does with an interrupt that nobody
/// has acknowledged. A driver starts with "`bind`, and serve the device once", and then
/// waits. If the kernel still waited for `acknowledge`, the driver would never hear of
/// the device. So a new connection starts as if nothing had come.
#[test]
fn a_new_connection_owes_no_acknowledge() {
    check_devices(|os| {
        driver_scene(os);
        for how in some(0..4) {
            make(os, Kind::Notification, 1, SPARE);
            connect(os, KEYBOARD, BELL);
            assert!(!os.interrupt(KEYBOARD));
            assert!(os.interrupt(KEYBOARD));
            match how {
                // Directly, after `bind` with 0, after a revoke, and after one that the
                // kernel has noticed.
                0 => {}
                1 => assert!(bind(os, INTERRUPTS, KEYBOARD, 0).is_ok()),
                _ => {
                    assert_eq!(os.revoke(own(BELL)), Ok(()));
                    if how == 3 {
                        assert!(os.interrupt(KEYBOARD));
                    }
                }
            }
            connect(os, KEYBOARD, SPARE);
            assert_eq!(bits_in(os, SPARE), 0);
            assert!(!os.interrupt(KEYBOARD));
            assert_eq!(bits_in(os, SPARE), 1);
            // Nothing has come again.
            assert_eq!(acknowledge(os, INTERRUPTS, KEYBOARD), Ok(None));
            destroy(os, SPARE);
        }
    });
}

/// "The kernel has a CapTable of its own […] which no program can name." So a program
/// that takes back everything it has does not lose it.
#[test]
fn the_kernels_table_stays() {
    check_devices(|os| {
        driver_scene(os);
        connect(os, KEYBOARD, BELL);
        for slot in [INTERRUPTS, PORTS, SMALL] {
            assert_eq!(os.revoke(own(slot)), Ok(()));
        }
        assert_eq!(os.cap(CONNECTIONS + 64).address, CONNECTIONS);
        assert!(!os.interrupt(KEYBOARD));
        assert_eq!(bits_in(os, BELL), 1);
    });
}
