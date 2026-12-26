//! `docs/spec/disk.md`, version 2.

use proptest::prelude::*;
use protocol::common::Buffer;
use protocol::disk::{self, Answer, DISK_FAILED, READ_ONLY, Request, VERSION};
use protocol::{Argument, Error, TypedAnswer, TypedRequest};

use crate::{check, check_malformed, check_unknown, message, wrong};

/// "The buffer has 128 Pages."
const BUFFER: Buffer = Buffer {
    number: 9,
    pages: 128,
};

const fn begin_read(first: u64, count: u64, place: u64) -> Request {
    Request::BeginRead {
        first,
        count,
        place,
    }
}

const fn begin_write(first: u64, count: u64, place: u64) -> Request {
    Request::BeginWrite {
        first,
        count,
        place,
    }
}

/// "It … speaks protocol 13, version 2", and the numbers of the operations.
#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((disk::NUMBER.get(), VERSION.get()), (13, 2));
    assert_eq!(disk::SERVICE, "disk");
    assert_eq!((disk::SIZE, disk::FLUSH), (16, 19));
    let new = (disk::BEGIN_READ, disk::BEGIN_WRITE, disk::FINISH);
    assert_eq!(new, (20, 21, 22));
    // "A block has 4,096 bytes."
    assert_eq!(disk::BLOCK_SIZE, 4_096);
    // "The buffer has 128 Pages. They are 8 places with 16 Pages each."
    let buffer = (disk::BUFFER_PAGES, disk::PLACES, disk::MAX_BLOCKS);
    assert_eq!(buffer, (128, 8, 16));
    // "Place 3 begins at byte 196,608."
    assert_eq!(3 * disk::MAX_BLOCKS * disk::BLOCK_SIZE, 196_608);
}

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let size = |is_writable| Answer::Size {
        blocks: 262_144,
        is_writable,
    };
    let finish = |place| Request::Finish { place };
    // The request, its label, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0xd_0000, [0; 3], 0, describe, [13, 2, 0, 0], 2),
        (Request::Buffer, 0xd_0001, [0; 3], 0, Answer::Buffer(BUFFER), [9, 128, 0, 0], 2),
        (Request::Size, 0xd_0010, [0; 3], 0, size(true), [262_144, 1, 0, 0], 2),
        (Request::Size, 0xd_0010, [0; 3], 0, size(false), [262_144, 0, 0, 0], 2),
        (Request::Flush, 0xd_0013, [0; 3], 0, Answer::Flush, [0; 4], 0),
        // Steps 3, 4 and 7 of the example. Each word has another number, so none is mixed up.
        (begin_write(9_000, 16, 0), 0xd_0015, [9_000, 16, 0], 3, Answer::BeginWrite, [0; 4], 0),
        (begin_write(9_016, 16, 1), 0xd_0015, [9_016, 16, 1], 3, Answer::BeginWrite, [0; 4], 0),
        (begin_write(0, 1, 0), 0xd_0015, [0, 1, 0], 3, Answer::BeginWrite, [0; 4], 0),
        (begin_read(700, 5, 7), 0xd_0014, [700, 5, 7], 3, Answer::BeginRead, [0; 4], 0),
        (finish(0), 0xd_0016, [0; 3], 1, Answer::Finish, [0; 4], 0),
        (finish(7), 0xd_0016, [7, 0, 0], 1, Answer::Finish, [0; 4], 0),
    ];
    for (request, label, [first, second, third], used, answer, words, results) in all {
        let sent = message(label, [first, second, third, 0]);
        check(request, sent, used, answer, words, results);
    }
}

/// "Says how large the disk is": word 2 is "1 if it can be written, otherwise 0".
#[test]
fn the_answer_to_size_is_0_or_1() {
    check_malformed(&Request::Size, &[[5, 2, 0, 0], [5, u64::MAX, 0, 0]]);
    // Any number of blocks can be true.
    for blocks in [0, 1, u64::MAX] {
        let answer = Answer::Size {
            blocks,
            is_writable: true,
        };
        let sent = message(0, [blocks, 1, 0, 0]);
        assert_eq!(answer.encode(), sent);
        assert_eq!(Answer::decode(&Request::Size, &sent), Ok(answer));
    }
}

