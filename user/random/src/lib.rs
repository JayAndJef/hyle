//! The server for random numbers, as `docs/spec/random.md` specifies it: it checks the
//! generator of the processor, and mixes its numbers.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/source.rs` | What a processor has to offer, and the check of it |
//! | `src/state.rs` | The secret state, and the three uses of SHA-256 |
//! | `src/bin/processor.rs` | The instructions of the processor |
//! | `src/bin/server.rs` | The program around the server |
//! | `tests/` | Its tests, for any system, with processors on paper |
//!
//! # Examples
//! ```
//! use random::{Instruction, Processor, RandomServer};
//!
//! /// A processor on paper, with a generator that everybody can guess.
//! struct Paper(u64);
//!
//! impl Processor for Paper {
//!     fn has(&mut self, instruction: Instruction) -> bool {
//!         instruction == Instruction::RdRand
//!     }
//!
//!     fn number(&mut self, _: Instruction) -> Option<u64> {
//!         self.0 += 1;
//!         Some(self.0)
//!     }
//!
//!     fn counter(&mut self) -> u64 {
//!         self.0
//!     }
//! }
//!
//! let mut server = RandomServer::start(Paper(0)).unwrap();
//! assert_eq!(server.instruction(), Instruction::RdRand);
//! assert_ne!(server.draw(), server.draw());
//! ```
#![no_std]
#![forbid(unsafe_code)]

mod source;
mod state;

pub use source::{Instruction, NUMBERS, Problem, Processor, TRIES};

use protocol::Error;
use protocol::random::{Answer, Request, VERSION};
use runtime::server::{Call, Outcome, Server};

use source::{collect, is_wrong};
use state::{FRESH, State};

/// The server. `P` is the processor, or a stand-in for it.
///
/// It has no `Debug`, so that nobody prints the state by accident.
#[expect(
    missing_debug_implementations,
    reason = "nobody may see the state, not even in the log"
)]
pub struct RandomServer<P> {
    /// Where new numbers come from.
    processor: P,
    /// The instruction that was good at the start.
    instruction: Instruction,
    /// The last number that it has delivered.
    last: u64,
    /// What the answers come from.
    state: State,
}

impl<P: Processor> RandomServer<P> {
    /// Looks for a good source, first `RDSEED` and then `RDRAND`, and makes the first state
    /// from it.
    ///
    /// # Errors
    /// What is wrong with each of the two, if none is good.
    pub fn start(mut processor: P) -> Result<Self, [(Instruction, Problem); 2]> {
        let mut try_one = |instruction| {
            let numbers = collect(&mut processor, instruction).map_err(|own| (instruction, own))?;
            Ok((instruction, numbers))
        };
        let found = try_one(Instruction::RdSeed)
            .or_else(|first| try_one(Instruction::RdRand).map_err(|second| [first, second]));
        let (instruction, numbers) = found?;
        let [.., last] = numbers;
        let state = State::new(&numbers, processor.counter());
        Ok(Self {
            processor,
            instruction,
            last,
            state,
        })
    }

    /// Returns the instruction that this server uses.
    pub const fn instruction(&self) -> Instruction {
        self.instruction
    }

    /// Returns 32 random bytes as four words, with the lowest byte of each first. Nobody gets
    /// them again.
    pub fn draw(&mut self) -> [u64; 4] {
        let answer = self.state.answer();
        let fresh = [(); FRESH].map(|()| self.fresh());
        self.state = self.state.next(fresh, self.processor.counter());
        answer
    }

    /// Returns a new number of the processor. `None` if it has none at the moment, or one that
    /// is no good. This tries only once: nobody has to wait, because the state is secret in any
    /// case.
    fn fresh(&mut self) -> Option<u64> {
        let number = self.processor.number(self.instruction)?;
        let repeats = number == self.last;
        self.last = number;
        (!repeats && !is_wrong(number)).then_some(number)
    }
}

impl<P: Processor> Server for RandomServer<P> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        _call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Draw => Answer::Draw { words: self.draw() },
        }))
    }
}
