//! Tests of the operation `key`, with which the drivers for USB tell the keyboard server what
//! happens on their keyboards. They come from `docs/spec/keyboard.md` alone, and were written
//! before their author had read how the server does it.
//!
//! | File | Has |
//! |---|---|
//! | `same.rs` | Every key of the page, with every layout, against the same key of a PS/2 keyboard |
//! | `callers.rs` | Several drivers at once, drivers that end, and the errors |
//! | `random.rs` | Any mix of all that, compared with a simple model |
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod callers;
mod random;
mod same;

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::rc::Rc;

use abi::SlotName;
use keyboard::{Chip, KeyboardServer, Layout};
use protocol::Failure;
use protocol::keyboard::{Answer, Key, Request};
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

/// The number of the server as a program.
const SERVER: u64 = 7;
/// The number of the screen server, which gets the keys.
const SCREEN: u64 = 12;
/// The number of the first driver for USB.
const USB: u64 = 20;
/// The slot in which the server keeps the Notification of the screen server.
const LISTENER: SlotName = SlotName::own(20);

/// The bits of a key.
const SHIFT: u64 = 1 << 32;
const CTRL: u64 = 1 << 33;
const ALT: u64 = 1 << 34;

/// The numbers of the keys that can be held down, from "HID Usage Tables", page 7.
const LEFT_CTRL: u8 = 0xe0;
const LEFT_SHIFT: u8 = 0xe1;
const LEFT_ALT: u8 = 0xe2;
const LEFT_WINDOWS: u8 = 0xe3;
const RIGHT_CTRL: u8 = 0xe4;
const RIGHT_SHIFT: u8 = 0xe5;
const RIGHT_ALT: u8 = 0xe6;
const RIGHT_WINDOWS: u8 = 0xe7;
const CAPS_LOCK: u8 = 0x39;
/// The key that has `a` on an American keyboard.
const A: u8 = 0x04;

/// What the chip of a PS/2 keyboard has.
#[derive(Debug, Default)]
struct Wire {
    /// The bytes that nobody has read.
    bytes: VecDeque<u8>,
    /// There is no chip, so every port reads as 0xff.
    is_missing: bool,
}

/// The chip, for the server and for the test.
#[derive(Clone, Debug, Default)]
struct Paper(Rc<RefCell<Wire>>);

impl Paper {
    fn wire(&self) -> RefMut<'_, Wire> {
        self.0.borrow_mut()
    }
}

impl Chip for Paper {
    fn status(&mut self) -> u8 {
        let wire = self.wire();
        if wire.is_missing {
            0xff
        } else {
            // The system flag is always set, and bit 0 says that there is a byte.
            4 | u8::from(!wire.bytes.is_empty())
        }
    }

    fn read(&mut self) -> u8 {
        self.wire().bytes.pop_front().unwrap_or(0xff)
    }

    fn command(&mut self, command: u8) {
        panic!("nobody sets the chip up here, but it got the command {command:#x}");
    }

    fn write(&mut self, byte: u8) {
        panic!("nobody sets the chip up here, but it got the byte {byte:#x}");
    }

    fn acknowledge(&mut self) {}
}

/// The server, the root program and the chip.
struct World<'a> {
    root: &'a StandIn<RootStandIn>,
    server: StandIn<KeyboardServer<Paper, Client<'a, RootStandIn>>>,
    chip: Paper,
}

impl<'a> World<'a> {
    /// Starts the server on a computer with a PS/2 keyboard, or without its chip.
    fn new(root: &'a StandIn<RootStandIn>, layout: Layout, has_chip: bool) -> Self {
        let chip = Paper::default();
        chip.wire().is_missing = !has_chip;
        let calls = Root::with_calls(root.client(SERVER));
        let server =
            KeyboardServer::new(calls, root.notification(), LISTENER, chip.clone(), layout);
        Self {
            root,
            server: StandIn::new(server.unwrap()),
            chip,
        }
    }

    /// The screen server asks for a signal. Returns its Notification.
    fn listen(&self) -> SlotName {
        let notification = self.server.notification();
        let answer = self
            .server
            .client(SCREEN)
            .ask(Request::Listen { notification });
        assert_eq!(answer, Ok(Answer::Listen));
        notification
    }

    /// Returns all keys that the screen server gets.
    fn keys(&self) -> Vec<u64> {
        let next = || match self.server.client(SCREEN).ask(Request::NextKey) {
            Ok(Answer::NextKey { key }) => key,
            other => panic!("a wrong answer: {other:?}"),
        };
        std::iter::from_fn(next).map(Key::number).collect()
    }

    /// A driver says that a key was pressed or let go.
    fn key(&self, driver: u64, usage: u8, is_down: bool) -> Result<(), Failure> {
        let answer = self
            .server
            .client(driver)
            .ask(Request::Key { usage, is_down })?;
        assert_eq!(answer, Answer::Key);
        Ok(())
    }

    /// A driver says that these keys were pressed, one after the other.
    fn press(&self, driver: u64, usages: &[u8]) {
        for usage in usages {
            assert_eq!(self.key(driver, *usage, true), Ok(()), "{usage:#x}");
        }
    }

    /// A driver says that these keys were let go.
    fn let_go(&self, driver: u64, usages: &[u8]) {
        for usage in usages {
            assert_eq!(self.key(driver, *usage, false), Ok(()), "{usage:#x}");
        }
    }

    /// The PS/2 keyboard sends bytes, and the chip interrupts.
    fn send(&self, bytes: &[u8]) {
        for byte in bytes {
            self.chip.wire().bytes.push_back(*byte);
            self.server.signal(1);
        }
    }

    /// Programs end, and the server hears of it once.
    fn end(&self, programs: &[u64]) {
        for program in programs {
            self.root.end(*program);
        }
        self.server.signal(1);
    }
}

/// Returns the numbers of characters.
fn numbers(text: &str) -> Vec<u64> {
    text.chars().map(u64::from).collect()
}

/// The steps 6 to 8 of the example of the page.
#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    assert_eq!(world.server.signals(notification), 1);
    assert_eq!(world.keys(), []);
    world.press(USB, &[0xe1, 0x04]);
    assert_eq!(world.server.signals(notification), 2);
    assert_eq!(world.keys(), [0x1_0000_0041]);
}
