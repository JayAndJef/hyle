//! Turns interrupts off. The kernel must stop the program.
#![no_std]
#![no_main]

ktest::forbidden!("turning interrupts off", "cli");
