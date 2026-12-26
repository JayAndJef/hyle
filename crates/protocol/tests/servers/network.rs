//! `docs/spec/network.md`, version 1.

use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use proptest::prelude::*;
use protocol::network::{self, Addresses, Answer, End, Host, Request, State, VERSION};
use protocol::network_cards::CardNumber;
use protocol::{Argument, TypedAnswer, TypedRequest};

use crate::{BUFFER, check, check_malformed, check_unknown, message, wrong};

/// 10.0.2.2, the other computer in the example.
const OTHER: u64 = 0x0a00_0202;

/// 10.0.2.15, the example for an address.
const OWN: u64 = 0x0a00_020f;

fn host() -> Host {
    Host::new(Ipv4Addr::new(10, 0, 2, 2)).unwrap()
}

fn port(port: u16) -> NonZeroU16 {
    NonZeroU16::new(port).unwrap()
}

const fn ping(host: Host, bytes: u64, milliseconds: u64) -> Request {
    Request::Ping {
        host,
        bytes,
        milliseconds,
    }
}

#[test]
fn the_constants_are_those_of_the_page() {
    assert_eq!((network::NUMBER.get(), VERSION.get()), (17, 1));
    let services = (network::SERVICE, network::LISTEN_SERVICE);
    assert_eq!(services, ("network", "network-listen"));
    let operations = [
        network::CONNECT,
        network::FINISH,
        network::LISTEN,
        network::ACCEPT,
        network::STOP_LISTENING,
        network::ENDS,
        network::LOOK_UP,
        network::PING,
        network::STATE,
        network::CARD,
    ];
    assert!(operations.into_iter().eq(16..=25));
    let errors = [
        network::NO_NETWORK,
        network::REFUSED,
        network::TIMED_OUT,
        network::RESET,
        network::NO_ANSWER,
    ];
    assert!(errors.map(|error| error.number()).into_iter().eq(100..=104));
    assert_eq!(network::BUFFER_PAGES, 16);
}

/// The table "Limits".
#[test]
fn the_limits_are_those_of_the_page() {
    assert_eq!((network::MAX_CLIENTS, network::MAX_WAITING), (32, 30));
    assert_eq!((network::MAX_LOOK_UPS, network::MAX_PINGS), (8, 8));
    let connections = (network::MAX_OWN_CONNECTIONS, network::MAX_CONNECTIONS);
    assert_eq!((connections, network::MAX_FROM_OUTSIDE), ((16, 32), 16));
    let listeners = (network::MAX_OWN_LISTENERS, network::MAX_LISTENERS);
    assert_eq!((listeners, network::MAX_PENDING), ((2, 4), 4));
    assert_eq!(network::MAX_BYTES, 65_535);
    assert_eq!((network::MAX_NAME, network::MAX_ADDRESSES), (253, 4));
    assert_eq!(network::MAX_PING_BYTES, 548);
    assert_eq!(network::MAX_PING_TIME, 10_000);
}

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let connect = Request::Connect {
        host: host(),
        port: port(80),
    };
    let other = End {
        address: Ipv4Addr::new(10, 0, 2, 2),
        port: port(80),
    };
    let own = End {
        address: Ipv4Addr::new(10, 0, 2, 15),
        port: port(49_152),
    };
    let accept = Answer::Accept { stream: 7, other };
    let look_up = |length| Request::LookUp { length };
    let found = |count| Answer::LookUp { count };
    let time = |microseconds| Answer::Ping { microseconds };
    let (first, last) = (ping(host(), 0, 1), ping(host(), 548, 10_000));
    let card = Answer::Card {
        card: CardNumber::new(0x5254_0012_3456).unwrap(),
        received: 5,
        sent: u64::MAX,
    };
    let card_words = [0x5254_0012_3456, 5, u64::MAX, 0];
    // The request, its operation, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0; 3], 0, describe, [17, 1, 0, 0], 2),
        (Request::Buffer, 1, [0; 3], 0, Answer::Buffer(BUFFER), [9, 16, 0, 0], 2),
        // Step 2 of the example.
        (connect, 16, [OTHER, 80, 0], 2, Answer::Connect { stream: 7 }, [7, 0, 0, 0], 1),
        (Request::Finish { stream: 7 }, 17, [7, 0, 0], 1, Answer::Finish, [0; 4], 0),
        (Request::Listen { port: port(80) }, 18, [80, 0, 0], 1, Answer::Listen { listener: 8 }, [8, 0, 0, 0], 1),
        (Request::Listen { port: port(65_535) }, 18, [65_535, 0, 0], 1, Answer::Listen { listener: 9 }, [9, 0, 0, 0], 1),
        (Request::Accept { listener: 8 }, 19, [8, 0, 0], 1, accept, [7, OTHER, 80, 0], 3),
        (Request::StopListening { listener: 8 }, 20, [8, 0, 0], 1, Answer::StopListening, [0; 4], 0),
        (Request::Ends { stream: 7 }, 21, [7, 0, 0], 1, Answer::Ends { own, other }, [OWN, 49_152, OTHER, 80], 4),
        (look_up(1), 22, [1, 0, 0], 1, found(1), [1, 0, 0, 0], 1),
        (look_up(254), 22, [254, 0, 0], 1, found(4), [4, 0, 0, 0], 1),
        (first, 23, [OTHER, 0, 1], 3, time(0), [0; 4], 1),
        (last, 23, [OTHER, 548, 10_000], 3, time(1_234), [1_234, 0, 0, 0], 1),
        (Request::Card, 25, [0; 3], 0, card, card_words, 3),
    ];
    for (request, operation, [first, second, third], used, answer, words, results) in all {
        let sent = message(0x11_0000 + operation, [first, second, third, 0]);
        check(request, sent, used, answer, words, results);
    }
}

