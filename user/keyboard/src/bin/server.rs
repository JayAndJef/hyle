//! The program around the [keyboard server](keyboard). It needs a start page, which can have the
//! setting `layout`, the permission to offer `keyboard`, the ports 0x60 to 0x64, and the
//! interrupt 1. It ends only if something goes wrong, and writes the reason to the log.
//!
//! Its code is 1 if the root program has refused something, 2 if it lacks the ports or the
//! interrupt, 101 for a panic, and 102 for a wrong start page. A computer without the chip is no
//! reason to end: the server then has the keys of USB keyboards, and the screen works.
#![no_std]
#![no_main]

use core::convert::Infallible;

use abi::SlotName;
use keyboard::{Chip, KeyboardServer, Layout, Settings, set_up};
use protocol::keyboard::{FIRST_PORT, INTERRUPT, SERVICE};
use protocol::programs::{INTERRUPT_SLOTS, PORTS_SLOT};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::command!(main);

/// The port for the bytes of the keyboard, and for bytes to the chip.
const DATA: u64 = FIRST_PORT;

/// The port for commands. Reading it says how far the chip is.
const COMMAND: u64 = FIRST_PORT + 4;

/// The slot of the interrupt, which is the only one that this program has.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The chip of the computer.
struct Controller;

impl Controller {
    /// Reads a port. If that is not possible, it looks as if there were no chip.
    fn read_port(port: u64) -> u8 {
        let value = kernel::port_in(PORTS_SLOT, port, 1);
        value.map_or(0xff, |value| u8::try_from(value).unwrap_or(0xff))
    }
}

impl Chip for Controller {
    fn status(&mut self) -> u8 {
        Self::read_port(COMMAND)
    }

    fn read(&mut self) -> u8 {
        Self::read_port(DATA)
    }

    fn command(&mut self, command: u8) {
        // `status` has used the same capability right before, so this does not fail.
        let _ = kernel::port_out(PORTS_SLOT, COMMAND, 1, u64::from(command));
    }

    fn write(&mut self, byte: u8) {
        // As above.
        let _ = kernel::port_out(PORTS_SLOT, DATA, 1, u64::from(byte));
    }

    fn acknowledge(&mut self) {
        // It fails only if the computer has no such interrupt. Then nobody waits for one.
        let _ = kernel::acknowledge(INTERRUPT_SLOT, INTERRUPT);
    }
}

/// Why the server ends.
enum Reason {
    /// The root program has refused something, or has taken the Endpoint back.
    Refused(Failure),
    /// The kernel does not let this program use the interrupt.
    NoInterrupt(abi::Error),
}

impl<F: Into<Failure>> From<F> for Reason {
    fn from(failure: F) -> Self {
        Self::Refused(failure.into())
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let settings = Settings::read(words, |ignored| {
        runtime::println!("WARN keyboard: {ignored}");
    });
    if let Err(error) = kernel::port_in(PORTS_SLOT, COMMAND, 1) {
        runtime::println!("ERROR keyboard: it cannot use its ports: {error:?}");
        return 2;
    }
    let Err(reason) = serve(command, settings.layout);
    match reason {
        Reason::Refused(failure) => {
            runtime::println!("ERROR keyboard: {failure:?}");
            1
        }
        Reason::NoInterrupt(error) => {
            runtime::println!("ERROR keyboard: it cannot use its interrupt: {error:?}");
            2
        }
    }
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(command: &'static Command, layout: Layout) -> Result<Infallible, Reason> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let target = slots.take().ok_or(Error::LimitReached)?;
    let listener = slots.take().ok_or(Error::LimitReached)?;

    if let Err(problem) = set_up(&mut Controller) {
        runtime::println!("WARN keyboard: a PS/2 keyboard may not work: {problem}");
    }
    match kernel::bind(INTERRUPT_SLOT, INTERRUPT, notification.raw()) {
        Ok(()) => {}
        Err(abi::Error::InvalidInterrupt) => {
            runtime::println!(
                "WARN keyboard: no PS/2 keyboard works: this computer has no interrupt 1"
            );
        }
        Err(error) => return Err(Reason::NoInterrupt(error)),
    }
    let mut server = KeyboardServer::new(root, notification, listener, Controller, layout)?;

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, so one Reply is enough.
        replies: [reply],
        notification: Some(notification),
        // For the Notification of the client.
        target: Some(target),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
