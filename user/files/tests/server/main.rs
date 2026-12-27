//! Tests of the file server from the outside, written from `docs/spec/files.md` and
//! `docs/spec/streams.md` alone. Whoever wrote them has not seen the server.
//!
//! The server runs in the real loop, with stand-ins for the kernel and for the root program,
//! and with a clock that the test sets.
//!
//! | Module | Tests |
//! |---|---|
//! | `examples` | The examples of both pages, step by step |
//! | `paths` | Which paths are valid, where they lead, and the errors that every request with a path has |
//! | `views` | What a program sees: `admit_to`, `set_folder` and `folder` |
//! | `open` | `open` |
//! | `folders` | `list`, `make_folder`, `remove`, `rename` and `look_up` |
//! | `links` | Links, `make_link` and `read_link` |
//! | `positions` | `seek`, `read_at`, `write_at` and `set_size` |
//! | `details` | `look_at`, `set_time`, `entries` and `space_at` |
//! | `places` | `/bin`, `/usr` and `/tmp`: who can change them, and their room |
//! | `ready` | The requests of streams that do not wait |
//! | `streams` | The protocol for streams, `move_to` and `space` |
//! | `programs` | Buffers, places for programs, and programs that end |
//! | `clients` | The functions of `runtime::files` and `runtime::streams`, against the server |
//! | `random` | Long random sequences, compared with the simple program in `model` |
//! | `junk` | Random bytes |
//!
//! The requests are written with the numbers of the pages, and not with the types of the crate
//! `protocol`. So a mistake in those types would show too.
//!
//! `tests/on_disk` runs all of it once more, with a disk. The module `place` makes the
//! difference.
//!
//! **Where the pages leave an answer open,** the tests accept all that they allow. A comment
//! with the words "The page leaves open" marks each such place.

mod clients;
mod common;
mod details;
mod examples;
mod folders;
mod junk;
mod links;
mod model;
mod open;
mod paths;
mod place;
mod places;
mod positions;
mod programs;
mod random;
mod ready;
mod streams;
mod views;
