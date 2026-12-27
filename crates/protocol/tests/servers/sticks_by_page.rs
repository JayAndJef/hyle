//! `docs/spec/usb-devices.md`, `docs/spec/stick.md` and the error 107 of `docs/spec/files.md`, by
//! somebody who has read only these pages and the names in the crate.

use std::num::NonZeroU64;

use proptest::prelude::*;
use protocol::common::Buffer;
use protocol::files::{Create, EntryKind, How};
use protocol::stick::{self, Outcome};
use protocol::usb_devices::{self, Ending, Order, Task};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

use crate::{SLOT, check, check_malformed, check_needs_capability, check_unknown, message, wrong};

/// A number that has something in each of its bytes.
const LARGE: u64 = 0x8123_4567_89ab_cdef;

/// The buffers of both pages have their own sizes.
const fn buffer(pages: u64) -> Buffer {
    Buffer { number: 9, pages }
}

/// Decodes a request of `usb`.
fn device_request(label: u64, words: [u64; 4]) -> Result<usb_devices::Request, Error> {
    usb_devices::Request::decode(&message(label, words))
}

/// Decodes a request of `files`.
fn stick_request(label: u64, words: [u64; 4]) -> Result<stick::Request, Error> {
    stick::Request::decode(&message(label, words))
}

/// "protocol 15, version 1. The service has the name `usb-devices`", and the table "Operations".
#[test]
fn numbers_of_the_protocol_for_devices() {
    use usb_devices::{
        ARRIVED, BUFFER_PAGES, DISKS_SERVICE, DONE, GONE, LISTEN, LOOKED, MAX_BYTES, MAX_CLIENTS,
        MAX_DEVICE, NEXT, NUMBER, SERVICE, VERSION,
    };

    assert_eq!((NUMBER.get(), VERSION.get()), (15, 2));
    assert_eq!((DISKS_SERVICE, SERVICE), ("usb-disks", "usb-devices"));
    assert_eq!((LISTEN, ARRIVED, GONE, NEXT, DONE), (16, 17, 18, 19, 20));
    assert_eq!(LOOKED, 21);
    assert_eq!((BUFFER_PAGES, MAX_BYTES), (16, 65_536));
    assert_eq!((MAX_CLIENTS, MAX_DEVICE), (8, (1 << 48) - 1));
}

/// "protocol 16, version 1", "The buffer has 18 Pages: a path at its start, a second one or a name
/// from byte 4,096 on, and data from byte 8,192 on", and the table of the operations.
#[test]
fn numbers_of_the_protocol_for_sticks() {
    use stick::{
        BUFFER_PAGES, DATA, END, LIST, LISTEN, LOOK_UP, MAKE_FOLDER, MAX_BYTES, MAX_PATH, NUMBER,
        OPEN, READ, REMOVE, RENAME, RESULT, SECOND, SERVICE, STATE, VERSION, WRITE,
    };

    assert_eq!((NUMBER.get(), VERSION.get()), (16, 1));
    assert_eq!(SERVICE, "stick");
    assert_eq!((LISTEN, STATE, RESULT), (16, 17, 18));
    let jobs = [
        LOOK_UP,
        LIST,
        MAKE_FOLDER,
        REMOVE,
        RENAME,
        READ,
        WRITE,
        OPEN,
    ];
    assert_eq!(jobs, [32, 33, 34, 35, 36, 37, 38, 39]);
    assert_eq!((BUFFER_PAGES, SECOND, DATA), (18, 4_096, 8_192));
    assert_eq!((MAX_PATH, MAX_BYTES, END), (4_096, 65_536, u64::MAX));
}

/// "| 107 | `OtherPlace` |" in the errors of `files`.
#[test]
fn another_place_is_error_107() {
    let error = protocol::files::OTHER_PLACE;
    assert_eq!(error.number(), 107);
    assert_eq!(error.encode(), message(107, [0; 4]));
    assert_eq!(Error::decode(&message(107, [0; 4])), Some(error));
    // An answer with this error and a word is none that a client believes.
    assert_eq!(Error::decode(&message(107, [1, 0, 0, 0])), None);
}

