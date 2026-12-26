//! Tests of `switch_on` in both ways: with one message in the settings of a device (MSI), and
//! with a table among its registers (MSI-X). They come from `docs/spec/pci.md` alone, and were
//! written before their author had read how the server does it.
//!
//! | File | Has |
//! |---|---|
//! | `paper.rs` | Devices that can send messages in every way there is, and that look at each write |
//! | `random.rs` | Any mix of requests and ends of drivers, compared with a simple model |
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod paper;
mod random;

use pci::{Buses, PciServer};
use protocol::Message;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

use paper::{Device, KINDS, Kind, Paper};

/// The number of the server as a program.
const SERVER: u64 = 5;
/// The number of `init`.
const INIT: u64 = 1;
/// The number of the driver.
const USB: u64 = 7;

// The labels, as the page lists them.
const HAND_OVER: u64 = 0xc_0012;
const TAKE_BACK: u64 = 0xc_0013;
const SWITCH_ON: u64 = 0xc_0015;

/// The place of the controller.
const PLACE: u16 = 0x14 << 3;

/// A message as the root program names it on a computer without a unit that translates it.
const MESSAGE: (u64, u32) = (0xfee0_1000, 0x91);
/// Another one, in which every byte is different.
const OTHER: (u64, u32) = (0xfee1_2344, 0xabcd);
/// One that needs 64 bits.
const HIGH: (u64, u32) = (0x0012_3456_89ab_cdec, 0x4142);

/// The label and the words of an answer.
type Answer = (u64, [u64; 4]);

const SUCCESS: Answer = (0, [0; 4]);
const NOT_ALLOWED: Answer = (4, [0; 4]);
const NO_MESSAGES: Answer = (100, [0; 4]);

/// `InvalidArgument` with this number in word 1.
const fn wrong(word: u64) -> Answer {
    (2, [word, 0, 0, 0])
}

/// The server, the root program and the devices.
struct World<'a> {
    root: &'a StandIn<RootStandIn>,
    server: StandIn<PciServer<Paper, Client<'a, RootStandIn>>, 1>,
    paper: Paper,
}

impl<'a> World<'a> {
    fn new(
        root: &'a StandIn<RootStandIn>,
        devices: impl IntoIterator<Item = (u16, Device)>,
    ) -> Self {
        let paper = Paper::default();
        paper.0.borrow_mut().extend(devices);
        let calls = Root::with_calls(root.client(SERVER));
        let buses = Some(Buses { first: 0, count: 1 });
        let server = PciServer::new(calls, root.notification(), paper.clone(), buses, drop);
        Self {
            root,
            server: StandIn::with_replies(server.unwrap()),
            paper,
        }
    }

    /// Starts with one controller, which belongs to the driver already.
    fn with(root: &'a StandIn<RootStandIn>, device: Device) -> Self {
        let world = Self::new(root, [(PLACE, device)]);
        world.hand_over(USB);
        world
    }

    fn ask(&self, program: u64, label: u64, words: [u64; 4]) -> Answer {
        let message = Message {
            label,
            words,
            capability: None,
        };
        let answer = self.server.message(program, message).unwrap();
        (answer.label, answer.words)
    }

    /// Gives the controller to a driver. Whatever the firmware has left is off then.
    fn hand_over(&self, driver: u64) {
        let answer = self.ask(INIT, HAND_OVER, [PLACE.into(), driver, 0, 0]);
        assert_eq!(answer, SUCCESS);
        let device = self.device();
        assert!(device.is_off() && device.answers(), "{device:x?}");
    }

    /// The driver asks for this message. The device may send it from then on, and the one before
    /// until the answer.
    fn switch_on(&self, (address, value): (u64, u32)) -> Answer {
        self.allow(|allowed| allowed.push((address, value)));
        let answer = self.ask(USB, SWITCH_ON, [address, value.into(), 0, 0]);
        self.allow(|allowed| {
            if answer == SUCCESS {
                allowed.drain(..allowed.len() - 1);
            } else {
                allowed.pop();
            }
        });
        answer
    }

    /// Changes which messages the controller may send.
    fn allow(&self, change: impl FnOnce(&mut Vec<(u64, u32)>)) {
        let mut devices = self.paper.0.borrow_mut();
        change(&mut devices.get_mut(&PLACE).unwrap().allowed);
    }

    /// Returns the controller as it is now.
    fn device(&self) -> Device {
        self.paper.0.borrow()[&PLACE].clone()
    }
}

/// Checks that the controller sends exactly this message, and nothing in any other way.
#[track_caller]
fn check_message(device: &Device, (address, value): (u64, u32)) {
    assert_eq!(device.message(), Some((address, value, 1)), "{device:x?}");
    assert!(device.uses_ram() && device.answers());
    assert!(!device.uses_table() && !device.uses_line());
}

