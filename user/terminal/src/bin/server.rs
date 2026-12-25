//! The program around the server `terminal`. It ends at once, because nothing is written yet.
#![no_std]
#![no_main]

runtime::main!(main);

/// Returns a code for "not written yet".
const fn main(_argument: u64) -> u64 {
    1
}
