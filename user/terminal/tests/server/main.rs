//! Tests of a terminal on any system, written from `docs/spec/terminal.md` and the pages that it
//! names, without a look at the server.
//!
//! | File | Tests |
//! |---|---|
//! | `common.rs` | Nothing. It has the screen on paper, which refuses what the real one would refuse, and the programs |
//! | `requests.rs` | The errors of all requests and their order, `control`, `size` and the buffer |
//! | `users.rs` | Who may use the two streams, and what happens when programs end |
//! | `lines.rs` | Reading by lines |
//! | `keys.rs` | Reading by keys, and changing between both ways |
//! | `stop.rs` | Ctrl+C, Ctrl+\ and the signals |
//! | `output.rs` | Characters, escape codes and scrolling back |
//! | `typed.rs` | The clients `Terminal` and `Stream` of the runtime |
//! | `random_input.rs` | Random keys and readers, compared with a model |
//! | `random_output.rs` | Random text on small screens, compared with a model |
//! | `robust.rs` | Random bytes, which must not stop the server |
//!
//! # The model of the input
//! It is a list of finished lines, one unfinished line, a list of keys, and a list of the
//! programs that wait. Each step of the test changes the model and the server. Then every program
//! that has got bytes in the model must have the same ones, and all others must still wait. So
//! nothing can get lost or come twice.
//!
//! # The model of the output
//! It keeps rows of cells: those that have moved up, and those on the screen. It gets whole
//! characters and codes, and never takes bytes apart. The server gets their bytes, cut at random
//! places. After each step, both must show the same cells and the same cursor. Nobody says how far
//! one Page Up goes, so the model knows all places where the view can be.
//!
//! # What the page leaves open
//! Both models notice when the page does not say what happens, such as after a tab without a
//! column to go to. The test then leaves out this key or code, or accepts every answer that the
//! page allows. The comments there name each case.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod common;
mod keys;
mod lines;
mod output;
mod random_input;
mod random_output;
mod requests;
mod robust;
mod stop;
mod typed;
mod users;
