//! The program `edit`: changes a text.
#![no_std]
#![no_main]

use protocol::Error;
use protocol::start_page::Words;
use runtime::command::Command;
use runtime::kernel;
use runtime::slots::FreeSlots;

runtime::command!(main);

/// Runs the editor, with a Notification at which the terminal signals.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let notification = match command.root().make_notification(&mut FreeSlots::new()) {
        Ok(notification) => notification,
        Err(failure) => {
            runtime::eprintln!("edit: it cannot wait for keys: {failure:?}");
            return 1;
        }
    };
    let mut wait = || match kernel::wait(notification) {
        Ok(_) => Ok(()),
        Err(_) => Err(Error::Gone),
    };
    edit::edit(command, words, notification, &mut wait)
}
