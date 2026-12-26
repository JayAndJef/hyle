//! The protocol that all servers follow: turns typed requests and answers into
//! messages and back.
//!
//! `docs/spec/protocol.md` specifies it. This crate makes no system call and never
//! touches the memory of a buffer, so servers and clients can be tested without a
//! kernel.
//!
//! # Examples
//! A server and a client of the protocol [`example`]. Here the client hands its message
//! to the server directly. In Hyle, both go through the kernel.
//! ```
//! use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
//! use protocol::{Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest, serve};
//!
//! // The server.
//! fn handle(_client: ProgramNumber, request: Request) -> Result<Answer, Error> {
//!     match request {
//!         Request::Describe => Ok(Answer::Describe { version: VERSION }),
//!         Request::Add { left, right } => {
//!             let sum = left.checked_add(right).ok_or(SUM_TOO_LARGE)?;
//!             Ok(Answer::Add { sum })
//!         }
//!         // This server has no room for numbers.
//!         Request::Remember { .. } => Err(Error::LimitReached),
//!         Request::Recall { .. } => Err(Error::NotFound),
//!     }
//! }
//!
//! // The client.
//! fn ask(request: Request) -> Result<Answer, Failure> {
//!     let answer: Message = serve(&request.encode(), |request| {
//!         handle(ProgramNumber::INIT, request)
//!     });
//!     Answer::decode(&request, &answer)
//! }
//!
//! assert_eq!(ask(Request::Add { left: 20, right: 22 }), Ok(Answer::Add { sum: 42 }));
//! assert_eq!(
//!     ask(Request::Add { left: u64::MAX, right: 1 }),
//!     Err(Failure::Error(SUM_TOO_LARGE)),
//! );
//! ```
//!
//! # Adding a protocol
//! Copy the module [`example`] and its page `docs/spec/example-server.md`, then:
//!
//! 1. Take the next free number from the table in `docs/spec/protocol.md`.
//! 2. Give each operation a number from [`common::FIRST_OWN`] on, and each error that
//!    only this protocol has a number from [`ErrorNumber::FIRST_OWN`] on.
//! 3. Write one `enum` for the requests, whose fields can hold only what the page
//!    allows. Implement [`TypedRequest`] for it.
//! 4. Write one `enum` for the answers, with a variant for each request that can succeed
//!    and return. Implement [`TypedAnswer`] for it.
//!
//! [`TypedRequest::decode`] makes its checks in the order in which errors count. So write
//! them in this order: [`Message::operation`], [`Message::arguments`], and then each
//! argument from word 1 to the capability.
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

mod badge;
pub mod clock;
pub mod common;
pub mod disk;
mod error;
pub mod example;
pub mod files;
pub mod keyboard;
pub mod log;
pub mod memory;
mod message;
mod name;
pub mod network;
pub mod network_cards;
pub mod pci;
pub mod pipes;
pub mod power;
pub mod programs;
pub mod random;
pub mod screen;
pub mod start_page;
pub mod stick;
pub mod streams;
pub mod terminal;
mod text;
pub mod usb_devices;

pub use badge::{Badge, ProgramNumber, ThreadNumber};
pub use error::{Argument, Error, ErrorNumber, Failure};
pub use message::{Label, Message, TypedAnswer, TypedRequest, serve};
pub use name::Name;