/// "| 0 | `0xf_0000` | `describe` |", "| 1 | `0xf_0001` | `buffer` | The same. The buffer has 16
/// Pages |" and "| 16 | `0xf_0010` | `listen` |".
#[test]
fn a_driver_begins() {
    use usb_devices::{Answer, Request};

    let version = NonZeroU64::new(2).unwrap();
    let answer = Answer::Describe { version };
    let sent = message(0xf_0000, [0; 4]);
    check(Request::Describe, sent, 0, answer, [15, 2, 0, 0], 2);
    // Another protocol, and version 0.
    check_malformed(&Request::Describe, &[[16, 1, 0, 0], [15, 0, 0, 0]]);

    let sent = message(0xf_0001, [0; 4]);
    let answer = Answer::Buffer(buffer(16));
    check(Request::Buffer, sent, 0, answer, [9, 16, 0, 0], 2);

    let sent = message(0xf_0010, [0; 4]).with_capability(SLOT);
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    check_needs_capability::<Request>(0xf_0010);
}

/// Operations that are not in the table, and those of other protocols.
#[test]
fn everything_else_is_unknown() {
    let devices = [
        0xf_0002,
        0xf_000f,
        0xf_0016,
        0xf_0020,
        0xf_ffff,
        0xe_0011,
        0x10_0011,
        0x11,
        0x1_000f_0011,
    ];
    check_unknown::<usb_devices::Request>(&devices);
    let sticks = [
        0x10_0002,
        0x10_000f,
        0x10_0013,
        0x10_001f,
        0x10_0028,
        0x10_ffff,
        0xf_0010,
        0x11_0010,
        0x6_0010,
        0x20,
        0x1_0010_0020,
    ];
    check_unknown::<stick::Request>(&sticks);
}

/// "The number of the device | The maker, and the model in bits 16 to 31", and "1 if the server
/// wants it, otherwise 0".
#[test]
fn a_device_arrives() {
    use usb_devices::{Answer, Request};

    let cases = [
        // Step 1 of the example.
        (1, 0x0781, 0x5567, 0x5567_0781),
        (1, 0, 0, 0),
        (2, 0xffff, 0, 0xffff),
        (3, 0, 0xffff, 0xffff_0000),
        ((1 << 48) - 1, 0x1234, 0xabcd, 0xabcd_1234),
    ];
    for (device, maker, model, names) in cases {
        for (is_wanted, first) in [(false, 0), (true, 1)] {
            let request = Request::Arrived {
                device,
                maker,
                model,
            };
            let sent = message(0xf_0011, [device, names, 0, 0]);
            let answer = Answer::Arrived { is_wanted };
            check(request, sent, 2, answer, [first, 0, 0, 0], 1);
        }
        let request = Request::Arrived {
            device,
            maker,
            model,
        };
        check_malformed(&request, &[[2, 0, 0, 0], [u64::MAX, 0, 0, 0]]);
    }
}

/// "Errors, in order: the number is 0 or 2^48 or more: `InvalidArgument` with 1. Word 2 is 2^32 or
/// more: 2."
#[test]
fn wrong_devices() {
    use Argument::{Unused, Word1, Word2};

    for (words, argument) in [
        ([0, 0, 0, 0], Word1),
        ([1 << 48, 0, 0, 0], Word1),
        ([1 << 48 | 1, 0, 0, 0], Word1),
        ([u64::MAX, 0, 0, 0], Word1),
        ([0, 1 << 32, 0, 0], Word1),
        ([1, 1 << 32, 0, 0], Word2),
        ([1, u64::MAX, 0, 0], Word2),
        ([0, 1 << 32, 1, 0], Unused),
        ([0, 1 << 32, 0, 1], Unused),
    ] {
        let decoded = device_request(0xf_0011, words);
        assert_eq!(decoded, wrong(argument), "{words:x?}");
    }
}

/// "the server has no such device of this caller: `NotFound`" is the only error of `gone`. So a
/// number that no device can have is not a wrong argument.
#[test]
fn a_device_goes() {
    use usb_devices::{Answer, Request};

    for device in [1, 7, (1 << 48) - 1, 0, 1 << 48, u64::MAX] {
        let sent = message(0xf_0012, [device, 0, 0, 0]);
        check(Request::Gone { device }, sent, 1, Answer::Gone, [0; 4], 0);
    }
}