/// "Not 0 | MSI | The server, because this address and this value belong into the settings. The
/// device sends only this one message."
#[test]
fn one_message_from_the_settings() {
    for kind in KINDS {
        for (has_table, was_on) in [(false, false), (false, true), (true, false), (true, true)] {
            let root = StandIn::root();
            let world = World::with(&root, Device::new(Some(kind), has_table, was_on));
            assert_eq!(world.switch_on(MESSAGE), SUCCESS, "{kind:?}");
            check_message(&world.device(), MESSAGE);
        }
    }
}

/// "Doing it again changes the message, and nothing else." The controller can interrupt at any
/// moment, so there must never be a mixture of two messages.
#[test]
fn another_message() {
    for kind in KINDS {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(Some(kind), true, false));
        let highest = (0xffff_fffc, 0xffff);
        let lowest = (4, 0);
        for message in [MESSAGE, OTHER, OTHER, highest, lowest, MESSAGE] {
            assert_eq!(world.switch_on(message), SUCCESS, "{kind:?}");
            check_message(&world.device(), message);
        }
        let once = world.device().all();
        assert_eq!(world.switch_on(MESSAGE), SUCCESS);
        assert_eq!(world.device().all(), once);
    }
}

/// "It is above 2^32 − 1, but the device takes only 32 bits: 1."
#[test]
fn addresses_with_64_bits() {
    for kind in KINDS {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(Some(kind), true, false));
        let highest = (u64::MAX - 3, 1);
        let first = (1 << 32, 0x91);
        if kind.is_long {
            // Afterwards, the upper half must become 0 again.
            for message in [HIGH, MESSAGE, first, highest, OTHER] {
                assert_eq!(world.switch_on(message), SUCCESS);
                check_message(&world.device(), message);
            }
            continue;
        }
        let before = world.device().all();
        for message in [HIGH, first, highest] {
            assert_eq!(world.switch_on(message), wrong(1), "{kind:?}");
        }
        // It stays off, and later as it was.
        assert_eq!(world.device().all(), before);
        assert_eq!(world.switch_on(OTHER), SUCCESS);
        let before = world.device().all();
        for message in [HIGH, first, highest] {
            assert_eq!(world.switch_on(message), wrong(1), "{kind:?}");
        }
        assert_eq!(world.device().all(), before);
        check_message(&world.device(), OTHER);
    }
}

/// "The server switches the other way off." A driver can change its mind in both directions.
#[test]
fn from_one_way_to_the_other() {
    for kind in KINDS {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(Some(kind), true, true));
        for _ in 0..3 {
            assert_eq!(world.switch_on((0, 0)), SUCCESS);
            let device = world.device();
            assert!(device.uses_table() && device.answers(), "{kind:?}");
            assert!(device.message().is_none() && !device.uses_line());
            assert_eq!(world.switch_on(MESSAGE), SUCCESS);
            check_message(&world.device(), MESSAGE);
        }
    }
}

/// "The device does not have this way: `NoMessages`. Then it stays as it was."
#[test]
fn a_controller_without_the_way_that_the_driver_wants() {
    for kind in KINDS {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(Some(kind), false, false));
        let off = world.device().all();
        assert_eq!(world.switch_on((0, 0)), NO_MESSAGES, "{kind:?}");
        assert_eq!(world.device().all(), off);
        assert_eq!(world.switch_on(MESSAGE), SUCCESS);
        let on = world.device().all();
        assert_eq!(world.switch_on((0, 0)), NO_MESSAGES, "{kind:?}");
        assert_eq!(world.device().all(), on);
        check_message(&world.device(), MESSAGE);
    }
    let root = StandIn::root();
    let world = World::with(&root, Device::new(None, true, false));
    let off = world.device().all();
    assert_eq!(world.switch_on(MESSAGE), NO_MESSAGES);
    // It takes no address at all, so this one is not too high for it.
    assert_eq!(world.switch_on(HIGH), NO_MESSAGES);
    assert_eq!(world.device().all(), off);
    assert_eq!(world.switch_on((0, 0)), SUCCESS);
    let on = world.device().all();
    assert_eq!(world.switch_on(MESSAGE), NO_MESSAGES);
    assert_eq!(world.device().all(), on);
    assert!(world.device().uses_table());
}

#[test]
fn a_controller_without_messages() {
    for was_on in [false, true] {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(None, false, was_on));
        let before = world.device().all();
        for message in [(0, 0), MESSAGE, HIGH] {
            assert_eq!(world.switch_on(message), NO_MESSAGES);
        }
        assert_eq!(world.device().all(), before);
        assert!(world.device().is_off());
    }
}