/// A client must notice a server of version 1, which has no places.
#[test]
fn a_client_sees_the_version_of_the_server() {
    let old = message(0, [13, 1, 0, 0]);
    let Ok(Answer::Describe { version }) = Answer::decode(&Request::Describe, &old) else {
        panic!("version 1 is a right answer");
    };
    assert!(version < VERSION);
    check_malformed(&Request::Describe, &[[13, 0, 0, 0], [12, 2, 0, 0]]);
}

/// "There are no operations 17 and 18. In version 1, they read and wrote blocks at once." So an
/// old client gets an error, and nothing is written.
#[test]
fn there_is_no_read_and_no_write_at_once() {
    for label in [0xd_0011, 0xd_0012] {
        for words in [[0; 4], [9_000, 1, 0, 0], [3, 16, 0, 0], [1; 4]] {
            let decoded = Request::decode(&message(label, words));
            assert_eq!(decoded, Err(Error::UnknownOperation), "{label:x}");
        }
    }
}

#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0xc_0010, 0xe_0014, 0x1_000d_0010, 0x1_000d_0014]);
    // Every other number of an operation.
    let known = [0, 1, 16, 19, 20, 21, 22];
    for operation in (0..=0xffff).filter(|operation| !known.contains(operation)) {
        check_unknown::<Request>(&[0xd_0000 + operation]);
    }
}

/// "The caller has no buffer: `NotAllowed`" counts before a wrong number of blocks or a wrong
/// place, and only the server knows whether there is one. So the numbers arrive there as they are.
#[test]
fn blocks_and_places_are_left_to_the_server() {
    for (first, count, place) in [
        (0, 0, 0),
        (1, 17, 0),
        (u64::MAX, 16, 7),
        (u64::MAX, u64::MAX, u64::MAX),
        (5, 1, 8),
        // The lower half of each would be right.
        (1 << 32, (1 << 32) + 1, (1 << 32) + 7),
    ] {
        let words = [first, count, place, 0];
        let read = begin_read(first, count, place);
        check(
            read,
            message(0xd_0014, words),
            3,
            Answer::BeginRead,
            [0; 4],
            0,
        );
        let write = begin_write(first, count, place);
        check(
            write,
            message(0xd_0015, words),
            3,
            Answer::BeginWrite,
            [0; 4],
            0,
        );
        let finish = Request::Finish { place };
        let sent = message(0xd_0016, [place, 0, 0, 0]);
        check(finish, sent, 1, Answer::Finish, [0; 4], 0);
    }
}

#[test]
fn it_has_two_errors_of_its_own() {
    assert_eq!((DISK_FAILED.number(), READ_ONLY.number()), (100, 101));
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// "Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does
    /// not use is not 0."
    #[test]
    fn random_messages_are_checked_like_the_page(
        operation in 0_u64..=24,
        words in proptest::array::uniform4(prop_oneof![Just(0), 0..20_u64, any::<u64>()]),
    ) {
        // How many words each operation uses.
        let used = match operation {
            0 | 1 | 16 | 19 => Some(0),
            20 | 21 => Some(3),
            22 => Some(1),
            _ => None,
        };
        let sent = message(0xd_0000 + operation, words);
        let decoded = Request::decode(&sent);
        match used {
            None => prop_assert_eq!(decoded, Err(Error::UnknownOperation)),
            Some(used) if words[used..].iter().any(|word| *word != 0) => {
                prop_assert_eq!(decoded, wrong(Argument::Unused));
            }
            Some(_) => prop_assert_eq!(decoded.map(|request| request.encode()), Ok(sent)),
        }
    }
}
