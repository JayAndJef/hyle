//! The program around the [power server](power). It needs the permission to offer `power`, and
//! its port in slot 2. It ends only if something goes wrong, and writes the reason to the log.
//! Its code is 1 then, or 2 if it has no port.
#![no_std]
#![no_main]

use power::{Device, PowerServer};
use protocol::power::{PORT, SERVICE};
use protocol::programs::PORTS_SLOT;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// The port of the computer that restarts it.
struct Port;

impl Device for Port {
    fn write(&mut self, value: u8) {
        // `main` has tried the port. So this does not fail.
        let _ = kernel::port_out(PORTS_SLOT, PORT, 1, u64::from(value));
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(_argument: u64) -> u64 {
    if kernel::port_in(PORTS_SLOT, PORT, 1).is_err() {
        runtime::println!("ERROR power: no port");
        return 2;
    }
    let Err(failure) = serve();
    runtime::println!("ERROR power: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let reply = root.make_reply(&mut slots)?;
    let mut server = PowerServer::new(Port, root.clock_rate()?);
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, keeps nothing and hears of nothing.
        replies: [reply],
        notification: None,
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
