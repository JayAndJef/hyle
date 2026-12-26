//! `docs/spec/streams.md`.

use std::num::NonZeroU64;

use protocol::streams::{self, Answer, Direction, Kind, Request, VERSION};
use protocol::{Argument, TypedRequest};

use crate::{BUFFER, check, check_malformed, check_unknown, message, program, wrong};

#[test]
fn requests_and_answers_are_those_of_the_page() {
    let version = VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x5_0000, [0; 4]),
        0,
        describe,
        [5, 2, 0, 0],
        2,
    );
    check(
        Request::Buffer,
        message(0x5_0001, [0; 4]),
        0,
        Answer::Buffer(BUFFER),
        [9, 16, 0, 0],
        2,
    );
    let read = Request::Read {
        stream: 1,
        most: 65_536,
    };
    let sent = message(0x5_0010, [1, 65_536, 0, 0]);
    for count in [0, 6, 65_536] {
        check(read, sent, 2, Answer::Read { count }, [count, 0, 0, 0], 1);
    }
    let write = Request::Write {
        stream: 5,
        count: 12,
    };
    let sent = message(0x5_0011, [5, 12, 0, 0]);
    for count in [1, 12] {
        check(write, sent, 2, Answer::Write { count }, [count, 0, 0, 0], 1);
    }
    let close = Request::Close { stream: 5 };
    check(
        close,
        message(0x5_0012, [5, 0, 0, 0]),
        1,
        Answer::Close,
        [0; 4],
        0,
    );
    let request = Request::Admit {
        stream: 5,
        program: program(31),
    };
    check(
        request,
        message(0x5_0013, [5, 31, 0, 0]),
        2,
        Answer::Admit,
        [0; 4],
        0,
    );
    // Every number is allowed here.
    for program in [0, 31, u64::MAX] {
        let take_back = Request::TakeBack { program };
        check(
            take_back,
            message(0x5_0014, [program, 0, 0, 0]),
            1,
            Answer::TakeBack,
            [0; 4],
            0,
        );
    }
}

#[test]
fn kind_tells_files_terminals_pipes_and_connections_apart() {
    let request = Request::Kind { stream: 5 };
    let sent = message(0x5_0015, [5, 0, 0, 0]);
    let file = Kind::File(NonZeroU64::new(12).unwrap());
    let other = Kind::Other { kind: 5, detail: 6 };
    for (kind, direction, words) in [
        (file, Direction::Read, [1, 1, 12, 0]),
        (file, Direction::Write, [1, 2, 12, 0]),
        (Kind::Terminal, Direction::Both, [2, 3, 0, 0]),
        (Kind::Pipe, Direction::Read, [3, 1, 0, 0]),
        (Kind::Connection, Direction::Both, [4, 3, 0, 0]),
        // A client must expect other numbers later.
        (other, Direction::Read, [5, 1, 6, 0]),
    ] {
        check(request, sent, 1, Answer::Kind { kind, direction }, words, 3);
    }
    let answers = [
        [0, 1, 0, 0],
        [1, 1, 0, 0],
        [2, 1, 1, 0],
        [3, 1, 1, 0],
        [4, 3, 1, 0],
        [1, 0, 1, 0],
        [1, 4, 1, 0],
    ];
    check_malformed(&request, &answers);
    assert!(Direction::Both.can_read() && Direction::Both.can_write());
    assert!(Direction::Read.can_read() && !Direction::Read.can_write());
    assert!(!Direction::Write.can_read() && Direction::Write.can_write());
}

#[test]
fn a_server_cannot_claim_more_bytes_than_the_client_has_asked_for() {
    check_malformed(&Request::Read { stream: 1, most: 5 }, &[[6, 0, 0, 0]]);
    // To take none of them is no success.
    check_malformed(
        &Request::Write {
            stream: 1,
            count: 5,
        },
        &[[6, 0, 0, 0], [0; 4]],
    );
}

#[test]
fn wrong_requests_get_the_error_of_the_page() {
    for program in [0, 1 << 48, u64::MAX] {
        let decoded = Request::decode(&message(0x5_0013, [5, program, 0, 0]));
        assert_eq!(decoded, wrong(Argument::Word2), "{program:x}");
    }
    check_unknown::<Request>(&[0, 0x4_0010, 0x5_0002, 0x5_000f, 0x5_0016, 0x1_0005_0010]);
}

#[test]
fn constants_are_those_of_the_page() {
    assert_eq!((streams::NUMBER.get(), VERSION.get()), (5, 2));
    let limits = (
        streams::BUFFER_PAGES,
        streams::MAX_STREAMS,
        streams::MAX_ADMISSIONS,
    );
    assert_eq!(limits, (16, 32, 64));
}