#[test]
fn state_says_how_far_the_network_is() {
    let ready = |bits, router, name_server| {
        State::Ready(Addresses {
            own: Ipv4Addr::new(10, 0, 2, 15),
            network_bits: bits,
            router,
            name_server,
        })
    };
    let router = Some(Ipv4Addr::new(10, 0, 2, 2));
    let name_server = Some(Ipv4Addr::new(10, 0, 2, 3));
    let own = |bits: u64| (bits << 32) | OWN;
    for (state, words) in [
        (State::NoCard, [0; 4]),
        (State::NoCable, [1, 0, 0, 0]),
        (State::NoAddress, [2, 0, 0, 0]),
        (
            ready(24, router, name_server),
            [3, own(24), OTHER, 0x0a00_0203],
        ),
        (ready(0, None, None), [3, own(0), 0, 0]),
        (ready(32, None, name_server), [3, own(32), 0, 0x0a00_0203]),
    ] {
        let sent = message(0x11_0018, [0; 4]);
        check(Request::State, sent, 0, Answer::State(state), words, 4);
    }
    let answers = [
        [4, 0, 0, 0],
        // "The words 2 to 4 are 0, unless word 1 is 3."
        [0, 1, 0, 0],
        [1, 0, 1, 0],
        [2, 0, 0, 1],
        // Ready, but no address, too many bits, or a word that is no address.
        [3, 24 << 32, 0, 0],
        [3, own(33), 0, 0],
        [3, own(256 + 24), 0, 0],
        [3, own(24), 1 << 32, 0],
        [3, own(24), 0, 1 << 32],
    ];
    check_malformed(&Request::State, &answers);
}

/// "Not to 0.0.0.0/8, 127.0.0.0/8, or from 224.0.0.0 on." "An address that `net` does not use,
/// or one above 32 bits: `InvalidArgument` with 1. No port: 2." For `ping`, "2 for too many bytes
/// and 3 for the time".
#[test]
fn only_addresses_of_single_computers_are_taken() {
    let connect = |words| Request::decode(&message(0x11_0010, words));
    let ping = |words| Request::decode(&message(0x11_0017, words));
    for address in [
        0,
        0x00ff_ffff,
        0x7f00_0000,
        0x7f00_0001,
        0x7fff_ffff,
        0xe000_0000,
        0xf000_0000,
        0xffff_ffff,
        1 << 32,
        (1 << 32) + OTHER,
        u64::MAX,
    ] {
        // The first wrong word counts.
        assert_eq!(connect([address, 0, 0, 0]), wrong(Argument::Word1));
        assert_eq!(connect([address, 80, 1, 0]), wrong(Argument::Unused));
        assert_eq!(ping([address, 549, 0, 0]), wrong(Argument::Word1));
    }
    for address in [
        0x0100_0000,
        0x7eff_ffff,
        0x8000_0000,
        0xc0a8_0001,
        0xdfff_ffff,
    ] {
        assert!(connect([address, 1, 0, 0]).is_ok(), "{address:x}");
        assert!(ping([address, 56, 1_000, 0]).is_ok(), "{address:x}");
    }
}

#[test]
fn ports_lengths_and_times_have_their_limits() {
    let decode = |operation: u64, words| Request::decode(&message(0x11_0000 + operation, words));
    for port in [0, 65_536, 65_536 + 80, u64::MAX] {
        assert_eq!(decode(16, [OTHER, port, 0, 0]), wrong(Argument::Word2));
        assert_eq!(decode(18, [port, 0, 0, 0]), wrong(Argument::Word1));
    }
    for length in [0, 255, 256 + 5, u64::MAX] {
        assert_eq!(decode(22, [length, 0, 0, 0]), wrong(Argument::Word1));
    }
    for bytes in [549, 1 << 32, u64::MAX] {
        assert_eq!(decode(23, [OTHER, bytes, 0, 0]), wrong(Argument::Word2));
    }
    for time in [0, 10_001, u64::MAX] {
        assert_eq!(decode(23, [OTHER, 548, time, 0]), wrong(Argument::Word3));
    }
}

