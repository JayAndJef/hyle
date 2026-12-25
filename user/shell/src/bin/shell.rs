//! The program around the [shell](shell). Its [start page](protocol::start_page) says which
//! terminal it reads from and prints to, and can have the setting `prompt`. It needs the
//! permission to connect to that one, and to `files`, `clock`, `pipes` and `power`, and `inspect`
//! to pass it on. With the one for `log`, it writes there what is wrong with its settings.
//!
//! It ends with the code of `exit`, or with 1 if the terminal does not answer.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;

use abi::SlotName;
use protocol::start_page::Words;
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::kernel;
use runtime::log::Log;
use runtime::slots::FreeSlots;
use shell::{Settings, Shell, Signals};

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
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let settings = Settings::read(words, |ignored| {
        // `println!` would print to the terminal. Without a log, nobody has to know.
        let _ = Log::new().print(&format!("WARN shell: {ignored}\n"));
    });
    match run(command, settings) {
        Ok(code) => u64::from(code),
        Err(failure) => {
            runtime::eprintln!("shell: the terminal cannot be used: {failure:?}");
            1
        }
    }
}

/// Reads and runs lines until somebody ends the shell.
fn run(command: &'static Command, settings: Settings) -> Result<u8, Failure> {
    let notification = command.root().make_notification(&mut FreeSlots::new())?;
    let mut shell = Shell::new(command, notification, Notification(notification))?;
    shell.set_settings(settings);
    shell.run()
}
