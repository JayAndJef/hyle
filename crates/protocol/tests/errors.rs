//! Tests of errors as answers.

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::{Argument, Error, ErrorNumber, Failure, Message};

/// The errors without an argument, with their numbers from the specification.
const PLAIN: [(u64, Error); 8] = [
    (1, Error::UnknownOperation),
    (3, Error::NotFound),
    (4, Error::NotAllowed),
    (5, Error::AlreadyExists),
    (6, Error::LimitReached),
    (7, Error::OutOfMemory),
    (8, Error::Gone),
    (9, Error::NotYet),
];

/// The arguments, with their numbers from the specification.
const ARGUMENTS: [(u64, Argument); 6] = [
    (0, Argument::Unused),
    (1, Argument::Word1),
    (2, Argument::Word2),
    (3, Argument::Word3),
    (4, Argument::Word4),
    (5, Argument::Capability),
];

fn answer(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// Checks that `error` and `message` turn into each other.
fn check(error: Error, message: &Message) {
    assert_eq!(error.number(), message.label);
    assert_eq!(error.encode(), *message);
    assert_eq!(Error::decode(message), Some(error));
    assert_eq!(message.results::<0>(), Err(Failure::Error(error)));
    assert_eq!(message.results::<4>(), Err(Failure::Error(error)));
}

#[test]
fn common_errors_have_the_numbers_of_the_specification() {
    for (number, error) in PLAIN {
        check(error, &answer(number, [0; 4]));
    }
    for (number, argument) in ARGUMENTS {
        assert_eq!(argument.number(), number);
        assert_eq!(Argument::from_number(number), Some(argument));
        check(
            Error::InvalidArgument(argument),
            &answer(2, [number, 0, 0, 0]),
        );
    }
}

#[test]
fn only_errors_without_a_name_have_an_error_number() {
    for number in 0..=9 {
        assert_eq!(ErrorNumber::new(number), None);
    }
    for number in [10, 99, ErrorNumber::FIRST_OWN, 0xfa17, u64::MAX] {
        let other = ErrorNumber::new(number).expect("it has no name");
        assert_eq!(other.get(), number);
        check(Error::Other(other), &answer(number, [0; 4]));
    }
    assert_eq!(ErrorNumber::FIRST_OWN, 100);
}

#[test]
fn an_error_with_other_words_is_malformed() {
    for label in (1..=10).chain([99, 100, u64::MAX]) {
        for position in 0..4 {
            for word in [1, 5, 6, u64::MAX] {
                let mut message = answer(label, [0; 4]);
                message.words[position] = word;
                let allowed = label == 2 && position == 0 && word <= 5;
                assert_eq!(Error::decode(&message).is_some(), allowed, "{message:?}");
                if !allowed {
                    assert_eq!(message.results::<4>(), Err(Failure::Malformed));
                }
            }
        }
    }
}

#[test]
fn success_is_not_an_error() {
    assert_eq!(Error::decode(&answer(0, [0; 4])), None);
    assert_eq!(answer(0, [0; 4]).results(), Ok([]));
    assert_eq!(answer(0, [1, 2, 3, 4]).results(), Ok([1, 2, 3, 4]));
}

#[test]
fn only_the_words_after_the_used_ones_must_be_0() {
    for used in 0..=4 {
        for position in 0..4 {
            let mut message = answer(0, [0; 4]);
            message.words[position] = 1 << 63;
            // Whether the first `used` words were returned, for arguments and results.
            let accepted = match used {
                0 => (
                    message.arguments::<0>().is_ok(),
                    message.results::<0>().is_ok(),
                ),
                1 => (
                    message.arguments::<1>().is_ok(),
                    message.results::<1>().is_ok(),
                ),
                2 => (
                    message.arguments::<2>().is_ok(),
                    message.results::<2>().is_ok(),
                ),
                3 => (
                    message.arguments::<3>().is_ok(),
                    message.results::<3>().is_ok(),
                ),
                _ => (
                    message.arguments::<4>().is_ok(),
                    message.results::<4>().is_ok(),
                ),
            };
            assert_eq!(accepted, (position < used, position < used));
        }
    }
    let message = answer(0, [0, 0, 0, 1]);
    assert_eq!(
        message.arguments::<3>(),
        Err(Error::InvalidArgument(Argument::Unused))
    );
    assert_eq!(message.results::<3>(), Err(Failure::Malformed));
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_random_answer_encodes_to_the_same_again(
        label in prop_oneof![0..12_u64, any::<u64>()],
        first in prop_oneof![0..8_u64, any::<u64>()],
        rest in prop_oneof![4 => Just([0; 3]), 1 => any::<[u64; 3]>()],
    ) {
        let message = answer(label, [first, rest[0], rest[1], rest[2]]);
        if let Some(error) = Error::decode(&message) {
            prop_assert_eq!(error.encode(), message);
        }
    }
}
