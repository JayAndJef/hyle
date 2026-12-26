//! Tests of the keyboard server on any system. The stand-ins take the place of the kernel and of
//! the root program, and [`Imitation`] that of the chip.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod chip;
mod keys;
mod layouts;
mod requests;
mod usb;

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::rc::Rc;

use abi::SlotName;
use keyboard::{Chip, KeyboardServer, Layout};
use protocol::Failure;
use protocol::keyboard::{Answer, Key, Request};
use runtime::root::{Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program.
const SERVER: u64 = 7;

/// The slot in which the server keeps the Notification of its client.
const LISTENER: SlotName = SlotName::own(20);

/// How a chip misbehaves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fault {
    /// It does not.
    #[default]
    None,
    /// There is none, so every port returns 0xff.
    Missing,
    /// It is never ready for a command.
    AlwaysBusy,
    /// It always has a byte.
    AlwaysFull,
    /// It carries out no command.
    Silent,
}

/// What the kernel knows about the interrupt, as `docs/spec/devices.md` says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Line {
    /// The next interrupt gives a signal.
    #[default]
    Ready,
    /// It has given one, and waits for `acknowledge`.
    Signalled,
    /// Another one has come meanwhile. The signal for it follows after `acknowledge`.
    Again,
}

/// A chip on paper, with a keyboard, a mouse, and the kernel's part of the interrupt.
#[derive(Debug, Default)]
struct Machine {
    /// How it misbehaves.
    fault: Fault,
    /// Its configuration.
    configuration: u8,
    /// The command that waits for a byte.
    expects: Option<u8>,
    /// The byte that can be read, and whether it is from the mouse.
    output: Option<(u8, bool)>,
    /// What the devices send next.
    coming: VecDeque<(u8, bool)>,
    /// What arrives only when somebody has looked and found nothing.
    late: VecDeque<u8>,
    /// How often it says that it is busy after each command.
    delay: u32,
    /// How often it still says so.
    busy: u32,
    /// The bytes that have gone to the keyboard.
    to_keyboard: Vec<u8>,
    /// How often anybody has looked at the status.
    looks: u64,
    /// The kernel's part.
    line: Line,
    /// Whether the server has a signal that it has not received.
    signal: bool,
}

impl Machine {
    /// Puts the next byte where it can be read, which interrupts.
    fn advance(&mut self) {
        // Bits 4 and 5 turn the ports off, and the devices keep their bytes.
        let is_off = |mouse| self.configuration & (if mouse { 1 << 5 } else { 1 << 4 }) != 0;
        if self.output.is_none()
            && let Some(position) = self.coming.iter().position(|(_, mouse)| !is_off(*mouse))
            && let Some((byte, mouse)) = self.coming.remove(position)
        {
            self.output = Some((byte, mouse));
            if !mouse && self.configuration & 1 != 0 {
                self.interrupt();
            }
        }
    }

    /// The line has changed.
    fn interrupt(&mut self) {
        match self.line {
            Line::Ready => {
                self.line = Line::Signalled;
                self.signal = true;
            }
            Line::Signalled | Line::Again => self.line = Line::Again,
        }
    }
}

/// The test looks at the same chip that the server uses.
#[derive(Clone, Default)]
struct Imitation(Rc<RefCell<Machine>>);

impl Imitation {
    /// A chip that is set up already, as the server expects it.
    fn ready() -> Self {
        let chip = Self::default();
        chip.machine().configuration = 0x65;
        chip
    }

    /// Returns what is inside.
    fn machine(&self) -> RefMut<'_, Machine> {
        self.0.borrow_mut()
    }

    /// The keyboard sends bytes.
    fn send(&self, bytes: &[u8]) {
        let mut machine = self.machine();
        machine
            .coming
            .extend(bytes.iter().map(|byte| (*byte, false)));
        machine.advance();
    }
}

