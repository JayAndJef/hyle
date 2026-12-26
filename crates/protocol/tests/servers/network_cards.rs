//! `docs/spec/network-cards.md`, version 1.

use proptest::prelude::*;
use protocol::common::Buffer;
use protocol::network_cards::{self, Answer, CardNumber, Request, VERSION};
use protocol::{Argument, Message, TypedAnswer, TypedRequest};

use crate::{SLOT, check, check_malformed, check_needs_capability, check_unknown, message, wrong};

/// The card of the example.
const CARD: u64 = 0x5254_0012_3456;

fn card() -> CardNumber {
    CardNumber::new(CARD).unwrap()
}

#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((network_cards::NUMBER.get(), VERSION.get()), (18, 1));
    assert_eq!(network_cards::SERVICE, "network-cards");
    let operations = [
        network_cards::LISTEN,
        network_cards::ARRIVED,
        network_cards::GONE,
        network_cards::CABLE,
        network_cards::EXCHANGE,
    ];
    assert!(operations.into_iter().eq(16..=20));
    // "128 places with 2,048 bytes each", in "64 Pages".
    let (places, size) = (network_cards::PLACES, network_cards::PLACE_SIZE);
    assert_eq!((places, size), (128, 2_048));
    assert_eq!(network_cards::BUFFER_PAGES, 64);
    assert_eq!(places * size, 64 * 4_096);
    let halves = (network_cards::MOST_PACKETS, network_cards::FIRST_TO_SEND);
    assert_eq!(halves, (64, 64));
    // "It has 14 to 1,514 bytes", and "begins at byte 16 of the place".
    let packet = (network_cards::MIN_PACKET, network_cards::MAX_PACKET);
    assert_eq!((packet, network_cards::PACKET_START), ((14, 1_514), 16));
    assert_eq!(network_cards::MIN_LARGEST, 590);
    assert_eq!(network_cards::MAX_CLIENTS, 4);
}

#[test]
fn messages_are_those_of_the_page() {
    let buffer = Buffer {
        number: 9,
        pages: 64,
    };
    let describe = Answer::Describe { version: VERSION };
    let arrived = |has_cable, largest| Request::Arrived {
        card: card(),
        has_cable,
        largest,
    };
    let wanted = |is_wanted| Answer::Arrived { is_wanted };
    let cable = |has_cable| Request::Cable { has_cable };
    let exchange = |arrived, room| Request::Exchange { arrived, room };
    let send = |count, has_more| Answer::Exchange { count, has_more };
    // The request, its operation, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0; 3], 0, describe, [18, 1, 0, 0], 2),
        (Request::Buffer, 1, [0; 3], 0, Answer::Buffer(buffer), [9, 64, 0, 0], 2),
        (arrived(true, 1_514), 17, [CARD, 1, 1_514], 3, wanted(true), [1, 0, 0, 0], 1),
        (arrived(false, 590), 17, [CARD, 0, 590], 3, wanted(false), [0; 4], 1),
        (Request::Gone, 18, [0; 3], 0, Answer::Gone, [0; 4], 0),
        (cable(true), 19, [1, 0, 0], 1, Answer::Cable, [0; 4], 0),
        (cable(false), 19, [0; 3], 1, Answer::Cable, [0; 4], 0),
        // Steps 2 and 4 of the example.
        (exchange(0, 64), 20, [0, 64, 0], 2, send(1, false), [1, 0, 0, 0], 2),
        (exchange(1, 64), 20, [1, 64, 0], 2, send(1, false), [1, 0, 0, 0], 2),
        (exchange(64, 64), 20, [64, 64, 0], 2, send(64, true), [64, 1, 0, 0], 2),
        (exchange(64, 0), 20, [64, 0, 0], 2, send(0, true), [0, 1, 0, 0], 2),
        (exchange(0, 0), 20, [0; 3], 2, send(0, false), [0; 4], 2),
    ];
    for (request, operation, [first, second, third], used, answer, words, results) in all {
        let sent = message(0x12_0000 + operation, [first, second, third, 0]);
        check(request, sent, used, answer, words, results);
    }
}

#[test]
fn listen_brings_a_capability() {
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x12_0010, [0; 4])
    };
    let listen = Request::Listen { notification: SLOT };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    check_needs_capability::<Request>(0x12_0010);
}

