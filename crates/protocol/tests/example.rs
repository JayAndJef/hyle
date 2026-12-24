//! Tests of protocol 3 against `docs/spec/example-server.md`, and of a small server and
//! its clients without a kernel.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use std::collections::HashMap;
use std::num::NonZeroU64;

use abi::SlotName;
use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::example::{Answer, NUMBER, Request, SUM_TOO_LARGE, VERSION};
use protocol::{
    Argument, Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest, serve,
};

const UNUSED: Error = Error::InvalidArgument(Argument::Unused);
const WRONG_NAME: Error = Error::InvalidArgument(Argument::Word1);

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// Values for a word: ends of the range, parts of names, and parts that no name has.
const WORDS: [u64; 8] = [
    0,
    1,
    0x7265_7773_6e61,
    0x6161_6161_6161_6161,
    0x6161_0061_6161_6161,
    0x2061_6161,
    0xff61_6161_6161_6161,
    u64::MAX,
];

/// Every combination of four of them.
fn all_words() -> impl Iterator<Item = [u64; 4]> {
    let count = WORDS.len();
    (0..count.pow(4))
        .map(move |number| [0, 1, 2, 3].map(|position| WORDS[number / count.pow(position) % count]))
}

/// Returns whether three words hold a name, as the specification says.
fn is_name(words: &[u64]) -> bool {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let length = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    length > 0
        && bytes[..length]
            .iter()
            .all(|byte| (0x21..=0x7e).contains(byte))
}

/// What the page says about a message: `None` if it is a valid request.
fn expected_error(label: u64, words: [u64; 4]) -> Option<Error> {
    let (used, has_name) = match label {
        0x3_0000 => (0, false),
        0x3_0010 => (2, false),
        0x3_0011 => (4, true),
        0x3_0012 => (3, true),
        _ => return Some(Error::UnknownOperation),
    };
    if words[used..].iter().any(|word| *word != 0) {
        Some(UNUSED)
    } else if has_name && !is_name(&words[..3]) {
        Some(WRONG_NAME)
    } else {
        None
    }
}

/// Checks a message against the page, and that a valid one encodes to the same again.
fn check(message: &Message) {
    let request = Request::decode(message);
    assert_eq!(request.err(), expected_error(message.label, message.words));
    if let Ok(request) = request {
        assert_eq!(request.encode(), *message);
    }
}

#[test]
fn every_request_of_the_page_has_its_numbers() {
    let long = name("abcdefghijklmnopqrstuvwx");
    let long_words = [
        0x6867_6665_6463_6261,
        0x706f_6e6d_6c6b_6a69,
        0x7877_7675_7473_7271,
    ];
    let [first, second, third] = long_words;
    for (request, label, words) in [
        (Request::Describe, 0x3_0000, [0; 4]),
        (
            Request::Add {
                left: 20,
                right: 22,
            },
            0x3_0010,
            [20, 22, 0, 0],
        ),
        (
            Request::Remember {
                name: name("answer"),
                number: 42,
            },
            0x3_0011,
            [0x7265_7773_6e61, 0, 0, 42],
        ),
        (
            Request::Remember {
                name: long,
                number: u64::MAX,
            },
            0x3_0011,
            [first, second, third, u64::MAX],
        ),
        (
            Request::Recall {
                name: name("answer"),
            },
            0x3_0012,
            [0x7265_7773_6e61, 0, 0, 0],
        ),
        (
            Request::Recall { name: long },
            0x3_0012,
            [first, second, third, 0],
        ),
    ] {
        assert_eq!(request.encode(), message(label, words));
        assert_eq!(Request::decode(&message(label, words)), Ok(request));
    }
}

#[test]
fn every_combination_of_words_is_checked_like_the_page() {
    for words in all_words() {
        for label in [0x3_0000, 0x3_0001, 0x3_0010, 0x3_0011, 0x3_0012] {
            check(&message(label, words));
        }
    }
}

#[test]
fn every_other_operation_is_unknown() {
    for operation in 0..=0xffff {
        // Words that are wrong for every operation: this error comes first.
        for words in [[0; 4], [u64::MAX; 4]] {
            check(&message(0x3_0000 + operation, words));
        }
    }
}

#[test]
fn every_other_protocol_is_unknown() {
    for protocol in (0..=0xffff).filter(|protocol| *protocol != 3) {
        for operation in [0, 1, 16, 17, 18] {
            let label = protocol * 65_536 + operation;
            let result = Request::decode(&message(label, [0; 4]));
            assert_eq!(result, Err(Error::UnknownOperation));
        }
    }
    for label in [abi::FAULT, (1 << 32) + 0x3_0010, u64::MAX] {
        let result = Request::decode(&message(label, [0; 4]));
        assert_eq!(result, Err(Error::UnknownOperation));
    }
}

