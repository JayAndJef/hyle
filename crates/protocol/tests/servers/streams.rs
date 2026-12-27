//! `docs/spec/streams.md`.

use std::num::NonZeroU64;

use protocol::streams::{self, Answer, Direction, Kind, Request, VERSION};
use protocol::{Argument, Message, TypedRequest};

use crate::{
    BUFFER, SLOT, check, check_malformed, check_needs_capability, check_unknown, message, program,
    wrong,
};

#[test]
fn requests_and_answers_are_those_of_the_page() {
    let version = VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x5_0000, [0; 4]),
        0,
        describe,
        [5, 3, 0, 0],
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
fn requests_that_do_not_wait_are_those_of_the_page() {
    // Step 7 of the example.
    let read = Request::ReadNow {
        stream: 1,
        most: 65_536,
    };
    let sent = message(0x5_0016, [1, 65_536, 0, 0]);
    for count in [0, 6, 65_536] {
        check(
            read,
            sent,
            2,
            Answer::ReadNow { count },
            [count, 0, 0, 0],
            1,
        );
    }
    // Step 4.
    let write = Request::WriteNow {
        stream: 2,
        count: 6,
    };
    let sent = message(0x5_0017, [2, 6, 0, 0]);
    for count in [1, 6] {
        let answer = Answer::WriteNow { count };
        check(write, sent, 2, answer, [count, 0, 0, 0], 1);
    }
    let directions = [
        (Direction::Read, 1),
        (Direction::Write, 2),
        (Direction::Both, 3),
    ];
    for (direction, asked) in directions {
        let request = Request::Ready {
            stream: 9,
            direction,
        };
        let sent = message(0x5_0018, [9, asked, 0, 0]);
        let all = directions.map(|(ready, number)| (Some(ready), number));
        for (ready, number) in all.into_iter().chain([(None, 0)]) {
            // "Which of them are ready", so only what was asked can be in it.
            if number & !asked != 0 {
                check_malformed(&request, &[[number, 0, 0, 0], [number, 1, 0, 0]]);
                continue;
            }
            for is_gone in [false, true] {
                let words = [number, is_gone.into(), 0, 0];
                check(request, sent, 2, Answer::Ready { ready, is_gone }, words, 2);
            }
        }
        check_malformed(
            &request,
            &[[0, 2, 0, 0], [4, 0, 0, 0], [asked | 4, 0, 0, 0]],
        );
    }
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x5_0019, [0; 4])
    };
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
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
    // "The words and errors are those of `read` and `write`."
    check_malformed(&Request::ReadNow { stream: 1, most: 5 }, &[[6, 0, 0, 0]]);
    check_malformed(
        &Request::WriteNow {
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
    for direction in [0, 4, 5, 1 << 32 | 1, u64::MAX] {
        let decoded = Request::decode(&message(0x5_0018, [5, direction, 0, 0]));
        assert_eq!(decoded, wrong(Argument::Word2), "{direction:x}");
        // A word that is not used counts first.
        let decoded = Request::decode(&message(0x5_0018, [5, direction, 0, 1]));
        assert_eq!(decoded, wrong(Argument::Unused));
    }
    // A missing buffer counts before a wrong number of bytes, so only the server can refuse it.
    for label in [0x5_0016, 0x5_0017] {
        for count in [0, 65_537, u64::MAX] {
            assert!(Request::decode(&message(label, [5, count, 0, 0])).is_ok());
        }
    }
    check_needs_capability::<Request>(0x5_0019);
    check_unknown::<Request>(&[0, 0x4_0010, 0x5_0002, 0x5_000f, 0x5_001a, 0x1_0005_0010]);
}

#[test]
fn constants_are_those_of_the_page() {
    assert_eq!((streams::NUMBER.get(), VERSION.get()), (5, 3));
    let limits = (
        streams::BUFFER_PAGES,
        streams::MAX_STREAMS,
        streams::MAX_ADMISSIONS,
    );
    assert_eq!(limits, (16, 64, 256));
    assert_eq!(streams::WHOLE, 4_096);
}
