//! The example server, which adds numbers and remembers some.
//!
//! `docs/spec/example-server.md` specifies it. Copy this module to write a server, and
//! `tests/runtime/example.rs` to test it.
//!
//! **Not done:** the server does not ask to be told when a program ends, because there is no
//! process server yet. Whoever hears of it calls [`ExampleServer::forget`].

use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
use protocol::{Error, Name, ProgramNumber};

use crate::server::{Call, Outcome, Server};

/// Adds numbers, and has room to remember `PLACES` of them for all programs together.
#[derive(Clone, Debug)]
pub struct ExampleServer<const PLACES: usize> {
    /// The numbers. No two entries have the same program and the same name.
    numbers: [Option<Entry>; PLACES],
}

/// A number that a program has given a name.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// The program.
    program: ProgramNumber,
    /// The name.
    name: Name,
    /// The number.
    number: u64,
}

impl<const PLACES: usize> ExampleServer<PLACES> {
    /// Remembers nothing at first.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            numbers: [None; PLACES],
        }
    }

    /// Forgets the numbers of a program that has ended.
    pub fn forget(&mut self, program: ProgramNumber) {
        for place in &mut self.numbers {
            if place.is_some_and(|entry| entry.program == program) {
                *place = None;
            }
        }
    }

    /// Carries out a request of `program`.
    ///
    /// # Errors
    /// As the specification says.
    pub fn answer(&mut self, program: ProgramNumber, request: Request) -> Result<Answer, Error> {
        match request {
            Request::Describe => Ok(Answer::Describe { version: VERSION }),
            Request::Add { left, right } => {
                let sum = left.checked_add(right).ok_or(SUM_TOO_LARGE)?;
                Ok(Answer::Add { sum })
            }
            Request::Remember { name, number } => {
                let place = match self.find(program, name) {
                    Some(place) => place,
                    None => self
                        .numbers
                        .iter_mut()
                        .find(|place| place.is_none())
                        .ok_or(Error::LimitReached)?,
                };
                *place = Some(Entry {
                    program,
                    name,
                    number,
                });
                Ok(Answer::Remember)
            }
            Request::Recall { name } => {
                let entry = self.find(program, name).and_then(|place| *place);
                let number = entry.ok_or(Error::NotFound)?.number;
                Ok(Answer::Recall { number })
            }
        }
    }

    /// Returns the place of a name.
    fn find(&mut self, program: ProgramNumber, name: Name) -> Option<&mut Option<Entry>> {
        self.numbers
            .iter_mut()
            .find(|place| place.is_some_and(|entry| entry.program == program && entry.name == name))
    }
}

impl<const PLACES: usize> Default for ExampleServer<PLACES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const PLACES: usize> Server for ExampleServer<PLACES> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        // A server that keeps requests has more to decide here.
        self.answer(call.client(), request).map(Outcome::Answer)
    }
}
