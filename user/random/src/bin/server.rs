//! The program around the [server for random numbers](random). It needs a start page and the
//! permission to offer `random`. It ends only if something goes wrong, and writes the reason to
//! the log. Its code is 1 then, 2 if the processor has no good source, 101 for a panic, and 102
//! for a wrong start page.
#![no_std]
#![no_main]

mod processor;

use protocol::random::{NO_SOURCE_CODE, SERVICE};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use random::RandomServer;
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

use processor::RealProcessor;

runtime::command!(main);

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, _words: Words<'static>) -> u64 {
    let server = match RandomServer::start(RealProcessor::new()) {
        Ok(server) => server,
        Err(problems) => {
            runtime::println!("ERROR random: the processor has no good source");
            for (instruction, problem) in problems {
                runtime::println!("ERROR random: {instruction}: {problem}");
            }
            return NO_SOURCE_CODE;
        }
    };
    runtime::println!("random: numbers come from {}", server.instruction());
    let Err(failure) = serve(*command.root(), server);
    runtime::println!("ERROR random: {failure:?}");
    1
}

/// Offers the service, and receives requests until that fails. Returns the reason.
fn serve(
    root: Root,
    mut server: RandomServer<RealProcessor>,
) -> Result<core::convert::Infallible, Failure> {
    let mut slots = FreeSlots::new();
    let reply = root.make_reply(&mut slots)?;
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