/// "The number is 0, 2^48 or more, or one for groups, with bit 40 set: `InvalidArgument` with 1.
/// Word 2 is above 1: 2. Word 3 is no such size: 3."
#[test]
fn arrived_checks_its_words_in_order() {
    let decode = |words| Request::decode(&message(0x12_0011, words));
    for number in [0, 1 << 40, CARD | (1 << 40), 1 << 48, u64::MAX] {
        assert_eq!(decode([number, 2, 0, 0]), wrong(Argument::Word1));
        assert_eq!(decode([number, 2, 0, 1]), wrong(Argument::Unused));
    }
    for has_cable in [2, 1 << 32, u64::MAX] {
        assert_eq!(decode([CARD, has_cable, 0, 0]), wrong(Argument::Word2));
    }
    for largest in [0, 589, 1_515, (1 << 32) + 1_514, u64::MAX] {
        assert_eq!(decode([CARD, 1, largest, 0]), wrong(Argument::Word3));
    }
    for number in [1, (1 << 48) - 1 - (1 << 40)] {
        assert!(decode([number, 0, 590, 0]).is_ok());
    }
}

#[test]
fn the_other_words_are_checked_too() {
    let decode = |operation: u64, words| Request::decode(&message(0x12_0000 + operation, words));
    for word in [2, 1 << 32, u64::MAX] {
        assert_eq!(decode(19, [word, 0, 0, 0]), wrong(Argument::Word1));
    }
    for word in [65, 1 << 32, u64::MAX] {
        assert_eq!(decode(20, [word, word, 0, 0]), wrong(Argument::Word1));
        assert_eq!(decode(20, [64, word, 0, 0]), wrong(Argument::Word2));
    }
}

#[test]
fn a_card_number_has_its_first_byte_on_top() {
    assert_eq!(card().bytes(), [0x52, 0x54, 0, 0x12, 0x34, 0x56]);
    assert_eq!(card().to_string(), "52:54:00:12:34:56");
    assert_eq!(CardNumber::from_bytes(card().bytes()), Some(card()));
    // For all computers, for groups, and none at all.
    for bytes in [[0xff; 6], [1, 0, 0x5e, 0, 0, 1], [0; 6]] {
        assert_eq!(CardNumber::from_bytes(bytes), None);
    }
}

#[test]
fn a_driver_refuses_wrong_answers() {
    let arrived = Request::Arrived {
        card: card(),
        has_cable: true,
        largest: 1_514,
    };
    check_malformed(&arrived, &[[2, 0, 0, 0], [u64::MAX, 0, 0, 0]]);
    // More packets than the driver has room for, and neither yes nor no.
    let exchange = |room| Request::Exchange { arrived: 0, room };
    check_malformed(&exchange(64), &[[65, 0, 0, 0], [0, 2, 0, 0]]);
    check_malformed(&exchange(3), &[[4, 0, 0, 0], [u64::MAX, 1, 0, 0]]);
    check_malformed(&exchange(0), &[[1, 0, 0, 0]]);
    check_malformed(&Request::Describe, &[[18, 0, 0, 0], [17, 1, 0, 0]]);
}

#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0x11_0011, 0x13_0011, 0x1_0012_0011]);
    for operation in (2..16).chain(21..=0xffff) {
        check_unknown::<Request>(&[0x12_0000 + operation]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever can be decoded is encoded in the same way again.
    #[test]
    fn random_messages_come_back(
        operation in 0_u64..=21,
        words in proptest::array::uniform4(
            prop_oneof![3 => Just(0), 3 => 0..3_u64, 2 => 580..1_520_u64, 1 => any::<u64>()],
        ),
    ) {
        let sent = message(0x12_0000 + operation, words);
        if let Ok(request) = Request::decode(&sent) {
            prop_assert_eq!(request.encode(), sent);
        } else {
            prop_assert!(words != [0; 4] || !matches!(operation, 0 | 1 | 18..=20));
        }
    }

    #[test]
    fn random_answers_come_back(room in 0..=64_u64, count in 0..70_u64, more in 0..3_u64) {
        let sent = message(0, [count, more, 0, 0]);
        let answer = Answer::decode(&Request::Exchange { arrived: 0, room }, &sent);
        prop_assert_eq!(answer.is_ok(), count <= room && more <= 1);
        if let Ok(answer) = answer {
            prop_assert_eq!(answer.encode(), sent);
        }
    }
}