/// The table of the kinds, with "The kind in bits 0 to 7, and from bit 8 on how many bytes".
#[test]
fn orders_have_the_numbers_of_the_page() {
    use usb_devices::{Answer, Request};

    let kinds = [
        (Task::Send { bytes: 31 }, 0x1f01),
        (Task::Send { bytes: 1 }, 0x101),
        (Task::Send { bytes: 65_536 }, 0x100_0001),
        (Task::Receive { bytes: 36 }, 0x2402),
        (Task::Receive { bytes: 1 }, 0x102),
        (Task::Receive { bytes: 65_536 }, 0x100_0002),
        (Task::Reset, 3),
        (Task::ClearSending, 4),
        (Task::ClearReceiving, 5),
        (Task::Forget, 6),
        (Task::PassOn, 7),
    ];
    let sent = message(0xf_0013, [0; 4]);
    for (task, number) in kinds {
        assert_eq!(task.number(), number);
        assert_eq!(Task::from_number(number), Some(task));
        assert_eq!(task.bytes(), number >> 8);
        for (order, device, milliseconds) in [
            (1, 1, 10_000),
            (u64::MAX, (1 << 48) - 1, u32::MAX),
            (2, 7, 0),
        ] {
            let answer = Answer::Next(Some(Order {
                number: NonZeroU64::new(order).unwrap(),
                device,
                task,
                milliseconds,
            }));
            let words = [order, device, number, milliseconds.into()];
            check(Request::Next, sent, 0, answer, words, 4);
        }
    }
    check(Request::Next, sent, 0, Answer::Next(None), [0; 4], 0);
}

/// "1 to 65,536" bytes for the kinds 1 and 2, and "0 bytes" for the others. There are no kinds but
/// 1 to 7.
#[test]
fn a_driver_believes_no_wrong_order() {
    let mut wrong = vec![0, 8, 9, 0xff, 1, 2, 0x100_0101, 0x100_0102, 0x107, u64::MAX];
    wrong.extend((3..=7).flat_map(|kind| [kind | 1 << 8, kind | 1 << 24, kind | 1 << 63]));
    wrong.extend([1 << 63 | 1, 1 << 32 | 0x1f01]);
    for number in wrong {
        assert_eq!(Task::from_number(number), None, "{number:x}");
        check_malformed(
            &usb_devices::Request::Next,
            &[[1, 1, number, 1], [0, 0, number.max(1), 0]],
        );
    }
    check_malformed(
        &usb_devices::Request::Next,
        &[
            // No device can have this number.
            [1, 0, 3, 1],
            [1, 1 << 48, 3, 1],
            [1, u64::MAX, 3, 1],
            // Without an order, all words are 0.
            [0, 1, 0, 0],
            [0, 0, 0, 1],
            [0, 1, 3, 1_000],
        ],
    );
}

/// The table of the results, and "The number of the order | The result | How many bytes have
/// moved".
#[test]
fn a_driver_says_how_an_order_has_ended() {
    use usb_devices::{Answer, Request};

    let endings = [
        (Ending::Worked, 0),
        (Ending::Refused, 1),
        (Ending::LineFailed, 2),
        (Ending::TookTooLong, 3),
    ];
    for (ending, number) in endings {
        assert_eq!(ending.number(), number);
        assert_eq!(Ending::from_number(number), Some(ending));
        // The number of the order and the bytes need the state of the server.
        for (order, bytes) in [(1, 31), (2, 36), (0, 0), (LARGE, 65_537), (1, u64::MAX)] {
            let sent = message(0xf_0014, [order, number, bytes, 0]);
            let request = Request::Done {
                order,
                ending,
                bytes,
            };
            check(request, sent, 3, Answer::Done, [0; 4], 0);
        }
    }
}

/// "the result is above 3: `InvalidArgument` with 2".
#[test]
fn a_wrong_result_of_an_order() {
    for number in [4, 5, 0x100, 1 << 32, u64::MAX] {
        assert_eq!(Ending::from_number(number), None);
        let decoded = device_request(0xf_0014, [1, number, u64::MAX, 0]);
        assert_eq!(decoded, wrong(Argument::Word2), "{number:x}");
        let decoded = device_request(0xf_0014, [1, number, 0, 1]);
        assert_eq!(decoded, wrong(Argument::Unused), "{number:x}");
    }
}

/// `describe`, `buffer` with 18 Pages, and "As `listen` for devices, with the same errors".
#[test]
fn the_file_server_begins() {
    use stick::{Answer, Request};

    let version = NonZeroU64::MIN;
    let answer = Answer::Describe { version };
    let sent = message(0x10_0000, [0; 4]);
    check(Request::Describe, sent, 0, answer, [16, 1, 0, 0], 2);
    check_malformed(&Request::Describe, &[[15, 1, 0, 0], [16, 0, 0, 0]]);

    let sent = message(0x10_0001, [0; 4]);
    let answer = Answer::Buffer(buffer(18));
    check(Request::Buffer, sent, 0, answer, [9, 18, 0, 0], 2);

    let sent = message(0x10_0010, [0; 4]).with_capability(SLOT);
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    check_needs_capability::<Request>(0x10_0010);
}