#[test]
fn the_first_error_counts() {
    // A wrong name, and a word that is not used and not 0.
    let both = message(0x3_0012, [0, 0, 0, 1]);
    assert_eq!(Request::decode(&both), Err(UNUSED));
    // An unknown operation as well.
    let all = message(0x3_0013, [0, 0, 0, 1]);
    assert_eq!(Request::decode(&all), Err(Error::UnknownOperation));
}

#[test]
fn a_capability_that_nobody_asked_for_changes_nothing() {
    let request = Request::Add { left: 1, right: 2 };
    let sent = request.encode().with_capability(SlotName::own(9));
    assert_eq!(Request::decode(&sent), Ok(request));

    let answer = Answer::Add { sum: 3 };
    let sent = answer.encode().with_capability(SlotName::own(9));
    assert_eq!(Answer::decode(&request, &sent), Ok(answer));
}

#[test]
fn every_answer_of_the_page_has_its_numbers() {
    let describe = Request::Describe;
    let add = Request::Add {
        left: 20,
        right: 22,
    };
    let remember = Request::Remember {
        name: name("answer"),
        number: 42,
    };
    let recall = Request::Recall {
        name: name("answer"),
    };
    for (request, answer, words) in [
        (
            describe,
            Answer::Describe { version: VERSION },
            [3, 1, 0, 0],
        ),
        (add, Answer::Add { sum: 42 }, [42, 0, 0, 0]),
        (remember, Answer::Remember, [0; 4]),
        (recall, Answer::Recall { number: 42 }, [42, 0, 0, 0]),
        (recall, Answer::Recall { number: 0 }, [0; 4]),
    ] {
        assert_eq!(answer.encode(), message(0, words));
        assert_eq!(Answer::decode(&request, &message(0, words)), Ok(answer));
        for error in [Error::Gone, UNUSED, SUM_TOO_LARGE] {
            assert_eq!(
                Answer::decode(&request, &error.encode()),
                Err(Failure::Error(error))
            );
        }
    }
    assert_eq!(SUM_TOO_LARGE.encode(), message(100, [0; 4]));
}

#[test]
fn an_answer_that_breaks_the_protocol_is_malformed() {
    let requests = [
        // The request, and how many words its answer uses.
        (Request::Describe, 2),
        (Request::Add { left: 1, right: 2 }, 1),
        (
            Request::Remember {
                name: name("a"),
                number: 1,
            },
            0,
        ),
        (Request::Recall { name: name("a") }, 1),
    ];
    for words in all_words() {
        for (request, used) in requests {
            let sent = message(0, words);
            let mut valid = words[used..].iter().all(|word| *word == 0);
            if request == Request::Describe {
                valid &= words[0] == 3 && words[1] != 0;
            }
            match Answer::decode(&request, &sent) {
                Ok(answer) => {
                    assert!(valid, "{sent:?}");
                    assert_eq!(answer.encode(), sent);
                }
                Err(failure) => {
                    assert!(!valid, "{sent:?}");
                    assert_eq!(failure, Failure::Malformed);
                }
            }
        }
    }
}

#[test]
fn describe_accepts_later_versions_but_no_other_protocol() {
    let decode = |words| Answer::decode(&Request::Describe, &message(0, words));
    let version = NonZeroU64::new(7).unwrap();
    assert_eq!(decode([3, 7, 0, 0]), Ok(Answer::Describe { version }));
    assert_eq!(decode([3, 0, 0, 0]), Err(Failure::Malformed));
    assert_eq!(decode([2, 1, 0, 0]), Err(Failure::Malformed));
    // The lower 16 bits alone would be right.
    assert_eq!(decode([0x1_0003, 1, 0, 0]), Err(Failure::Malformed));
    assert_eq!((NUMBER.get(), VERSION.get()), (3, 1));
}

/// Labels near those of the protocol, and any others.
fn any_label() -> impl Strategy<Value = u64> {
    prop_oneof![0x3_0000..0x3_0020_u64, 0..0x5_0000_u64, any::<u64>()]
}