impl Chip for Imitation {
    fn status(&mut self) -> u8 {
        let mut machine = self.machine();
        machine.looks += 1;
        if machine.fault == Fault::Missing {
            return 0xff;
        }
        let is_busy = machine.busy > 0 || machine.fault == Fault::AlwaysBusy;
        machine.busy = machine.busy.saturating_sub(1);
        // The system flag is always set.
        let mut status = 1 << 2 | u8::from(is_busy) << 1;
        if machine.fault == Fault::AlwaysFull {
            return status | 1;
        }
        match machine.output {
            Some((_, mouse)) => status |= 1 | u8::from(mouse) << 5,
            None => {
                // It arrives right after this look.
                if let Some(byte) = machine.late.pop_front() {
                    machine.coming.push_back((byte, false));
                    machine.advance();
                }
            }
        }
        status
    }

    fn read(&mut self) -> u8 {
        let mut machine = self.machine();
        match machine.fault {
            Fault::Missing => return 0xff,
            Fault::AlwaysFull => return 0x1e,
            _ => {}
        }
        let byte = machine.output.take();
        machine.advance();
        byte.unwrap().0
    }

    fn command(&mut self, command: u8) {
        let mut machine = self.machine();
        assert_eq!(machine.busy, 0, "nobody has looked whether it is busy");
        machine.busy = machine.delay;
        if matches!(machine.fault, Fault::Missing | Fault::Silent) {
            return;
        }
        match command {
            0x20 => {
                assert_eq!(machine.output, None, "the answer would get lost");
                machine.output = Some((machine.configuration, false));
            }
            0x60 => machine.expects = Some(command),
            0xa7 => machine.configuration |= 1 << 5,
            0xad => machine.configuration |= 1 << 4,
            0xae => {
                machine.configuration &= !(1 << 4);
                machine.advance();
            }
            _ => panic!("the chip does not know the command {command:#x}"),
        }
    }

    fn write(&mut self, byte: u8) {
        let mut machine = self.machine();
        assert_eq!(machine.busy, 0, "nobody has looked whether it is busy");
        machine.busy = machine.delay;
        if machine.expects.take().is_some() {
            machine.configuration = byte;
        } else {
            machine.to_keyboard.push(byte);
            // The keyboard says that it has understood.
            machine.coming.push_back((0xfa, false));
        }
        machine.advance();
    }

    fn acknowledge(&mut self) {
        let mut machine = self.machine();
        if machine.line == Line::Again {
            machine.line = Line::Signalled;
            machine.signal = true;
        } else {
            machine.line = Line::Ready;
        }
    }
}

/// A server that a test can use, with calls of the type `C`.
type Tested<C> = StandIn<KeyboardServer<Imitation, C>>;

/// Starts the server as a client of the root program, with the layout that is built in.
fn start<'a>(root: &'a StandIn<RootStandIn>, chip: &Imitation) -> Tested<impl RootCalls + use<'a>> {
    start_with(root, chip, Layout::default())
}

/// Does the same with any layout.
fn start_with<'a>(
    root: &'a StandIn<RootStandIn>,
    chip: &Imitation,
    layout: Layout,
) -> Tested<impl RootCalls + use<'a>> {
    let calls = Root::with_calls(root.client(SERVER));
    let server = KeyboardServer::new(calls, root.notification(), LISTENER, chip.clone(), layout);
    StandIn::new(server.unwrap())
}

/// Lets the server receive the signals of the chip. Returns how many there were.
fn run<C: RootCalls>(server: &Tested<C>, chip: &Imitation) -> u32 {
    let mut count = 0;
    while std::mem::take(&mut chip.machine().signal) {
        server.signal(1);
        count += 1;
        assert!(count < 10_000, "the signals do not end");
    }
    count
}

/// Makes a program the client, and returns its Notification.
fn listen<C: RootCalls>(server: &Tested<C>, client: u64) -> SlotName {
    let notification = server.notification();
    let answer = server.client(client).ask(Request::Listen { notification });
    assert_eq!(answer, Ok(Answer::Listen));
    notification
}

/// Asks for a key.
fn next_key<C: RootCalls>(server: &Tested<C>, client: u64) -> Result<Option<Key>, Failure> {
    match server.client(client).ask(Request::NextKey)? {
        Answer::NextKey { key } => Ok(key),
        other => panic!("a wrong answer: {other:?}"),
    }
}

/// Asks for keys until there is none, and returns their numbers.
fn all_keys<C: RootCalls>(server: &Tested<C>, client: u64) -> Vec<u64> {
    std::iter::from_fn(|| next_key(server, client).unwrap())
        .map(Key::number)
        .collect()
}