/// "A device can hold its message back with a bit in its settings, and the server clears that
/// bit", also when it was on already.
#[test]
fn messages_that_are_held_back() {
    for kind in KINDS {
        let root = StandIn::root();
        let world = World::with(&root, Device::new(Some(kind), true, false));
        let hold_back = || {
            let mut devices = world.paper.0.borrow_mut();
            devices.get_mut(&PLACE).unwrap().hold_back();
        };
        for _ in 0..2 {
            hold_back();
            assert_eq!(world.switch_on(OTHER), SUCCESS);
            check_message(&world.device(), OTHER);
        }
        for _ in 0..2 {
            hold_back();
            assert_eq!(world.switch_on((0, 0)), SUCCESS);
            assert!(world.device().uses_table(), "{kind:?}");
        }
    }
}

/// The driver ends, or `init` takes the device back. The next driver can choose anew.
#[test]
fn the_message_ends_with_the_driver() {
    for kind in KINDS {
        for ends in [false, true] {
            let root = StandIn::root();
            let world = World::with(&root, Device::new(Some(kind), true, false));
            assert_eq!(world.switch_on(MESSAGE), SUCCESS);
            if ends {
                world.root.end(USB);
                world.server.signal(1);
                assert!(world.device().is_off(), "{kind:?}");
            }
            world.allow(Vec::clear);
            let answer = world.ask(INIT, TAKE_BACK, [PLACE.into(), 0, 0, 0]);
            assert_eq!(answer, SUCCESS);
            assert!(world.device().is_off(), "{kind:?}");
            let next = USB + 1;
            world.hand_over(next);
            // The message of the first driver must not come again.
            assert_eq!(world.ask(next, SWITCH_ON, [0; 4]), SUCCESS);
            assert!(world.device().uses_table());
            // The first one has no device any more.
            let words = [MESSAGE.0, MESSAGE.1.into(), 0, 0];
            assert_eq!(world.ask(USB, SWITCH_ON, words), NOT_ALLOWED);
        }
    }
}

/// "Errors, in order: the address is no multiple of 4: `InvalidArgument` with 1. … The value is
/// above 65,535, or not 0 without an address: 2." And: "`NotAllowed` for the wrong caller comes
/// after those of wrong arguments, and before all others."
#[test]
fn the_errors_and_their_order() {
    let root = StandIn::root();
    let world = World::with(&root, Device::new(None, false, false));
    let before = world.device();
    for program in [USB, USB + 1, INIT] {
        for (words, expected) in [
            ([1, 0, 1, 0], wrong(0)),
            ([1, 0, 0, 1], wrong(0)),
            ([1, 0x1_0000, 0, 0], wrong(1)),
            ([0xfee0_1002, 0x91, 0, 0], wrong(1)),
            ([0xfee0_1000, 0x1_0000, 0, 0], wrong(2)),
            ([0xfee0_1000, 1 << 32 | 0x91, 0, 0], wrong(2)),
            ([0, 1, 0, 0], wrong(2)),
        ] {
            assert_eq!(world.ask(program, SWITCH_ON, words), expected);
        }
        let last = if program == USB {
            NO_MESSAGES
        } else {
            NOT_ALLOWED
        };
        for words in [[0, 0], [0xfee0_1000, 0xffff], [1 << 32, 0]] {
            let words = [words[0], words[1], 0, 0];
            assert_eq!(world.ask(program, SWITCH_ON, words), last);
        }
    }
    assert_eq!(world.device().all(), before.all());
    assert_eq!(world.device().writes, before.writes);
}

/// A controller can be pulled out of a laptop with its dock. Then every setting reads as ones.
#[test]
fn a_controller_that_has_disappeared() {
    for kind in KINDS {
        for is_on in [false, true] {
            let root = StandIn::root();
            let world = World::with(&root, Device::new(Some(kind), true, false));
            if is_on {
                assert_eq!(world.switch_on(MESSAGE), SUCCESS);
            }
            world
                .paper
                .0
                .borrow_mut()
                .get_mut(&PLACE)
                .unwrap()
                .disappear();
            for message in [MESSAGE, (0, 0)] {
                assert_eq!(world.switch_on(message), NO_MESSAGES);
            }
        }
    }
}

/// The other devices of the computer notice nothing.
#[test]
fn only_the_device_of_the_caller_changes() {
    let kind: Kind = KINDS[7];
    let root = StandIn::root();
    let places = [PLACE - 8, PLACE - 1, PLACE, PLACE + 1, PLACE + 8];
    let devices = places.map(|place| (place, Device::new(Some(kind), true, true)));
    let before = Device::new(Some(kind), true, true).all();
    let world = World::new(&root, devices);
    world.hand_over(USB);
    assert_eq!(world.switch_on(MESSAGE), SUCCESS);
    check_message(&world.device(), MESSAGE);
    for place in places {
        let device = world.paper.0.borrow()[&place].clone();
        assert_eq!(device.all() == before, place != PLACE, "{place:#x}");
    }
}
