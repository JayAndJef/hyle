//! Random messages. The server must live on and answer everything that need not wait.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::{Error, Message};
use runtime::stand_in::StandIn;

use crate::common::*;

/// A label. Most of them name an operation.
fn label() -> impl Strategy<Value = u64> {
    prop_oneof![
        20 => READ..=KIND,
        5 => Just(MAKE),
        2 => select(vec![0x5_0000, 0x5_0001, 0xe_0000, 0xe_0001]),
        1 => any::<u64>(),
    ]
}

/// A word. Small ones are streams and programs that exist, more often than not.
fn word() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 0..8_u64,
        3 => 8..64_u64,
        2 => (select(vec![SIZE, 1 << 32, 1 << 48, 1 << 63]), 0..3_u64)
            .prop_map(|(edge, more)| edge - 1 + more),
        1 => any::<u64>(),
    ]
}

/// The words of a message. Most requests leave the last ones 0.
fn words() -> impl Strategy<Value = [u64; 4]> {
    let used = prop_oneof![1 => Just(0), 3 => Just(1), 9 => Just(2), 1 => Just(4)];
    ([word(), word(), word(), word()], used).prop_map(|(mut words, used)| {
        words[used..].fill(0);
        words
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        max_shrink_iters: 2_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn no_message_stops_the_server(
        messages in vec((0..4_usize, label(), words()), 0..200),
    ) {
        let root = StandIn::root();
        let world = World::with_limit(&root, OWN_PAGES + 10 * PAGES);
        // Small numbers, so that `admit` finds them.
        let programs: Vec<_> = (2..6).map(|program| world.program(program)).collect();
        for (index, label, words) in messages {
            let program = &programs[index];
            // `answer` checks its form.
            if answer(&program.begin(label, &words)).is_none() {
                prop_assert!([READ, WRITE].contains(&label));
            }
        }
        for program in programs {
            world.end(program.number);
        }
        prop_assert_eq!(world.used(), 0);
        prop_assert!(world.shell().make().is_ok());
    }
}

/// Every badge that is no program gets `NotAllowed`, whatever it asks.
#[test]
fn strange_badges_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root);
    for badge in [0, 1 << 48 | 1, 1 << 63 | 1, u64::MAX] {
        for label in [MAKE, READ, 0x5_0000, 77] {
            let message = Message {
                label,
                words: [0; 4],
                capability: None,
            };
            let answer = world.server.message(badge, message);
            assert_eq!(answer, Some(Error::NotAllowed.encode()));
        }
    }
    assert!(world.shell().make().unwrap() == (1, 2));
}
