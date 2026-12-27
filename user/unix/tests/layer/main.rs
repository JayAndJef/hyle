//! Tests of the layer below the C library, on any system. They check what `docs/spec/unix.md` and
//! POSIX promise, also where the code does something else.
//!
//! **The servers are the real ones:** `files` in RAM, `pipes`, `clock` and `terminal`. Only the
//! root program, the kernel and the clock chip are on paper. [`world`] joins them, and lets a test
//! decide at which moment another program does something.
//!
//! **A test with `#[ignore]` shows a difference** between the layer and its specification. It fails,
//! and has to pass once somebody has settled the difference. This runs them:
//!
//! ```sh
//! cargo test -p unix --test layer -- --ignored
//! ```
//!
//! | File | Checks |
//! |---|---|
//! | `lost_signals.rs` | A request comes back at whatever moment the thing happens for which it waits |
//! | `children.rs` | `fork` and `wait`, also with handlers that jump away |
//! | `folders.rs` | Folders that are open, and which path they remember |
//! | `rights.rs` | `chmod`, `chown`, `access` |
//! | `descriptors.rs` | The table of descriptors, against a model |
//! | `paths.rs` | Where paths lead, also in `/dev`, against a model |
//! | `contents.rs` | Reading and writing files, against a model |
//! | `errors.rs` | Which error of a server becomes which `errno` |
//! | `signals.rs` | Handlers, blocked and waiting signals, `EINTR` and `SA_RESTART` |
//! | `poll.rs` | `poll` and `select` |
//! | `times.rs` | Clocks, pauses and alarms |
//! | `pipes.rs` | Pipes, against a model |
//! | `starting.rs` | `exec` and `posix_spawn` |
//! | `system.rs` | Memory, the computer, and the end |
//! | `terminal.rs` | A terminal, with somebody who types |
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod memory;
mod program;
mod world;

mod children;
mod contents;
mod descriptors;
mod errors;
mod folders;
mod lost_signals;
mod paths;
mod pipes;
mod poll;
mod rights;
mod signals;
mod starting;
mod system;
mod terminal;
mod times;