/// Words that are often 0 or part of a name, and any others.
fn any_words() -> impl Strategy<Value = [u64; 4]> {
    let word = prop_oneof![
        3 => Just(0_u64),
        2 => any::<[u8; 8]>().prop_map(|bytes| {
            u64::from_le_bytes(bytes.map(|byte| b'!' + byte % 94))
        }),
        1 => any::<u64>(),
    ];
    proptest::array::uniform4(word)
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_requests_are_checked_like_the_page(label in any_label(), words in any_words()) {
        check(&message(label, words));
    }

    #[test]
    fn random_answers_encode_to_the_same_again(
        label in prop_oneof![3 => Just(0_u64), 2 => 0..12_u64, 1 => any::<u64>()],
        words in any_words(),
        which in 0..4_usize,
    ) {
        let name = name("a");
        let request = [
            Request::Describe,
            Request::Add { left: 1, right: 2 },
            Request::Remember { name, number: 1 },
            Request::Recall { name },
        ][which];
        let sent = message(label, words);
        match Answer::decode(&request, &sent) {
            Ok(answer) => prop_assert_eq!(answer.encode(), sent),
            Err(Failure::Error(error)) => prop_assert_eq!(error.encode(), sent),
            Err(Failure::Malformed) => {}
        }
    }
}

/// A server that keeps at most two numbers.
#[derive(Default)]
struct Server {
    numbers: HashMap<(ProgramNumber, Name), u64>,
}

impl Server {
    fn handle(&mut self, client: ProgramNumber, request: Request) -> Result<Answer, Error> {
        match request {
            Request::Describe => Ok(Answer::Describe { version: VERSION }),
            Request::Add { left, right } => {
                let sum = left.checked_add(right).ok_or(SUM_TOO_LARGE)?;
                Ok(Answer::Add { sum })
            }
            Request::Remember { name, number } => {
                let key = (client, name);
                if self.numbers.len() == 2 && !self.numbers.contains_key(&key) {
                    return Err(Error::LimitReached);
                }
                self.numbers.insert(key, number);
                Ok(Answer::Remember)
            }
            Request::Recall { name } => {
                let number = self.numbers.get(&(client, name)).copied();
                number
                    .map(|number| Answer::Recall { number })
                    .ok_or(Error::NotFound)
            }
        }
    }

    /// What a client gets for its request.
    fn call(&mut self, client: u64, request: Request) -> Result<Answer, Failure> {
        let client = ProgramNumber::new(client).unwrap();
        let answer = serve(&request.encode(), |request| self.handle(client, request));
        Answer::decode(&request, &answer)
    }
}

#[test]
fn a_server_and_its_clients_work_without_a_kernel() {
    let mut server = Server::default();
    let remember = |text, number| Request::Remember {
        name: name(text),
        number,
    };
    let recall = |text| Request::Recall { name: name(text) };
    let number = |number| Ok(Answer::Recall { number });

    let version = Ok(Answer::Describe { version: VERSION });
    assert_eq!(server.call(12, Request::Describe), version);
    let largest = Request::Add {
        left: u64::MAX,
        right: 0,
    };
    assert_eq!(server.call(12, largest), Ok(Answer::Add { sum: u64::MAX }));
    let too_large = Request::Add {
        left: u64::MAX,
        right: 1,
    };
    assert_eq!(server.call(12, too_large), Err(SUM_TOO_LARGE.into()));

    assert_eq!(
        server.call(12, recall("answer")),
        Err(Error::NotFound.into())
    );
    assert_eq!(
        server.call(12, remember("answer", 42)),
        Ok(Answer::Remember)
    );
    assert_eq!(server.call(12, recall("answer")), number(42));
    // Each program has names of its own.
    assert_eq!(
        server.call(13, recall("answer")),
        Err(Error::NotFound.into())
    );
    assert_eq!(server.call(13, remember("answer", 7)), Ok(Answer::Remember));
    assert_eq!(server.call(12, recall("answer")), number(42));
    // The server is full, but can still replace a number.
    assert_eq!(
        server.call(12, remember("other", 1)),
        Err(Error::LimitReached.into())
    );
    assert_eq!(
        server.call(12, remember("answer", 43)),
        Ok(Answer::Remember)
    );
    assert_eq!(server.call(12, recall("answer")), number(43));
}

#[test]
fn a_wrong_request_never_reaches_the_server() {
    let never = |_: Request| -> Result<Answer, Error> { panic!("the request is wrong") };
    let answer = serve(&message(0x3_0010, [1, 2, 0, 1]), never);
    assert_eq!(answer, message(2, [0; 4]));
    let answer = serve(&message(0x3_0011, [0, 0, 0, 1]), never);
    assert_eq!(answer, message(2, [1, 0, 0, 0]));
    let answer = serve(&message(abi::FAULT, [14, 0, 0, 0]), never);
    assert_eq!(answer, message(1, [0; 4]));
}
