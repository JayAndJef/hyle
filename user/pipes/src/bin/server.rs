//! The program around the [server for pipes](pipes). It needs the permission to offer `pipes`,
//! and has no settings. It ends only if something goes wrong, and writes the reason to the log.
//! Its code is 1 if the root program has refused something, and 357 for a panic.
#![no_std]
#![no_main]

use pipes::{PipeServer, REPLIES};
use protocol::pipes::SERVICE;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Serves, and returns a code if that is not possible any more.
fn main(_argument: u64) -> u64 {
    let Err(failure) = serve();
    runtime::println!("ERROR pipes: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let mut replies = [notification; REPLIES];
    for reply in &mut replies {
        *reply = root.make_reply(&mut slots)?;
    }
    // Where the capability of a `listen` arrives.
    let arrived = slots.take().ok_or(Error::LimitReached)?;
    let server = PipeServer::new(root, notification)?;

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    // All other slots are for the Notifications of clients.
    let mut server = server.with_slots(slots);
    let slots = Slots {
        endpoint,
        replies,
        notification: Some(notification),
        target: Some(arrived),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
