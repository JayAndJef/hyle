//! Tests of the server for PCI Express that come from `docs/spec/pci.md` alone. They were written
//! before their author had read how the server searches and switches devices, so that a mistake in
//! reading the page does not appear twice.
//!
//! They send raw messages, so that the numbers of the page are checked too.
//!
//! | File | Has |
//! |---|---|
//! | `machine.rs` | A computer on paper, with its devices |
//! | `requests.rs` | Each request: its answer, its errors, and their order |
//! | `searches.rs` | Which devices the server finds, with bridges that lie |
//! | `drivers.rs` | Handing over, switching on and off, and drivers that end |
//! | `random.rs` | Any mix of all that, compared with a simple model |
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod drivers;
mod machine;
mod random;
mod requests;
mod searches;

use std::cell::{RefCell, RefMut};
use std::rc::Rc;

use pci::{Buses, PciServer};
use protocol::Message;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

use machine::{Bar, Function, Machine, Shared};

/// The number of the server as a program.
const SERVER: u64 = 5;
/// The number of `init`.
const INIT: u64 = 1;

// The labels, as the page lists them.
const DESCRIBE: u64 = 0xc_0000;
const NEXT_DEVICE: u64 = 0xc_0010;
const AREA: u64 = 0xc_0011;
const HAND_OVER: u64 = 0xc_0012;
const TAKE_BACK: u64 = 0xc_0013;
const READ_SETTING: u64 = 0xc_0014;
const SWITCH_ON: u64 = 0xc_0015;

// The errors, by their numbers in the protocol.
const UNKNOWN_OPERATION: u64 = 1;
const INVALID_ARGUMENT: u64 = 2;
const NOT_FOUND: u64 = 3;
const NOT_ALLOWED: u64 = 4;
const ALREADY_EXISTS: u64 = 5;
const LIMIT_REACHED: u64 = 6;
const GONE: u64 = 8;
const NO_MESSAGES: u64 = 100;

/// The place of the virtio disk in the example of the page.
const DISK: u16 = 3 << 3;

/// The label and the words of an answer.
type Answer = (u64, [u64; 4]);

/// The answer for success, with these words.
fn success<const N: usize>(words: [u64; N]) -> Answer {
    let mut all = [0; 4];
    all[..N].copy_from_slice(&words);
    (0, all)
}

/// The answer for an error. Word 1 is 0 for all but `InvalidArgument`.
fn failure(error: u64) -> Answer {
    (error, [0; 4])
}

/// `InvalidArgument` with this number in word 1.
fn wrong(word: u64) -> Answer {
    (INVALID_ARGUMENT, [word, 0, 0, 0])
}

/// The server, the root program and the computer.
struct World<'a> {
    root: &'a StandIn<RootStandIn>,
    server: StandIn<PciServer<Shared, Client<'a, RootStandIn>>, 1>,
    machine: Shared,
}

impl<'a> World<'a> {
    /// Starts the server on a computer with these devices, whose area has 256 buses.
    fn new(
        root: &'a StandIn<RootStandIn>,
        functions: impl IntoIterator<Item = (u16, Function)>,
    ) -> Self {
        Self::with_buses(root, functions, (0, 256))
    }

    /// The same, but the area has other buses: the first one, and how many.
    fn with_buses(
        root: &'a StandIn<RootStandIn>,
        functions: impl IntoIterator<Item = (u16, Function)>,
        (first, count): (u8, u16),
    ) -> Self {
        let machine = Machine {
            functions: functions.into_iter().collect(),
            first_bus: first.into(),
            bus_count: count,
            ..Machine::default()
        };
        Self::with_machine(root, machine)
    }

    /// The same, for any computer.
    fn with_machine(root: &'a StandIn<RootStandIn>, machine: Machine) -> Self {
        let first = u8::try_from(machine.first_bus).unwrap();
        let count = machine.bus_count;
        let machine = Shared(Rc::new(RefCell::new(machine)));
        let calls = Root::with_calls(root.client(SERVER));
        let buses = Some(Buses { first, count });
        let notification = root.notification();
        let server = PciServer::new(calls, notification, machine.clone(), buses, drop).unwrap();
        assert_eq!(machine.0.borrow().writes, 0, "a search changes nothing");
        Self {
            root,
            server: StandIn::with_replies(server),
            machine,
        }
    }

