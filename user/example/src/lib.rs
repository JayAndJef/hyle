//! The example server: a complete server with a client, to copy.
//!
//! `docs/guide/first-server.md` explains it step by step.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/capitals.rs` | The requests of its second protocol, which uses the buffer |
//! | `src/bin/server.rs` | The program around the server |
//! | `src/bin/client.rs` | A program that uses it |
//! | `tests/server.rs` | Its tests, for any system |
//!
//! It speaks protocol 3, as `docs/spec/example-server.md` specifies it. That protocol has no
//! buffer. So the server speaks a second one, [`capitals`], to show how a buffer works.
#![no_std]
#![forbid(unsafe_code)]

pub mod capitals;

use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
use protocol::{Argument, Error, Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::RootCalls;
use runtime::server::{AnswerTo, Call, Context, Outcome, Server};

/// The name under which clients find the server.
pub const SERVICE: &str = "example";

/// For how many clients the server can keep something.
pub const CLIENTS: usize = 32;

/// How many numbers it remembers for each of them.
pub const NUMBERS: usize = 8;

/// The requests of both protocols.
pub type Requests = Either<Request, capitals::Request>;

/// The numbers of one client, with their names. No two have the same name.
type Numbers = [Option<(Name, u64)>; NUMBERS];

/// The server. `C` is the kernel, or its stand-in in a test.
#[derive(Debug)]
pub struct ExampleServer<C = SystemCalls> {
    /// The numbers and the buffer of each client.
    clients: Clients<Numbers, CLIENTS, C>,
}

impl<C: RootCalls> ExampleServer<C> {
    /// Remembers nothing at first.
    #[must_use]
    pub const fn new(clients: Clients<Numbers, CLIENTS, C>) -> Self {
        Self { clients }
    }

    /// Carries out a request of protocol 3.
    fn example(&mut self, client: ProgramNumber, request: Request) -> Result<Answer, Error> {
        match request {
            Request::Describe => Ok(Answer::Describe { version: VERSION }),
            Request::Add { left, right } => {
                let sum = left.checked_add(right).ok_or(SUM_TOO_LARGE)?;
                Ok(Answer::Add { sum })
            }
            Request::Remember { name, number } => {
                // For a new client, this asks the root program to be told when it ends.
                let numbers = self.clients.find_or_add(client)?;
                let same = |place: &Option<(Name, _)>| place.is_some_and(|(old, _)| old == name);
                let place = numbers.iter().position(same);
                let place = place.or_else(|| numbers.iter().position(Option::is_none));
                let place = place.and_then(|index| numbers.get_mut(index));
                *place.ok_or(Error::LimitReached)? = Some((name, number));
                Ok(Answer::Remember)
            }
            Request::Recall { name } => {
                let numbers = self.clients.find(client).ok_or(Error::NotFound)?;
                let mut numbers = numbers.iter().flatten();
                let found = numbers.find(|(old, _)| *old == name);
                let (_, number) = *found.ok_or(Error::NotFound)?;
                Ok(Answer::Recall { number })
            }
        }
    }

    /// Carries out a request of the second protocol.
    fn capitals(
        &mut self,
        client: ProgramNumber,
        request: capitals::Request,
    ) -> Result<capitals::Answer, Error> {
        match request {
            capitals::Request::Describe => Ok(capitals::Answer::Describe {
                version: capitals::VERSION,
            }),
            capitals::Request::Buffer => {
                let buffer = self.clients.open_buffer(client, capitals::PAGES)?;
                Ok(capitals::Answer::Buffer(buffer))
            }
            capitals::Request::Convert { length } => {
                let buffer = self.clients.buffer(client)?;
                let outside = Error::InvalidArgument(Argument::Word1);
                // Checked before anything changes.
                if usize::try_from(length).map_err(|_| outside)? > buffer.size() {
                    return Err(outside);
                }
                let mut changed = 0;
                for place in (0..length).step_by(PIECE) {
                    // The client can change the buffer at any time. So the server works on a
                    // copy, and never looks at the same byte in the buffer twice.
                    let mut copy = [0; PIECE];
                    let rest = usize::try_from(length - place).map_err(|_| outside)?;
                    let copy = copy.get_mut(..rest.min(PIECE)).ok_or(outside)?;
                    buffer.read(place, copy).map_err(|_| outside)?;
                    for byte in copy.iter_mut().filter(|byte| byte.is_ascii_lowercase()) {
                        byte.make_ascii_uppercase();
                        changed += 1;
                    }
                    buffer.write(place, copy).map_err(|_| outside)?;
                }
                Ok(capitals::Answer::Convert { changed })
            }
        }
    }
}

/// How many bytes the server copies out of the buffer at a time.
const PIECE: usize = 512;

impl<C: RootCalls> Server for ExampleServer<C> {
    type Request = Requests;

    fn request(
        &mut self,
        request: Requests,
        call: &mut Call<'_, Requests>,
    ) -> Result<Outcome<AnswerTo<Requests>>, Error> {
        let client = call.client();
        let answer = match request {
            Either::First(request) => Either::First(self.example(client, request)?),
            Either::Second(request) => Either::Second(self.capitals(client, request)?),
        };
        Ok(Outcome::Answer(answer))
    }

    /// The root program signals when a client has ended.
    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Requests>) {
        // The numbers of the client are dropped, and its buffer is unmapped.
        self.clients.forget_ended(|_client, _numbers| {});
    }
}
