//! `docs/spec/usb-devices.md`, version 2.

use std::num::NonZeroU64;

use proptest::prelude::*;
use protocol::usb_devices::{self, Answer, Ending, MAX_BYTES, Order, Request, Task, VERSION};
use protocol::{Argument, Error, Message, TypedAnswer, TypedRequest};

use crate::{
    BUFFER, SLOT, check, check_malformed, check_needs_capability, check_unknown, message, wrong,
};

/// The kinds of orders with their numbers, as the table of the page has them.
#[rustfmt::skip]
const TASKS: [(Task, u64); 9] = [
    (Task::Send { bytes: 31 }, 1 + 31 * 256),
    (Task::Send { bytes: 65_536 }, 1 + 65_536 * 256),
    (Task::Receive { bytes: 1 }, 2 + 256),
    (Task::Receive { bytes: 65_536 }, 2 + 65_536 * 256),
    (Task::Reset, 3),
    (Task::ClearSending, 4),
    (Task::ClearReceiving, 5),
    (Task::Forget, 6),
    (Task::PassOn, 7),
];

fn order(number: u64, device: u64, task: Task, milliseconds: u32) -> Order {
    Order {
        number: NonZeroU64::new(number).unwrap(),
        device,
        task,
        milliseconds,
    }
}

/// "Protocol 15, version 2", and the numbers of the operations.
#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((usb_devices::NUMBER.get(), VERSION.get()), (15, 2));
    assert_eq!(usb_devices::SERVICE, "usb-devices");
    assert_eq!(usb_devices::DISKS_SERVICE, "usb-disks");
    assert_eq!((usb_devices::LISTEN, usb_devices::ARRIVED), (16, 17));
    let others = (usb_devices::GONE, usb_devices::NEXT, usb_devices::DONE);
    assert_eq!(others, (18, 19, 20));
    assert_eq!(usb_devices::LOOKED, 21);
    assert_eq!((usb_devices::BUFFER_PAGES, MAX_BYTES), (16, 16 * 4_096));
    assert_eq!(usb_devices::MAX_CLIENTS, 8);
    assert_eq!(usb_devices::MAX_DEVICE, (1 << 48) - 1);
}

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let arrived = Request::Arrived {
        device: 1,
        maker: 0x0781,
        model: 0x5567,
    };
    let wanted = |is_wanted| Answer::Arrived { is_wanted };
    // Steps 3 and 6 of the example.
    let send = order(1, 1, Task::Send { bytes: 31 }, 10_000);
    let receive = order(2, 1, Task::Receive { bytes: 36 }, 10_000);
    let done = |order, ending, bytes| Request::Done {
        order,
        ending,
        bytes,
    };
    // The request, its operation, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0; 3], 0, describe, [15, 2, 0, 0], 2),
        (Request::Buffer, 1, [0; 3], 0, Answer::Buffer(BUFFER), [9, 16, 0, 0], 2),
        (arrived, 17, [1, 0x5567_0781, 0], 2, wanted(true), [1, 0, 0, 0], 1),
        (arrived, 17, [1, 0x5567_0781, 0], 2, wanted(false), [0; 4], 1),
        (Request::Gone { device: 1 }, 18, [1, 0, 0], 1, Answer::Gone, [0; 4], 0),
        (Request::Next, 19, [0; 3], 0, Answer::Next(None), [0; 4], 4),
        (Request::Next, 19, [0; 3], 0, Answer::Next(Some(send)), [1, 1, 0x1f01, 10_000], 4),
        (Request::Next, 19, [0; 3], 0, Answer::Next(Some(receive)), [2, 1, 0x2402, 10_000], 4),
        (done(1, Ending::Worked, 31), 20, [1, 0, 31], 3, Answer::Done, [0; 4], 0),
        (done(2, Ending::Refused, 0), 20, [2, 1, 0], 3, Answer::Done, [0; 4], 0),
        (done(3, Ending::LineFailed, 7), 20, [3, 2, 7], 3, Answer::Done, [0; 4], 0),
        (done(4, Ending::TookTooLong, 9), 20, [4, 3, 9], 3, Answer::Done, [0; 4], 0),
        (Request::Looked, 21, [0; 3], 0, Answer::Looked, [0; 4], 0),
    ];
    for (request, operation, [first, second, third], used, answer, words, results) in all {
        let sent = message(0xf_0000 + operation, [first, second, third, 0]);
        check(request, sent, used, answer, words, results);
    }
}

#[test]
fn listen_brings_a_capability() {
    let sent = Message {
        capability: Some(SLOT),
        ..message(0xf_0010, [0; 4])
    };
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    check_needs_capability::<Request>(0xf_0010);
}

