//! The program around the [shell](shell). Its [start page](protocol::start_page) says which
//! terminal it reads from and prints to. It needs the permission to connect to that one, and to
//! `files`, `clock` and `power`, and `inspect` to pass it on.
//!
//! It ends with the code of `exit`, or with 1 if the terminal does not answer.
#![no_std]
#![no_main]

use abi::SlotName;
use protocol::start_page::Words;
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::kernel;
use runtime::slots::FreeSlots;
use shell::{Shell, Signals};

runtime::command!(main);

/// The Notification at which the terminal and the root program signal.
struct Notification(SlotName);

impl Signals for Notification {
    fn wait(&mut self) -> Result<(), Failure> {
        kernel::wait(self.0).map_err(|_| Error::Gone)?;
        Ok(())
    }
}

/// Runs the shell, and returns the code for its end.
fn main(command: &'static Command, _words: Words<'static>) -> u64 {
    match run(command) {
        Ok(code) => u64::from(code),
        Err(failure) => {
            runtime::eprintln!("shell: the terminal cannot be used: {failure:?}");
            1
        }
    }
}

/// Reads and runs lines until somebody ends the shell.
fn run(command: &'static Command) -> Result<u8, Failure> {
    let notification = command.root().make_notification(&mut FreeSlots::new())?;
    Shell::new(command, notification, Notification(notification))?.run()
}
