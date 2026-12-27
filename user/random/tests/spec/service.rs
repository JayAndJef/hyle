//! The messages of protocol 19, as numbers.

use std::collections::BTreeSet;

use protocol::{Message, random as service};
use runtime::stand_in::StandIn;

use crate::paper::{COUNT, Generator, Page, Paper};

const PROTOCOL: u64 = 0x13_0000;

fn paper() -> Paper {
    Paper::new(Generator::new(Vec::new()), Generator::missing())
}

/// Sends a message, and returns the label and the words of the answer.
fn send(
    server: &StandIn<random::RandomServer<Paper>>,
    client: u64,
    label: u64,
    words: [u64; 4],
) -> (u64, [u64; 4]) {
    let message = Message {
        label,
        words,
        capability: None,
    };
    let answer = server.message(client, message).unwrap();
    (answer.label, answer.words)
}

/// "speaks protocol 19, version 1".
#[test]
fn describe() {
    let server = StandIn::new(paper().start().unwrap());
    assert_eq!(send(&server, 14, PROTOCOL, [0; 4]), (0, [19, 1, 0, 0]));
    assert_eq!(service::SERVICE, "random");
}

/// The answers come one after another from one state, whoever asks. "Nobody else gets the same
/// bytes."
#[test]
fn draw() {
    let paper = paper();
    let mut page = Page::start(paper.twin()).unwrap();
    let server = StandIn::new(paper.start().unwrap());
    let mut seen = BTreeSet::new();
    for client in [14, 15, 14, 14, 40, 15] {
        let (label, words) = send(&server, client, PROTOCOL + 16, [0; 4]);
        assert_eq!((label, words), (0, page.draw()));
        assert!(words.iter().all(|word| seen.insert(*word)));
    }
}

/// "If a word of the request is not 0, the answer is `InvalidArgument` with 0." It says nothing
/// about the state.
#[test]
fn a_word_that_is_not_zero() {
    let server = StandIn::new(paper().start().unwrap());
    // The error 2, and 0 for a word that must be 0.
    let expected = (2, [0; 4]);
    for at in 0..4 {
        for word in [1, 1 << 63, u64::MAX] {
            let mut words = [0; 4];
            words[at] = word;
            assert_eq!(send(&server, 14, PROTOCOL + 16, words), expected);
            assert_eq!(send(&server, 14, PROTOCOL, words), expected);
        }
    }
}

/// "There is no `buffer`", and there is nothing else.
#[test]
fn other_operations() {
    let paper = paper();
    let server = StandIn::new(paper.start().unwrap());
    let expected = (1, [0; 4]);
    for operation in (1..=0xffff).filter(|operation| *operation != 16) {
        let answer = send(&server, 14, PROTOCOL + operation, [0; 4]);
        assert_eq!(answer, expected, "{operation}");
    }
    assert_eq!(paper.asked(), (COUNT, 0), "they have changed the state");
    // Another protocol, such as that of the clock.
    let (label, words) = send(&server, 14, 0x3_0010, [0; 4]);
    assert_ne!(label, 0);
    assert!(words.iter().all(|word| *word <= 5));
}