/// "The number is 0 or 2^48 or more: `InvalidArgument` with 1. Word 2 is 2^32 or more: 2."
#[test]
fn arrived_checks_both_numbers() {
    let decode = |words| Request::decode(&message(0xf_0011, words));
    for device in [0, 1 << 48, u64::MAX] {
        assert_eq!(decode([device, 0, 0, 0]), wrong(Argument::Word1));
        assert_eq!(decode([device, u64::MAX, 0, 0]), wrong(Argument::Word1));
        assert_eq!(decode([device, 0, 0, 1]), wrong(Argument::Unused));
    }
    for names in [1 << 32, u64::MAX] {
        assert_eq!(decode([1, names, 0, 0]), wrong(Argument::Word2));
    }
    let highest = Request::Arrived {
        device: (1 << 48) - 1,
        maker: 0xffff,
        model: 0xffff,
    };
    assert_eq!(decode([(1 << 48) - 1, 0xffff_ffff, 0, 0]), Ok(highest));
}

/// "The result is above 3: `InvalidArgument` with 2." Everything else is left to the server.
#[test]
fn done_checks_only_the_result() {
    let decode = |words| Request::decode(&message(0xf_0014, words));
    for result in [4, 1 << 32, u64::MAX] {
        assert_eq!(decode([1, result, 0, 0]), wrong(Argument::Word2));
    }
    let strange = Request::Done {
        order: 0,
        ending: Ending::Worked,
        bytes: u64::MAX,
    };
    assert_eq!(decode([0, 0, u64::MAX, 0]), Ok(strange));
}

#[test]
fn orders_have_the_kinds_of_the_page() {
    for (task, number) in TASKS {
        assert_eq!(task.number(), number);
        assert_eq!(Task::from_number(number), Some(task));
        assert_eq!(task.bytes(), number >> 8);
    }
    // No kind, no bytes, too many bytes, or bytes where there can be none.
    let wrong = [
        0,
        8,
        1,
        2,
        1 + 65_537 * 256,
        2 + (1 << 63),
        3 + 256,
        6 + 256,
        7 + 256,
    ];
    for number in wrong {
        assert_eq!(Task::from_number(number), None, "{number:#x}");
        check_malformed(&Request::Next, &[[1, 1, number, 5]]);
    }
}

#[test]
fn a_driver_refuses_wrong_answers() {
    let next = [
        // No order, but a device, a kind or a time.
        [0, 1, 0, 0],
        [0, 0, 3, 0],
        [0, 0, 0, 1],
        // A wrong device, and too much time.
        [1, 0, 3, 5],
        [1, 1 << 48, 3, 5],
        [1, 1, 3, 1 << 32],
    ];
    check_malformed(&Request::Next, &next);
    let arrived = Request::Arrived {
        device: 1,
        maker: 0,
        model: 0,
    };
    check_malformed(&arrived, &[[2, 0, 0, 0], [u64::MAX, 0, 0, 0]]);
    check_malformed(&Request::Describe, &[[15, 0, 0, 0], [16, 1, 0, 0]]);
}

#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0xe_0010, 0x10_0010, 0x1_000f_0010]);
    for operation in (2..16).chain(22..=0xffff) {
        check_unknown::<Request>(&[0xf_0000 + operation]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever can be decoded is encoded in the same way again.
    #[test]
    fn random_messages_come_back(
        operation in 0_u64..=23,
        words in proptest::array::uniform4(prop_oneof![Just(0), 0..5_u64, any::<u64>()]),
    ) {
        let sent = message(0xf_0000 + operation, words);
        if let Ok(request) = Request::decode(&sent) {
            prop_assert_eq!(request.encode(), sent);
        } else {
            prop_assert!(words != [0; 4] || !matches!(operation, 0 | 1 | 18..=21));
        }
    }

    /// The same for the answers to `next`.
    #[test]
    fn random_orders_come_back(
        words in (0..3_u64, 0..3_u64, 0..2_000_u64, 0..3_u64),
    ) {
        let sent = message(0, [words.0, words.1, words.2, words.3]);
        if let Ok(answer) = Answer::decode(&Request::Next, &sent) {
            prop_assert_eq!(answer.encode(), sent);
        }
    }
}

/// An error of the server reaches the driver.
#[test]
fn errors_are_those_that_all_servers_share() {
    for error in [
        Error::NotAllowed,
        Error::AlreadyExists,
        Error::NotFound,
        Error::LimitReached,
    ] {
        let answer = Answer::decode(&Request::Next, &error.encode());
        assert_eq!(answer, Err(error.into()));
    }
}
