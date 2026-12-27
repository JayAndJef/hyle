//! Tests of `net`, `ping`, `host`, `fetch` and the client in the runtime, written from
//! `docs/spec/tools.md` and `docs/spec/network.md` alone, without a look at their code.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod answers;
mod client;
mod hostile;
mod net;
#[path = "../tools/on_stick.rs"]
mod on_stick;
#[path = "../tools/others_on_paper.rs"]
#[expect(dead_code, reason = "the other tests of the tools need more of it")]
mod others_on_paper;
#[path = "../../../files/tests/usb/paper_stick.rs"]
#[expect(dead_code, reason = "the tests of the file server need more of it")]
mod paper_stick;
mod redirects;
mod replacing;
mod requests;
mod small_tools;
#[path = "../tools/world.rs"]
#[expect(dead_code, reason = "the other tests of the tools need more of it")]
mod world;
