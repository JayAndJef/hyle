//! `docs/spec/random.md`, version 1.

use protocol::common::BUFFER;
use protocol::random::{self, Answer, Request, VERSION};

use crate::{check, check_malformed, check_unknown, message};

#[test]
fn messages_are_those_of_the_page() {
    assert_eq!((random::NUMBER.get(), VERSION.get()), (19, 1));
    assert_eq!((random::SERVICE, random::DRAW), ("random", 16));
    assert_eq!(random::NO_SOURCE_CODE, 2);

    let sent = message(0x13_0000, [0; 4]);
    let describe = Answer::Describe { version: VERSION };
    check(Request::Describe, sent, 0, describe, [19, 1, 0, 0], 2);
    check_malformed(&Request::Describe, &[[19, 0, 0, 0], [18, 1, 0, 0]]);
    // All bits count, and nothing is refused.
    for words in [[1, 2, 3, 4], [0; 4], [u64::MAX; 4], [1 << 63, 0, 0, 7]] {
        let sent = message(0x13_0010, [0; 4]);
        check(Request::Draw, sent, 0, Answer::Draw { words }, words, 4);
    }
}

/// "There is no `buffer`."
#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0x12_0010, 0x14_0010, 0x1_0013_0010]);
    check_unknown::<Request>(&[0x13_0000 + u64::from(BUFFER)]);
    for operation in (1..16).chain(17..=0xffff) {
        check_unknown::<Request>(&[0x13_0000 + operation]);
    }
}
