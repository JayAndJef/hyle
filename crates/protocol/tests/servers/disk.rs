//! `docs/spec/disk.md`.

use protocol::disk::{Answer, DISK_FAILED, READ_ONLY, Request, VERSION};

use crate::{BUFFER, check, check_malformed, check_unknown, message};

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let size = |is_writable| Answer::Size {
        blocks: 262_144,
        is_writable,
    };
    let (read, write) = (
        Request::Read {
            first: 3,
            count: 16,
        },
        Request::Write {
            first: 9_000,
            count: 1,
        },
    );
    // The request, its label, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0, 0], 0, describe, [13, 1, 0, 0], 2),
        (Request::Buffer, 1, [0, 0], 0, Answer::Buffer(BUFFER), [9, 16, 0, 0], 2),
        (Request::Size, 16, [0, 0], 0, size(true), [262_144, 1, 0, 0], 2),
        (Request::Size, 16, [0, 0], 0, size(false), [262_144, 0, 0, 0], 2),
        (read, 17, [3, 16], 2, Answer::Read, [0; 4], 0),
        (write, 18, [9_000, 1], 2, Answer::Write, [0; 4], 0),
        (Request::Flush, 19, [0, 0], 0, Answer::Flush, [0; 4], 0),
    ];
    for (request, operation, [first, second], used, answer, words, results) in all {
        let sent = message(0xd_0000 + operation, [first, second, 0, 0]);
        check(request, sent, used, answer, words, results);
    }
    check_malformed(&Request::Size, &[[5, 2, 0, 0]]);
    check_unknown::<Request>(&[0, 0xc_0010, 0xd_0002, 0xd_000f, 0xd_0014, 0x1_000d_0010]);
}

#[test]
fn the_numbers_of_blocks_are_left_to_the_server() {
    // A missing buffer counts before them.
    for (first, count) in [(0, 0), (u64::MAX, 17), (1, u64::MAX)] {
        let request = Request::Read { first, count };
        check(
            request,
            message(0xd_0011, [first, count, 0, 0]),
            2,
            Answer::Read,
            [0; 4],
            0,
        );
    }
}

#[test]
fn it_has_two_errors_of_its_own() {
    assert_eq!((DISK_FAILED.number(), READ_ONLY.number()), (100, 101));
}
