//! `docs/spec/stick.md`, version 1.

use proptest::prelude::*;
use protocol::common::Buffer;
use protocol::files::{Create, EntryKind, How};
use protocol::stick::{self, Answer, Outcome, Request, VERSION};
use protocol::{Argument, Error, Message, TypedRequest};

use crate::{SLOT, check, check_malformed, check_needs_capability, check_unknown, message, wrong};

/// "The buffer has 18 Pages."
const BUFFER: Buffer = Buffer {
    number: 9,
    pages: 18,
};

/// "Protocol 16, version 1", and the numbers of the operations.
#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((stick::NUMBER.get(), VERSION.get()), (16, 1));
    assert_eq!(stick::SERVICE, "stick");
    assert_eq!((stick::LISTEN, stick::STATE, stick::RESULT), (16, 17, 18));
    let first = (stick::LOOK_UP, stick::LIST, stick::MAKE_FOLDER);
    assert_eq!(first, (32, 33, 34));
    let second = (stick::REMOVE, stick::RENAME, stick::READ);
    assert_eq!(second, (35, 36, 37));
    assert_eq!((stick::WRITE, stick::OPEN), (38, 39));
    // "A path at its start, a second one or a name from byte 4,096 on, and data from 8,192 on."
    let places = (stick::SECOND, stick::DATA, stick::BUFFER_PAGES);
    assert_eq!(places, (4_096, 8_192, 18));
    assert_eq!((stick::MAX_PATH, stick::MAX_BYTES), (4_096, 65_536));
    // The data of the largest job ends with the buffer.
    assert_eq!(8_192 + stick::MAX_BYTES, 18 * 4_096);
    assert_eq!(stick::END, u64::MAX);
}

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let state = |stick, is_writable| Answer::State { stick, is_writable };
    let result = |first, second, third| {
        Answer::Result(Some(Outcome {
            first,
            second,
            third,
        }))
    };
    let how = How::Write {
        also_read: false,
        append: false,
        create: Create::IfMissing,
        empty: false,
    };
    let remove = |kind| Request::Remove {
        stick: 3,
        path: 5,
        kind,
    };
    let write = |position| Request::Write {
        stick: 3,
        path: 5,
        position,
        bytes: 8,
    };
    let read = Request::Read {
        stick: 3,
        path: 5,
        position: 7,
        bytes: 8,
    };
    let (stick, path) = (3, 5);
    // The request, its operation, its words and how many it uses. The same for the answer. Each
    // word has another number, so none is mixed up.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0; 4], 0, describe, [16, 1, 0, 0], 2),
        (Request::Buffer, 1, [0; 4], 0, Answer::Buffer(BUFFER), [9, 18, 0, 0], 2),
        (Request::State, 17, [0; 4], 0, state(1, true), [1, 1, 0, 0], 2),
        (Request::State, 17, [0; 4], 0, state(2, false), [2, 0, 0, 0], 2),
        (Request::State, 17, [0; 4], 0, state(0, false), [0; 4], 2),
        (Request::Result, 18, [0; 4], 0, Answer::Result(None), [0; 4], 1),
        (Request::Result, 18, [0; 4], 0, result(5, 6, 7), [1, 5, 6, 7], 4),
        (Request::LookUp { stick, path }, 32, [3, 5, 0, 0], 2, Answer::LookUp, [0; 4], 0),
        (Request::List { stick, path, after: 7 }, 33, [3, 5, 7, 0], 3, Answer::List, [0; 4], 0),
        (Request::MakeFolder { stick, path }, 34, [3, 5, 0, 0], 2, Answer::MakeFolder, [0; 4], 0),
        (remove(EntryKind::File), 35, [3, 5, 1, 0], 3, Answer::Remove, [0; 4], 0),
        (remove(EntryKind::Folder), 35, [3, 5, 2, 0], 3, Answer::Remove, [0; 4], 0),
        (Request::Rename { stick, path, new: 7 }, 36, [3, 5, 7, 0], 3, Answer::Rename, [0; 4], 0),
        (read, 37, [3, 5, 7, 8], 4, Answer::Read, [0; 4], 0),
        (write(7), 38, [3, 5, 7, 8], 4, Answer::Write, [0; 4], 0),
        (write(stick::END), 38, [3, 5, u64::MAX, 8], 4, Answer::Write, [0; 4], 0),
        (Request::Open { stick, path, how }, 39, [3, 5, 10, 0], 3, Answer::Open, [0; 4], 0),
    ];
    for (request, operation, words, used, answer, answered, results) in all {
        let sent = message(0x10_0000 + operation, words);
        check(request, sent, used, answer, answered, results);
    }
}

#[test]
fn listen_brings_a_capability() {
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x10_0010, [0; 4])
    };
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    check_needs_capability::<Request>(0x10_0010);
}

#[test]
fn a_client_refuses_wrong_answers() {
    // Neither 0 nor 1, and a stick that is not there but can be written.
    check_malformed(&Request::State, &[[1, 2, 0, 0], [0, 1, 0, 0]]);
    // Neither 0 nor 1, and values without a finished job.
    check_malformed(
        &Request::Result,
        &[[2, 0, 0, 0], [0, 1, 0, 0], [0, 0, 0, 1]],
    );
}

/// "A kind is not 1 or 2, `how` is not allowed in `files`: `InvalidArgument` with the number of
/// the word."
#[test]
fn kinds_are_checked() {
    for kind in [0, 3, 1 << 32, u64::MAX] {
        let sent = message(0x10_0023, [1, 1, kind, 0]);
        assert_eq!(Request::decode(&sent), wrong(Argument::Word3));
    }
    for how in 0..=70 {
        let sent = message(0x10_0027, [1, 1, how, 0]);
        let expected = How::from_number(how);
        let decoded = Request::decode(&sent);
        match expected {
            Some(how) => assert_eq!(
                decoded,
                Ok(Request::Open {
                    stick: 1,
                    path: 1,
                    how
                })
            ),
            None => assert_eq!(decoded, wrong(Argument::Word3)),
        }
    }
}

#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0xf_0010, 0x11_0010, 0x1_0010_0010]);
    for operation in (2..16).chain(19..32).chain(40..=0xffff) {
        check_unknown::<Request>(&[0x10_0000 + operation]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// A missing buffer counts before wrong lengths and numbers of bytes, and only the server
    /// knows whether there is one. So they arrive there as they are.
    #[test]
    fn random_messages_are_checked_like_the_page(
        operation in 0_u64..=41,
        words in proptest::array::uniform4(prop_oneof![Just(0), 0..20_u64, any::<u64>()]),
    ) {
        // How many words each operation uses.
        let used = match operation {
            0 | 1 | 17 | 18 => Some(0),
            32 | 34 => Some(2),
            33 | 36 => Some(3),
            35 | 39 => Some(3),
            37 | 38 => Some(4),
            _ => None,
        };
        let sent = message(0x10_0000 + operation, words);
        let decoded = Request::decode(&sent);
        let is_right = match operation {
            35 => matches!(words[2], 1 | 2),
            39 => How::from_number(words[2]).is_some(),
            _ => true,
        };
        match used {
            None if operation == 16 => prop_assert!(decoded.is_err()),
            None => prop_assert_eq!(decoded, Err(Error::UnknownOperation)),
            Some(used) if words[used..].iter().any(|word| *word != 0) => {
                prop_assert_eq!(decoded, wrong(Argument::Unused));
            }
            Some(_) if !is_right => prop_assert_eq!(decoded, wrong(Argument::Word3)),
            Some(_) => prop_assert_eq!(decoded.map(|request| request.encode()), Ok(sent)),
        }
    }
}
