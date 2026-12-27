//! Tests of the server for pipes from the outside, written from `docs/spec/pipes.md` and
//! `docs/spec/streams.md` alone. Whoever wrote them had not seen the server or its other tests.
//!
//! The server runs in the real loop, with stand-ins for the kernel and for the root program.
//!
//! | Module | Tests |
//! |---|---|
//! | `examples` | The example of the page about pipes, step by step |
//! | `make` | `make`, the numbers of streams, and how many pipes there can be |
//! | `bytes` | What goes through a pipe, and what happens at both of its ends |
//! | `waiting` | Who waits, for how long, and how many can |
//! | `admissions` | `admit` and `take_back`, and who is a user |
//! | `errors` | Each error, and which one counts if several apply |
//! | `now` | The requests that do not wait, and who gets a signal |
//! | `endings` | Programs that end while they wait, before they begin, and as the last user |
//! | `random` | Long random sequences, compared with the rules in `model` |
//!
//! The requests are written with the numbers of the pages, and not with the types of the crate
//! `protocol`. So a mistake in those types would show too.
//!
//! **Where the pages leave an answer open,** the tests accept all that they allow. A comment
//! with the words "The page leaves open" marks each such place.

mod admissions;
mod bytes;
mod common;
mod endings;
mod errors;
mod examples;
mod make;
mod model;
mod now;
mod random;
mod waiting;