/// "The number of the stick, or 0 if there is none | 1 if it can be written, otherwise 0".
#[test]
fn state_says_whether_there_is_a_stick() {
    use stick::{Answer, Request};

    let sent = message(0x10_0011, [0; 4]);
    for (stick, is_writable, words) in [
        (0, false, [0; 4]),
        (1, true, [1, 1, 0, 0]),
        (1, false, [1, 0, 0, 0]),
        (u64::MAX, true, [u64::MAX, 1, 0, 0]),
    ] {
        let answer = Answer::State { stick, is_writable };
        check(Request::State, sent, 0, answer, words, 2);
    }
    check_malformed(&Request::State, &[[1, 2, 0, 0], [1, u64::MAX, 0, 0]]);
}

/// "1 if the job is finished, otherwise 0 | The first value | The second value | The third value",
/// and steps 4, 6 and 8 of the example.
#[test]
fn result_has_three_values() {
    use stick::{Answer, Request};

    let sent = message(0x10_0012, [0; 4]);
    // With a 1 in front, the same words are a finished job.
    check(Request::Result, sent, 0, Answer::Result(None), [0; 4], 1);
    for values in [[1, 0, 1_798_000_000], [5, 5, 0], [0; 3], [u64::MAX; 3]] {
        let [first, second, third] = values;
        let outcome = Outcome {
            first,
            second,
            third,
        };
        let answer = Answer::Result(Some(outcome));
        let words = [1, first, second, third];
        check(Request::Result, sent, 0, answer, words, 4);
    }
    check_malformed(&Request::Result, &[[2, 0, 0, 0], [u64::MAX, 1, 0, 0]]);
}

/// Every error in the table of `result` reaches the client as it is.
#[test]
fn a_job_fails_with_its_error() {
    use protocol::files::{DISK_FAILED, FULL, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR};

    let errors = [
        (Error::NotFound, 3),
        (NOT_A_FOLDER, 100),
        (IS_A_FOLDER, 101),
        (NOT_EMPTY, 102),
        (Error::AlreadyExists, 5),
        (Error::InvalidArgument(Argument::Word2), 2),
        (Error::NotAllowed, 4),
        (FULL, 103),
        (TOO_FAR, 104),
        (DISK_FAILED, 106),
    ];
    for (error, number) in errors {
        assert_eq!(error.number(), number);
        let decoded = stick::Answer::decode(&stick::Request::Result, &error.encode());
        assert_eq!(decoded, Err(Failure::Error(error)));
    }
}

/// The table of the jobs: "Every job has the number of the stick in word 1 and the length of the
/// path in word 2. The answer to all of them is four times 0".
#[test]
fn jobs_have_the_words_of_the_page() {
    use stick::{Answer, Request};

    for (stick, path) in [(1, 5), (LARGE, 0), (0, 4_096), (3, u64::MAX)] {
        let job = |operation: u64, third, fourth| {
            message(0x10_0000 | operation, [stick, path, third, fourth])
        };
        let mut jobs = vec![
            (
                Request::LookUp { stick, path },
                job(32, 0, 0),
                2,
                Answer::LookUp,
            ),
            (
                Request::MakeFolder { stick, path },
                job(34, 0, 0),
                2,
                Answer::MakeFolder,
            ),
        ];
        for (kind, number) in [(EntryKind::File, 1), (EntryKind::Folder, 2)] {
            let request = Request::Remove { stick, path, kind };
            jobs.push((request, job(35, number, 0), 3, Answer::Remove));
        }
        // Lengths are not checked here: a buffer that is missing counts first.
        for length in [0, 1, 252, 4_096, 4_097, u64::MAX] {
            let after = length;
            let request = Request::List { stick, path, after };
            jobs.push((request, job(33, length, 0), 3, Answer::List));
            let new = length;
            let request = Request::Rename { stick, path, new };
            jobs.push((request, job(36, length, 0), 3, Answer::Rename));
        }
        for position in [0, 1 << 32, u64::MAX] {
            for bytes in [0, 1, 65_536, 65_537, u64::MAX] {
                let read = Request::Read {
                    stick,
                    path,
                    position,
                    bytes,
                };
                jobs.push((read, job(37, position, bytes), 4, Answer::Read));
                let write = Request::Write {
                    stick,
                    path,
                    position,
                    bytes,
                };
                jobs.push((write, job(38, position, bytes), 4, Answer::Write));
            }
        }
        for (request, sent, used, answer) in jobs {
            check(request, sent, used, answer, [0; 4], 0);
        }
    }
}

