//! Tests of the protocol of the log server, against `docs/spec/log-server.md`.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use protocol::common::Buffer;
use protocol::log::{self, Answer, Request, Text, VERSION};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

const DESCRIBE: u64 = 0x4_0000;
const WRITE: u64 = 0x4_0010;

const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn write(text: &str) -> Request {
    Request::Write {
        text: Text::new(text).unwrap(),
    }
}

#[test]
fn requests_have_the_numbers_of_the_page() {
    for (request, sent) in [
        (Request::Describe, message(DESCRIBE, [0; 4])),
        (write("bye"), message(WRITE, [0x65_7962, 0, 0, 0])),
        (write("two\n"), message(WRITE, [0x0a6f_7774, 0, 0, 0])),
        (
            write(&"~".repeat(32)),
            message(WRITE, [0x7e7e_7e7e_7e7e_7e7e; 4]),
        ),
    ] {
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
    }
}

#[test]
fn wrong_requests_get_the_error_of_the_page() {
    let text = Err(Error::InvalidArgument(Argument::Word1));
    for words in [
        [0; 4],
        // After a zero.
        [0x61, 0x61, 0, 0],
        // The end of a line that is not at the end, and a tab.
        [0x610a, 0, 0, 0],
        [0x0a0a, 0, 0, 0],
        [0x09, 0, 0, 0],
    ] {
        assert_eq!(Request::decode(&message(WRITE, words)), text, "{words:x?}");
    }
    let unused = Err(Error::InvalidArgument(Argument::Unused));
    assert_eq!(Request::decode(&message(DESCRIBE, [0, 0, 0, 1])), unused);
    for label in [0, 0x3_0010, 0x4_0002, 0x4_000f, 0x4_0012, 0x1_0004_0010] {
        let decoded = Request::decode(&message(label, [0x61, 0, 0, 0]));
        assert_eq!(decoded, Err(Error::UnknownOperation), "{label:x}");
    }
}

/// A buffer of one Page.
const BUFFER: Buffer = Buffer {
    number: 9,
    pages: 1,
};

fn read(place: u64) -> Request {
    Request::Read { place }
}

fn read_answer(start: u64, length: u64, end: u64) -> Answer {
    Answer::Read { start, length, end }
}

#[test]
fn requests_for_old_lines_have_the_words_of_the_page() {
    const BUFFER: u64 = 0x4_0001;
    const READ: u64 = 0x4_0011;
    for (request, sent) in [
        (Request::Buffer, message(BUFFER, [0; 4])),
        (read(0), message(READ, [0; 4])),
        (read(u64::MAX), message(READ, [u64::MAX, 0, 0, 0])),
    ] {
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
    }
    let unused = Err(Error::InvalidArgument(Argument::Unused));
    assert_eq!(Request::decode(&message(BUFFER, [1, 0, 0, 0])), unused);
    assert_eq!(Request::decode(&message(READ, [0, 1, 0, 0])), unused);
}

/// Nothing may lead a client in a circle, or beyond its buffer.
#[test]
fn an_answer_with_impossible_places_is_malformed() {
    for words in [
        // Before the place in the request.
        [9, 1, 100, 0],
        // More than the buffer has.
        [10, 4097, 9000, 0],
        // More than there is.
        [10, 11, 20, 0],
        [30, 0, 20, 0],
        [u64::MAX, 2, u64::MAX, 0],
        // Nothing, although the text goes on.
        [10, 0, 20, 0],
    ] {
        let decoded = Answer::decode(&read(10), &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
}

#[test]
fn answers_have_the_words_of_the_page() {
    let version = VERSION;
    for (request, answer, words) in [
        (
            Request::Describe,
            Answer::Describe { version },
            [4, 2, 0, 0],
        ),
        (Request::Buffer, Answer::Buffer(BUFFER), [9, 1, 0, 0]),
        (write("a"), Answer::Write, [0; 4]),
        // Step 5 of the example.
        (read(0), read_answer(0, 31, 31), [0, 31, 31, 0]),
        // The start is not kept any more.
        (read(5), read_answer(100, 4096, 9000), [100, 4096, 9000, 0]),
        (read(31), read_answer(31, 0, 31), [31, 0, 31, 0]),
    ] {
        assert_eq!(answer.encode(), message(0, words));
        assert_eq!(Answer::decode(&request, &message(0, words)), Ok(answer));
        let gone = Answer::decode(&request, &Error::Gone.encode());
        assert_eq!(gone, Err(Failure::Error(Error::Gone)));
        let wrong = Answer::decode(&request, &message(0, [4, 1, 0, 1]));
        assert_eq!(wrong, Err(Failure::Malformed));
    }
}

#[test]
fn constants_are_those_of_the_page() {
    assert_eq!((log::NUMBER.get(), log::VERSION.get()), (4, 2));
    assert_eq!(log::SERVICE, "log");
    assert_eq!(
        log::FIRST_PORT..log::FIRST_PORT + log::PORT_COUNT,
        0x3f8..0x400
    );
    assert_eq!((log::MAX_LINE, log::MAX_UNFINISHED), (120, 64));
    let buffers = (log::KEPT, log::BUFFER_PAGES, log::MAX_BUFFERS);
    assert_eq!(buffers, (65_536, 1, 8));
}