#[test]
fn a_client_refuses_wrong_answers() {
    let accept = [[7, 1 << 32, 80, 0], [7, OTHER, 0, 0], [7, OTHER, 65_536, 0]];
    check_malformed(&Request::Accept { listener: 8 }, &accept);
    let ends = [
        [1 << 32, 1, OTHER, 80],
        [OWN, 0, OTHER, 80],
        [OWN, 1, 1 << 32, 80],
        [OWN, 1, OTHER, 65_536],
    ];
    check_malformed(&Request::Ends { stream: 7 }, &ends);
    // No address is `NotFound`, and not a success.
    let look_up = Request::LookUp { length: 1 };
    check_malformed(&look_up, &[[0; 4], [5, 0, 0, 0], [u64::MAX, 0, 0, 0]]);
    check_malformed(&Request::Card, &[[0; 4], [1 << 40, 1, 1, 0]]);
    check_malformed(&Request::Describe, &[[17, 0, 0, 0], [5, 1, 0, 0]]);
}

#[test]
fn all_other_operations_are_unknown() {
    check_unknown::<Request>(&[0, 0x10_0010, 0x12_0010, 0x1_0011_0010]);
    for operation in (2..16).chain(26..=0xffff) {
        check_unknown::<Request>(&[0x11_0000 + operation]);
    }
}

/// "Parts with 1 to 63 characters each from `a` to `z`, `A` to `Z`, `0` to `9`, `-` and `_`,
/// with dots between them, and has at most 253 characters. A dot at the end is allowed."
#[test]
fn names_are_those_of_the_page() {
    let part = "a".repeat(63);
    let longest = format!("{part}.{part}.{part}.{}", &part[..61]);
    assert_eq!(longest.len(), 253);
    let right = [
        "a".to_owned(),
        "example.org".to_owned(),
        "Example.ORG.".to_owned(),
        "10.0.2.2".to_owned(),
        "-_-.0".to_owned(),
        part.clone(),
        format!("{longest}."),
        longest.clone(),
    ];
    for name in right {
        assert!(network::is_name(name.as_bytes()), "{name}");
    }
    let wrong = [
        String::new(),
        ".".to_owned(),
        "..".to_owned(),
        ".org".to_owned(),
        "example..org".to_owned(),
        "example.org..".to_owned(),
        "two words".to_owned(),
        "a\0".to_owned(),
        "a/b".to_owned(),
        "ü".to_owned(),
        format!("{part}a"),
        format!("{longest}a"),
        format!("b.{longest}"),
    ];
    for name in wrong {
        assert!(!network::is_name(name.as_bytes()), "{name}");
    }
    // Each byte alone.
    for byte in 0..=u8::MAX {
        let is_allowed = matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_');
        assert_eq!(network::is_name(&[byte]), is_allowed, "{byte}");
    }
}

/// "With 4 bytes each and the lowest byte first."
#[test]
fn addresses_in_the_buffer_begin_with_the_last_part() {
    let address = Ipv4Addr::new(10, 0, 2, 15);
    assert_eq!(u64::from(u32::from(address)), OWN);
    assert_eq!(network::to_buffer(address), [15, 2, 0, 10]);
    assert_eq!(network::from_buffer([15, 2, 0, 10]), address);
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever can be decoded is encoded in the same way again.
    #[test]
    fn random_messages_come_back(
        operation in 0_u64..=26,
        words in proptest::array::uniform4(
            prop_oneof![3 => Just(0), 3 => 0..600_u64, 2 => 0..1_u64 << 33, 1 => any::<u64>()],
        ),
    ) {
        let sent = message(0x11_0000 + operation, words);
        if let Ok(request) = Request::decode(&sent) {
            prop_assert_eq!(request.encode(), sent);
        } else {
            let needs_nothing = matches!(operation, 0 | 1 | 17 | 19..=21 | 24 | 25);
            prop_assert!(words != [0; 4] || !needs_nothing);
        }
    }

    /// The same for the answers with the most rules.
    #[test]
    fn random_answers_come_back(
        words in proptest::array::uniform4(
            prop_oneof![2 => Just(0), 3 => 0..5_u64, 2 => 0..1_u64 << 38, 1 => any::<u64>()],
        ),
    ) {
        let sent = message(0, words);
        for request in [
            Request::State,
            Request::Card,
            Request::Ends { stream: 1 },
            Request::Accept { listener: 1 },
        ] {
            if let Ok(answer) = Answer::decode(&request, &sent) {
                prop_assert_eq!(answer.encode(), sent);
            }
        }
    }
}
