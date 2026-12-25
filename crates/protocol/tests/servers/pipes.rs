//! `docs/spec/pipes.md`.

use protocol::pipes::{Answer, FULL, NO_READER, Request, VERSION};

use crate::{BUFFER, check, check_unknown, message};

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let make = Answer::Make {
        reading: 1,
        writing: 2,
    };
    for (request, operation, answer, words) in [
        (Request::Describe, 0, describe, [14, 1, 0, 0]),
        (Request::Buffer, 1, Answer::Buffer(BUFFER), [9, 16, 0, 0]),
        (Request::Make, 16, make, [1, 2, 0, 0]),
    ] {
        let sent = message(0xe_0000 + operation, [0; 4]);
        check(request, sent, 0, answer, words, 2);
    }
    check_unknown::<Request>(&[0, 0xd_0010, 0xe_0002, 0xe_000f, 0xe_0011, 0x1_000e_0010]);
    assert_eq!((NO_READER.number(), FULL.number()), (100, 101));
}
