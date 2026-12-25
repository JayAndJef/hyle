//! The program around the [example server](example). It needs the permission to offer
//! `example`, and ends only if something goes wrong. If it may also connect to `log`, it prints
//! what that was.
#![no_std]
#![no_main]

use example::{ExampleServer, SERVICE};
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Serves, and returns 1 if that is not possible any more.
fn main(_argument: u64) -> u64 {
    let failure = serve();
    runtime::println!("ERROR example-server: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let mut server = ExampleServer::new(Clients::new(root, notification)?);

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
