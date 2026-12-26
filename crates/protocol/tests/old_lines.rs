//! Tests of the buffer and of `read` in the protocol of the log server, against
//! `docs/spec/log-server.md`.

use proptest::prelude::*;
use protocol::common::Buffer;
use protocol::log::{self, Answer, Request};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

const BUFFER: u64 = 0x4_0001;
const READ: u64 = 0x4_0011;

const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// The values that are most often wrong, and some others.
const PLACES: [u64; 9] = [0, 1, 31, 4_096, 65_535, 65_536, 65_537, 1 << 32, u64::MAX];

#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((log::NUMBER.get(), log::VERSION.get()), (4, 2));
    assert_eq!(log::KEPT, 65_536);
}

#[test]
fn describe_names_the_second_version() {
    let version = log::VERSION;
    let answer = Answer::Describe { version };
    assert_eq!(answer.encode(), message(0, [4, 2, 0, 0]));
}

#[test]
fn both_requests_have_the_numbers_of_the_page() {
    let sent = message(BUFFER, [0; 4]);
    assert_eq!(Request::Buffer.encode(), sent);
    assert_eq!(Request::decode(&sent), Ok(Request::Buffer));
    for place in PLACES {
        let sent = message(READ, [place, 0, 0, 0]);
        assert_eq!(Request::Read { place }.encode(), sent);
        // Only the server knows where the text ends. So no place is wrong in the message.
        assert_eq!(Request::decode(&sent), Ok(Request::Read { place }));
    }
}

#[test]
fn a_word_that_is_not_used_must_be_0() {
    let unused = Err(Error::InvalidArgument(Argument::Unused));
    for (label, first) in [(BUFFER, 0), (READ, 1)] {
        for word in first..4 {
            for value in [1, 1 << 63, u64::MAX] {
                let mut words = [0; 4];
                words[word] = value;
                let decoded = Request::decode(&message(label, words));
                assert_eq!(decoded, unused, "{label:x} {words:x?}");
            }
        }
    }
}

/// The operations around those of the page do not exist.
#[test]
fn the_labels_next_to_them_are_unknown() {
    for label in [
        0x4_0002,
        0x4_000f,
        0x4_0012,
        0x4_0021,
        0x4_0111,
        0x1_0004_0011,
        0x1_0004_0001,
        0x0011,
    ] {
        let decoded = Request::decode(&message(label, [0; 4]));
        assert_eq!(decoded, Err(Error::UnknownOperation), "{label:x}");
    }
}

#[test]
fn the_answer_to_buffer_is_that_of_every_protocol() {
    let buffer = Buffer {
        number: 7,
        pages: 1,
    };
    let answer = Answer::Buffer(buffer);
    let sent = message(0, [7, 1, 0, 0]);
    assert_eq!(answer.encode(), sent);
    assert_eq!(Answer::decode(&Request::Buffer, &sent), Ok(answer));
    for words in [[7, 1, 1, 0], [7, 1, 0, 1]] {
        let decoded = Answer::decode(&Request::Buffer, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
}

#[test]
fn the_answer_to_read_has_the_words_of_the_page() {
    let read = Request::Read { place: 0 };
    for [start, length, end] in [
        // The example.
        [0, 31, 31],
        [0, 0, 0],
        [31, 0, 31],
        [0, 4_096, 4_096],
        [100, 4_096, 65_636],
        [u64::MAX - 5, 5, u64::MAX],
    ] {
        let answer = Answer::Read { start, length, end };
        let sent = message(0, [start, length, end, 0]);
        assert_eq!(answer.encode(), sent);
        assert_eq!(Answer::decode(&read, &sent), Ok(answer));
    }
    // Word 4 is not used, and the buffer has only 4,096 bytes.
    for words in [
        [0, 31, 31, 1],
        [0, 0, 0, u64::MAX],
        [0, 4_097, 5_000, 0],
        [0, u64::MAX, u64::MAX, 0],
    ] {
        let decoded = Answer::decode(&read, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
}

#[test]
fn an_error_is_an_answer_to_both() {
    for request in [Request::Buffer, Request::Read { place: 5 }] {
        for error in [
            Error::NotAllowed,
            Error::LimitReached,
            Error::Gone,
            Error::InvalidArgument(Argument::Word1),
        ] {
            let decoded = Answer::decode(&request, &error.encode());
            assert_eq!(decoded, Err(Failure::Error(error)));
        }
    }
}

proptest! {
    #[test]
    fn what_was_encoded_can_be_decoded(
        back: u64,
        start in 0..u64::MAX - 65_536,
        length in 0_u64..=4_096,
        rest in 0_u64..=61_440,
    ) {
        // The text can start after the place, but never before it. Without a text, both are the end.
        let place = if length == 0 { start } else { back % (start + 1) };
        let request = Request::Read { place };
        prop_assert_eq!(Request::decode(&request.encode()), Ok(request));
        // The text goes on after a part of 0 bytes only if somebody has made a mistake.
        let rest = if length == 0 { 0 } else { rest };
        let answer = Answer::Read { start, length, end: start + length + rest };
        prop_assert_eq!(Answer::decode(&request, &answer.encode()), Ok(answer));
    }
}
