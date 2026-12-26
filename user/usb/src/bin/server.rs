//! The program around the [driver](usb).
#![no_std]
#![no_main]

runtime::command!(main);

/// Does nothing yet.
fn main(_: &'static runtime::command::Command, _: protocol::start_page::Words<'static>) -> u64 {
    3
}
