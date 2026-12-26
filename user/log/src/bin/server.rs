//! The program around the [log server](log). It needs the permission to offer `log`, and the
//! ports of the serial port in slot 2. The old lines take 16 Pages, and each buffer one more. It ends only if something goes wrong.
//!
//! It cannot print what that was, because it is the one that prints. Only its code tells:
//! 1 if the root program has refused something, 2 if it has no ports, and 101 for a panic.
#![no_std]
#![no_main]

use log::{LogServer, Port};
use protocol::log::{FIRST_PORT, SERVICE};
use protocol::programs::PORTS_SLOT;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// The port that takes the bytes to send. The kernel has set up the device.
const DATA: u64 = FIRST_PORT;

/// The port that says how far the device is.
const STATUS: u64 = FIRST_PORT + 5;

/// The bit of [`STATUS`] that says that the device can take a byte.
const CAN_TAKE: u64 = 1 << 5;

/// The first serial port of the computer.
struct Serial;

impl Port for Serial {
    fn can_take(&mut self) -> bool {
        kernel::port_in(PORTS_SLOT, STATUS, 1).is_ok_and(|status| status & CAN_TAKE != 0)
    }

    fn send(&mut self, byte: u8) {
        // `can_take` has used the same capability right before, so this does not fail.
        let _ = kernel::port_out(PORTS_SLOT, DATA, 1, u64::from(byte));
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(_argument: u64) -> u64 {
    if kernel::port_in(PORTS_SLOT, STATUS, 1).is_err() {
        return 2;
    }
    // Nobody could read the reason.
    let Err(_) = serve();
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let mut server = LogServer::new(root, notification, Serial)?;

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, so one Reply is enough.
        replies: [reply],
        notification: Some(notification),
        // None of its requests brings a capability.
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
