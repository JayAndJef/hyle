//! Tests of the power server on any system. The port is on paper, and restarts nothing.

use power::{Device, PowerServer};
use protocol::power::{Answer, Request, VERSION};
use protocol::programs::ClockRate;
use protocol::{Argument, Error, Failure, TypedRequest};
use runtime::stand_in::StandIn;

/// Notes what is written, and when.
#[derive(Default)]
struct Paper<'a> {
    written: Option<&'a std::cell::RefCell<Vec<(u8, u64)>>>,
    counter: u64,
}

impl Device for Paper<'_> {
    fn write(&mut self, value: u8) {
        if let Some(written) = self.written {
            written.borrow_mut().push((value, self.counter));
        }
    }

    fn counter(&mut self) -> u64 {
        self.counter = self.counter.wrapping_add(1_000);
        if let Some(written) = self.written {
            written.borrow_mut().push((0, self.counter));
        }
        self.counter
    }
}

const RATE: ClockRate = ClockRate {
    per_second: 1_000_000,
    is_steady: true,
};

#[test]
fn it_writes_two_values_and_waits_for_a_tenth_of_a_second() {
    let written = std::cell::RefCell::default();
    // The counter can also start again at 0 in the middle.
    let counter = u64::MAX - 5_000;
    let device = Paper {
        written: Some(&written),
        counter,
    };
    let server = StandIn::new(PowerServer::new(device, RATE));
    let client = server.client(40);
    assert_eq!(
        client.ask(Request::Describe),
        Ok(Answer::Describe { version: VERSION })
    );
    assert!(written.borrow().is_empty());

    // This computer has no such port.
    assert_eq!(
        client.ask(Request::Restart),
        Err(Failure::Error(Error::NotFound))
    );
    let written = written.borrow();
    assert_eq!(written[..2], [(2, counter), (6, counter)]);
    let passed = |index: usize| written[index].1.wrapping_sub(written[2].1);
    assert_eq!(passed(written.len() - 1), 100_000);
}

#[test]
fn a_word_that_is_not_used_must_be_0() {
    let server = StandIn::new(PowerServer::new(Paper::default(), RATE));
    let mut message = Request::Restart.encode();
    message.words[2] = 1;
    let answer = server.message(40, message);
    let expected = Error::InvalidArgument(Argument::Unused);
    assert_eq!(answer, Some(expected.encode()));
}