    /// Sends a request and returns the answer.
    fn ask<const N: usize>(&self, program: u64, label: u64, words: [u64; N]) -> Answer {
        let mut all = [0; 4];
        all[..N].copy_from_slice(&words);
        let mut machine = self.machine.0.borrow_mut();
        machine.reads = 0;
        machine.writes = 0;
        machine.waited = 0;
        drop(machine);
        let message = Message {
            label,
            words: all,
            capability: None,
        };
        let answer = self.server.message(program, message).unwrap();
        assert_eq!(answer.capability, None);
        (answer.label, answer.words)
    }

    /// Ends a program, and lets the server hear of it.
    fn end(&self, program: u64) {
        self.root.end(program);
        self.server.signal(1);
    }

    /// Returns the computer.
    fn machine(&self) -> RefMut<'_, Machine> {
        self.machine.0.borrow_mut()
    }

    /// Returns a copy of a device as it is now.
    fn function(&self, place: u16) -> Function {
        self.machine().functions[&place].clone()
    }

    /// Goes through the list as `init` does, and returns all places.
    fn places(&self) -> Vec<u16> {
        let mut places = Vec::new();
        let mut from = 0;
        while from <= 0xffff {
            let (label, [is_there, place, _, _]) = self.ask(INIT, NEXT_DEVICE, [from]);
            assert_eq!(label, 0);
            if is_there == 0 {
                break;
            }
            assert!(place >= from);
            places.push(u16::try_from(place).unwrap());
            from = place + 1;
        }
        places
    }
}

/// The disk from the example of the page. The firmware has switched its registers on.
fn disk() -> Function {
    Function::new(0x1af4, 0x1042, 0x01_0000)
        .with_command(machine::MEMORY)
        .with_bar(1, Bar::Short(0xfebd_1000, 4_096))
        .with_bar(4, Bar::Long(0xc000_0000, 16_384))
        .with_messages(0x98, 0x40, 2)
        .with_express(0x40, 0)
}

/// Any device that is neither a disk nor a bridge.
fn card() -> Function {
    Function::new(0x10ec, 0x8139, 0x02_0000)
        .with_bar(0, Bar::Short(0xfe00_0000, 256))
        .with_messages(0x50, 0, 1)
}

/// The computer of the example.
fn example() -> [(u16, Function); 2] {
    [(0, Function::host()), (DISK, disk())]
}

#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, example());
    let first = success([1, 0, 0x29c0_8086, 0x06_0000]);
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [0]), first);
    let second = success([1, 0x18, 0x1042_1af4, 0x01_0000]);
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [1]), second);
    assert_eq!(world.ask(INIT, NEXT_DEVICE, [0x19]), success([0]));
    for number in 0..6 {
        let (label, [address, size, ..]) = world.ask(INIT, AREA, [0x18, number]);
        assert_eq!(label, 0);
        match number {
            1 => assert_eq!((address, size), (0xfebd_1000, 4_096)),
            4 => assert_eq!((address, size), (0xc000_0000, 16_384)),
            _ => assert_eq!(size, 0),
        }
    }
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 7]), success([]));
    assert_eq!(world.ask(7, READ_SETTING, [0, 2]), success([0x1af4]));
    assert_eq!(world.ask(7, SWITCH_ON, []), success([]));
    assert!(world.function(DISK).sends_messages());
    world.end(7);
    assert!(world.function(DISK).is_off());
    assert_eq!(world.ask(INIT, TAKE_BACK, [0x18]), success([]));
    assert_eq!(world.ask(INIT, HAND_OVER, [0x18, 8]), success([]));
    assert_eq!(world.ask(8, READ_SETTING, [2, 2]), success([0x1042]));
}
