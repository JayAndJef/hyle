//! Tests of the shell on any system.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

mod bash;
mod completion;
mod editor;
mod language;
mod network;
mod pipelines;
mod replace;
mod running;
mod services;
mod settings;
mod stand_ins;
mod tools;
mod view;
