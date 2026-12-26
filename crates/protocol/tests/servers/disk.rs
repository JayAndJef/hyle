//! `docs/spec/disk.md`.

use protocol::disk::{
    Answer, BLOCK_SIZE, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, PLACES, READ_ONLY, Request, VERSION,
};

use crate::{BUFFER, check, check_malformed, check_unknown, message};

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let size = |is_writable| Answer::Size {
        blocks: 262_144,
        is_writable,
    };
    let read = Request::BeginRead {
        first: 3,
        count: 16,
        place: 7,
    };
    let write = Request::BeginWrite {
        first: 9_016,
        count: 1,
        place: 1,
    };
    let finish = Request::Finish { place: 5 };
    // The request, its label, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0; 3], 0, describe, [13, 2, 0, 0], 2),
        (Request::Buffer, 1, [0; 3], 0, Answer::Buffer(BUFFER), [9, 16, 0, 0], 2),
        (Request::Size, 16, [0; 3], 0, size(true), [262_144, 1, 0, 0], 2),
        (Request::Size, 16, [0; 3], 0, size(false), [262_144, 0, 0, 0], 2),
        (Request::Flush, 19, [0; 3], 0, Answer::Flush, [0; 4], 0),
        (read, 20, [3, 16, 7], 3, Answer::BeginRead, [0; 4], 0),
        (write, 21, [9_016, 1, 1], 3, Answer::BeginWrite, [0; 4], 0),
        (finish, 22, [5, 0, 0], 1, Answer::Finish, [0; 4], 0),
    ];
    for (request, operation, [first, second, third], used, answer, words, results) in all {
        let sent = message(0xd_0000 + operation, [first, second, third, 0]);
        check(request, sent, used, answer, words, results);
    }
    check_malformed(&Request::Size, &[[5, 2, 0, 0]]);
    // 17 and 18 read and wrote in version 1.
    let others = [0, 0xc_0010, 0xd_0002, 0xd_000f, 0xd_0011, 0xd_0012];
    check_unknown::<Request>(&others);
    check_unknown::<Request>(&[0xd_0017, 0x1_000d_0010]);
}

#[test]
fn the_buffer_has_a_part_for_each_place() {
    assert_eq!((BUFFER_PAGES, PLACES, MAX_BLOCKS), (128, 8, 16));
    assert_eq!(3 * MAX_BLOCKS * BLOCK_SIZE, 196_608);
}

#[test]
fn blocks_and_places_are_left_to_the_server() {
    // A missing buffer counts before them.
    for (first, count, place) in [(0, 0, 8), (u64::MAX, 17, 0), (1, u64::MAX, u64::MAX)] {
        let read = Request::BeginRead {
            first,
            count,
            place,
        };
        let write = Request::BeginWrite {
            first,
            count,
            place,
        };
        let words = [first, count, place, 0];
        let sent = message(0xd_0014, words);
        check(read, sent, 3, Answer::BeginRead, [0; 4], 0);
        let sent = message(0xd_0015, words);
        check(write, sent, 3, Answer::BeginWrite, [0; 4], 0);
        let sent = message(0xd_0016, [place, 0, 0, 0]);
        check(
            Request::Finish { place },
            sent,
            1,
            Answer::Finish,
            [0; 4],
            0,
        );
    }
}

#[test]
fn it_has_two_errors_of_its_own() {
    assert_eq!((DISK_FAILED.number(), READ_ONLY.number()), (100, 101));
}
