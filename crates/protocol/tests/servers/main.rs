//! Tests of the protocols of all servers from M9 on, against their pages in `docs/spec/`.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

mod devices;
mod disk;
mod files;
mod network;
mod network_cards;
mod pci;
mod pipes;
mod random;
mod start_page;
mod start_page_unix;
mod stick;
mod sticks_by_page;
mod streams;
mod terminal;
mod usb_devices;

use std::fmt::Debug;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::{Argument, Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest};

/// The slot of the capability in all tests.
const SLOT: SlotName = SlotName::own(77);

/// The buffer in all tests.
const BUFFER: Buffer = Buffer {
    number: 9,
    pages: 16,
};

const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn program(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

const fn wrong<T>(argument: Argument) -> Result<T, Error> {
    Err(Error::InvalidArgument(argument))
}

/// Checks that a request is this message, that each word it does not use must be 0, and that its
/// answer has these words.
///
/// `used` is how many words the request uses, and `results` the same for the answer.
fn check<R>(
    request: R,
    sent: Message,
    used: usize,
    answer: R::Answer,
    words: [u64; 4],
    results: usize,
) where
    R: TypedRequest + PartialEq + Debug,
    R::Answer: PartialEq + Debug,
{
    assert_eq!(request.encode(), sent);
    assert_eq!(R::decode(&sent).as_ref(), Ok(&request));
    for unused in used..4 {
        let mut other = sent;
        other.words[unused] = 1;
        assert_eq!(R::decode(&other), wrong(Argument::Unused), "{other:x?}");
    }

    let got = message(0, words);
    assert_eq!(answer.encode(), got);
    assert_eq!(R::Answer::decode(&request, &got), Ok(answer));
    for unused in results..4 {
        let mut other = got;
        other.words[unused] = 1;
        let decoded = R::Answer::decode(&request, &other);
        assert_eq!(decoded, Err(Failure::Malformed), "{other:x?}");
    }
    for error in [Error::Gone, Error::InvalidArgument(Argument::Word3)] {
        let decoded = R::Answer::decode(&request, &error.encode());
        assert_eq!(decoded, Err(Failure::Error(error)));
    }
}

/// Checks that these answers to a request break the protocol.
fn check_malformed<R>(request: &R, answers: &[[u64; 4]])
where
    R: TypedRequest,
    R::Answer: PartialEq + Debug,
{
    for words in answers {
        let decoded = R::Answer::decode(request, &message(0, *words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:x?}");
    }
}

/// Checks that these messages are no requests of the protocol.
fn check_unknown<R: TypedRequest + PartialEq + Debug>(labels: &[u64]) {
    for label in labels {
        // The unknown operation counts before the word that is not 0.
        let decoded = R::decode(&message(*label, [1; 4]));
        assert_eq!(decoded, Err(Error::UnknownOperation), "{label:x}");
    }
}

/// Checks that a request without its capability is refused, but only after its words.
fn check_needs_capability<R: TypedRequest + PartialEq + Debug>(label: u64) {
    assert_eq!(
        R::decode(&message(label, [0; 4])),
        wrong(Argument::Capability)
    );
    assert_eq!(
        R::decode(&message(label, [0, 0, 0, 1])),
        wrong(Argument::Unused)
    );
}
