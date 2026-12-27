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
//! | `bytes.rs` | Reading as bytes, the table of keys, and changing between all three ways |
//! | `modes.rs` | `set_mode`, `mode`, `set_front`, `front` and `forget`, and what is shown while typing |
//! | `normal.rs` | What `control`, `set_mode` and the end of a program put back after a mess |
//! | `region.rs` | The region, and all codes that move rows |
//! | `wide.rs` | Characters with two columns, or none |
//! | `answers.rs` | The codes to which the terminal answers |
//! | `waiting.rs` | `read_now`, `write_now`, `ready` and both kinds of `listen` |
//! | `many.rs` | As many programs, buffers and admissions as there can be |
//! | `memory.rs` | How much memory the server takes, whatever programs and persons send |
//! | `typed.rs` | The clients `Terminal` and `Stream` of the runtime |
//! | `random_input.rs` | Random keys and readers, compared with a model |
//! | `random_output.rs` | Random text on small screens, compared with a model |
//! | `robust.rs` | Random bytes, which must not stop the server |
//!
//! # The model of the input
//! It is a list of what was typed, with the number of keys in it that are finished, a list of keys
//! for a program that reads by keys, and a list of the programs that wait. Each step of the test
//! changes the model and the server. Then every program that has got bytes must have those from the
//! start of the list, and all others must still wait. So nothing can get lost or come twice.
//!
//! # The model of the output
//! It keeps rows of places: those that have moved up, and those on both screens. It gets whole
//! characters and codes, and never takes bytes apart. The server gets their bytes, cut at random
//! places. After each step, both must show the same cells and the same cursor.
//!
//! # What the page leaves open
//! Both models notice when the page does not say what happens, such as after a code that does not
//! move a cursor that waits behind a full row. The test then leaves out this key or code, or accepts every answer that the
//! page allows. The comments there name each case.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod answers;
mod bytes;
mod common;
mod keys;
mod lines;
mod many;
mod memory;
mod modes;
mod normal;
mod output;
mod random_input;
mod random_output;
mod region;
mod requests;
mod robust;
mod stop;
mod typed;
mod users;
mod waiting;
mod wide;
