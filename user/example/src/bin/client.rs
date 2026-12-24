//! A client of the [example server](example). It needs the permission to connect to
//! `example`. It ends with 0 if the server has answered as it should, and otherwise with 1. If
//! it may also connect to `log`, it prints what was wrong.
//!
//! Its argument is the number that the server has to remember, so that several clients can
//! run at the same time with different numbers.
#![no_std]
#![no_main]

use example::{SERVICE, capitals};
use protocol::example::{Answer, Request};
use protocol::{Error, Failure, Name};
use runtime::root::Root;
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Uses everything that the server can do.
fn main(argument: u64) -> u64 {
    match talk(argument) {
        Ok(true) => 0,
        Ok(false) => {
            runtime::println!("ERROR example-client: a wrong answer");
            1
        }
        Err(failure) => {
            runtime::println!("ERROR example-client: {failure:?}");
            1
        }
    }
}

/// Returns whether all answers are right.
fn talk(number: u64) -> Result<bool, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let name = |text| Name::new(text).ok_or(Error::NotFound);
    // It waits if there is no server yet.
    let server = root.connect_later(name(SERVICE)?, &mut slots)?;

    let sum = server.ask(&Request::Add {
        left: number,
        right: 22,
    })?;
    let answer = name("answer")?;
    server.ask(&Request::Remember {
        name: answer,
        number,
    })?;
    let recalled = server.ask(&Request::Recall { name: answer })?;

    // Text of any length goes through the buffer.
    let buffer = server.open_buffer(&root, capitals::NUMBER)?;
    let outside = |_| Failure::Malformed;
    buffer.write(0, b"Hello, locOS!").map_err(outside)?;
    let converted = server.ask(&capitals::Request::Convert { length: 13 })?;
    // Copied out as soon as the answer is there.
    let mut text = [0; 13];
    buffer.read(0, &mut text).map_err(outside)?;

    Ok(sum == Answer::Add { sum: number + 22 }
        && recalled == Answer::Recall { number }
        && converted == capitals::Answer::Convert { changed: 7 }
        && &text == b"HELLO, LOCOS!")
}
