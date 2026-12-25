//! A small protocol for these tests. Its server keeps requests, passes numbers from one
//! program to another, and says what it has seen.
//!
//! | Number | Operation | Request | Answer |
//! |---|---|---|---|
//! | 16 | `fetch` | | **Waits** until somebody sends something. Words 1 and 2: two numbers |
//! | 17 | `send` | Word 1: a program that waits in `fetch`. Words 2 and 3: two numbers | |
//! | 18 | `news` | | Word 1: how many programs wait. Word 2: how many clients have ended. Word 3: the last of them, or 0 |
//! | 19 | `lend` | With a capability for the root program | None, because the server ends the program with it |
//! | 20 | `lent` | | Word 1: the limit of the program that has lent its capability. Word 2: 1 if everything else was right |
//! | 21 | `lend_timer` | With a capability for the interrupt of the timer | |
//! | 22 | `has_timer` | | Word 1: 1 if the server still has that capability, otherwise 0 |

use core::num::NonZeroU16;

use abi::SlotName;
use protocol::common::FIRST_OWN;
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

/// The name of the service.
pub const SERVICE: &str = "post";

/// The number of this protocol. It has no page, like all from 65,000 on.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(65_534).unwrap();

/// Everything that a client can ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Waits for two numbers.
    Fetch,
    /// Sends two numbers to a program that waits for them.
    Send {
        /// The number of the program.
        to: u64,
        /// What it gets.
        numbers: [u64; 2],
    },
    /// Asks what has happened.
    News,
    /// Lends this capability for the root program to the server.
    Lend(SlotName),
    /// Asks what the server has done with it.
    Lent,
    /// Lends this capability for the interrupt of the timer to the server.
    LendTimer(SlotName),
    /// Asks whether the server still has it.
    HasTimer,
}

/// What the server answers on success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Two numbers have come.
    Fetch([u64; 2]),
    /// The program has them.
    Send,
    /// What has happened.
    News {
        /// How many programs wait in `fetch`.
        waiting: u64,
        /// How many clients have ended.
        ended: u64,
        /// The last one, or 0.
        last: u64,
    },
    /// What the server has done with the capability that it has borrowed.
    Lent {
        /// The limit of the program to which it belongs.
        limit: u64,
        /// Whether `exit` was answered with `Gone`, and the capability is gone too.
        is_gone: bool,
    },
    /// The server has the capability for the timer.
    LendTimer,
    /// Whether it still has it.
    HasTimer(bool),
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let message = |operation, words| Message::request(NUMBER, FIRST_OWN + operation, words);
        match *self {
            Self::Fetch => message(0, [0; 4]),
            Self::Send {
                to,
                numbers: [first, second],
            } => message(1, [to, first, second, 0]),
            Self::News => message(2, [0; 4]),
            Self::Lend(slot) => message(3, [0; 4]).with_capability(slot),
            Self::Lent => message(4, [0; 4]),
            Self::LendTimer(slot) => message(5, [0; 4]).with_capability(slot),
            Self::HasTimer => message(6, [0; 4]),
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)?.checked_sub(FIRST_OWN) {
            Some(0) => message.arguments().map(|[]| Self::Fetch),
            Some(1) => message.arguments().map(|[to, first, second]| Self::Send {
                to,
                numbers: [first, second],
            }),
            Some(2) => message.arguments().map(|[]| Self::News),
            Some(3) => {
                let [] = message.arguments()?;
                let capability = message.capability;
                let missing = Error::InvalidArgument(Argument::Capability);
                capability.map(Self::Lend).ok_or(missing)
            }
            Some(4) => message.arguments().map(|[]| Self::Lent),
            Some(5) => {
                let [] = message.arguments()?;
                let missing = Error::InvalidArgument(Argument::Capability);
                message.capability.map(Self::LendTimer).ok_or(missing)
            }
            Some(6) => message.arguments().map(|[]| Self::HasTimer),
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        Message::success(match *self {
            Self::Fetch([first, second]) => [first, second, 0, 0],
            Self::Send => [0; 4],
            Self::News {
                waiting,
                ended,
                last,
            } => [waiting, ended, last, 0],
            Self::Lent { limit, is_gone } => [limit, u64::from(is_gone), 0, 0],
            Self::LendTimer => [0; 4],
            Self::HasTimer(has_it) => [u64::from(has_it), 0, 0, 0],
        })
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Fetch => message.results().map(Self::Fetch),
            Request::Send { .. } => message.results().map(|[]| Self::Send),
            Request::News => {
                let [waiting, ended, last] = message.results()?;
                Ok(Self::News {
                    waiting,
                    ended,
                    last,
                })
            }
            Request::Lend(_) => {
                // The client has ended before the server could answer.
                let [] = message.results()?;
                Err(Failure::Malformed)
            }
            Request::Lent => {
                let [limit, is_gone] = message.results()?;
                Ok(Self::Lent {
                    limit,
                    is_gone: is_gone == 1,
                })
            }
            Request::LendTimer(_) => message.results().map(|[]| Self::LendTimer),
            Request::HasTimer => message
                .results()
                .map(|[has_it]| Self::HasTimer(has_it == 1)),
        }
    }
}