/// What the page of `files` says about a `how`.
fn how_by_the_page(how: u64) -> Option<How> {
    let has = |bit: u64| how & bit != 0;
    let is_wrong = how >= 64
        || (!has(1) && !has(2))
        || (how & 0b01_0100 != 0 && !has(2))
        || (has(32) && !has(8));
    if is_wrong {
        return None;
    }
    if !has(2) {
        return Some(if has(8) {
            How::MakeAndRead {
                must_be_new: has(32),
            }
        } else {
            How::Read
        });
    }
    let create = match (has(8), has(32)) {
        (false, _) => Create::Never,
        (true, false) => Create::IfMissing,
        (true, true) => Create::MustBeNew,
    };
    Some(How::Write {
        also_read: has(1),
        append: has(4),
        create,
        empty: has(16),
    })
}

/// "`open` | `how`, as in `open` of `files`", and "`how` is not allowed in `files` […]:
/// `InvalidArgument` with the number of the word".
#[test]
fn open_takes_what_files_takes() {
    let numbers = (0..300).chain([1 << 32 | 1, 1 << 63 | 10, u64::MAX]);
    for number in numbers {
        let words = [1, 5, number, 0];
        let decoded = stick_request(0x10_0027, words);
        let Some(how) = how_by_the_page(number) else {
            assert_eq!(decoded, wrong(Argument::Word3), "{number:x}");
            continue;
        };
        let open = stick::Request::Open {
            stick: 1,
            path: 5,
            how,
        };
        let sent = message(0x10_0027, words);
        check(open, sent, 3, stick::Answer::Open, [0; 4], 0);
    }
}

/// "a kind is not 1 or 2 […]: `InvalidArgument` with the number of the word".
#[test]
fn remove_knows_two_kinds() {
    for kind in [0, 3, 0x101, 1 << 32 | 1, u64::MAX] {
        let decoded = stick_request(0x10_0023, [1, 5, kind, 0]);
        assert_eq!(decoded, wrong(Argument::Word3), "{kind:x}");
        let decoded = stick_request(0x10_0023, [1, 5, kind, 1]);
        assert_eq!(decoded, wrong(Argument::Unused), "{kind:x}");
    }
}

/// The steps of both examples, as numbers.
#[test]
fn the_examples_of_both_pages() {
    use stick::Request;

    let how = How::Write {
        also_read: false,
        append: false,
        create: Create::IfMissing,
        empty: false,
    };
    let (stick, path) = (1, 5);
    let open = Request::Open { stick, path, how };
    assert_eq!(open.encode(), message(0x10_0027, [1, 5, 10, 0]));
    let write = Request::Write {
        stick,
        path,
        position: 0,
        bytes: 5,
    };
    assert_eq!(write.encode(), message(0x10_0026, [1, 5, 0, 5]));

    use usb_devices::Request as Device;
    for (order, bytes) in [(1, 31), (2, 36)] {
        let ending = Ending::Worked;
        let done = Device::Done {
            order,
            ending,
            bytes,
        };
        assert_eq!(done.encode(), message(0xf_0014, [order, 0, bytes, 0]));
    }
    let gone = Device::Gone { device: 1 };
    assert_eq!(gone.encode(), message(0xf_0012, [1, 0, 0, 0]));
}

/// Words that are often on a border.
fn word() -> impl Strategy<Value = u64> {
    prop_oneof![
        0_u64..8,
        (0_u32..64).prop_map(|bit| 1 << bit),
        (0_u32..64).prop_map(|bit| (1_u64 << bit).wrapping_sub(1)),
        any::<u64>(),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever a client sends, it is refused, or it is exactly the message that belongs to the
    /// request. So nothing of it is lost without a word. The same goes for answers.
    #[test]
    fn nothing_is_lost(
        operation in 0_u64..48,
        words in [word(), word(), word(), word()],
        has_capability: bool,
    ) {
        let capability = has_capability.then_some(SLOT);
        let sent = Message { capability, ..message(0xf_0000 | operation, words) };
        if let Ok(request) = usb_devices::Request::decode(&sent) {
            let same = request.encode();
            prop_assert_eq!((same.label, same.words), (sent.label, sent.words));
            if let Ok(answer) = usb_devices::Answer::decode(&request, &message(0, words)) {
                prop_assert_eq!(answer.encode(), message(0, words));
            }
        }
        let sent = Message { label: 0x10_0000 | operation, ..sent };
        if let Ok(request) = stick::Request::decode(&sent) {
            let same = request.encode();
            prop_assert_eq!((same.label, same.words), (sent.label, sent.words));
            if let Ok(answer) = stick::Answer::decode(&request, &message(0, words)) {
                prop_assert_eq!(answer.encode(), message(0, words));
            }
        }
    }
}
