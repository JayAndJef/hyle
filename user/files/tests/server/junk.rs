//! Random bytes as messages and in the buffer. The server must live on and answer everything.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::{Error, Message};
use runtime::stand_in::StandIn;

use crate::common::*;

/// Three programs send all this.
const PROGRAMS: [u64; 3] = [1, 20, 21];

/// A label. Most of them name an operation.
fn label() -> impl Strategy<Value = u64> {
    prop_oneof![
        20 => OPEN..=SPACE,
        20 => SEEK..=SPACE_AT,
        12 => READ..=KIND,
        8 => READ_NOW..=LISTEN,
        1 => select(vec![0x5_0000, 0x5_0001, 0x6_0000, 0x6_0001]),
        1 => any::<u64>(),
    ]
}

/// A word. Small ones are lengths, streams and programs that exist, more often than not.
fn word() -> impl Strategy<Value = u64> {
    let edges = [
        252,
        1_024,
        4_096,
        65_536,
        262_144,
        1 << 20,
        1_000_000_000,
        1 << 32,
        1 << 48,
        1 << 63,
    ];
    prop_oneof![
        8 => 0..8_u64,
        3 => 8..64_u64,
        2 => (select(edges.to_vec()), 0..3_u64).prop_map(|(edge, more)| edge - 1 + more),
        1 => any::<u64>(),
        1 => (0..3_u64).prop_map(|less| u64::MAX - less),
    ]
}

/// The words of a message. Most requests leave the last ones 0.
fn words() -> impl Strategy<Value = [u64; 4]> {
    let used = prop_oneof![3 => Just(1), 9 => Just(2), 1 => Just(3), 3 => Just(4)];
    ([word(), word(), word(), word()], used).prop_map(|(mut words, used)| {
        words[used..].fill(0);
        words
    })
}

/// What lies in the buffer: something like paths, or anything.
fn bytes() -> impl Strategy<Value = Vec<u8>> {
    let letters = select(b"/////....ab\0\xc3\xa9\xff".to_vec());
    prop_oneof![
        6 => vec(select(b"//..ab".to_vec()), 0..40),
        2 => vec(letters, 0..2_000),
        1 => vec(any::<u8>(), 0..2_000),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        max_shrink_iters: 2_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn no_message_stops_the_server(
        limit in prop_oneof![5 => 3..20_u64, 1 => Just(1_000_u64)],
        messages in vec((select(PROGRAMS.to_vec()), label(), words(), bytes()), 0..300),
    ) {
        let root = StandIn::root();
        let world = World::new(&root, limit);
        let init = world.init();
        let all = [
            &init,
            &world.child(20, &init, ("/", "/"), READ_WRITE),
            // This one has a buffer, but sees nothing at first.
            &world.program(21, 20),
        ];
        for (number, label, words, bytes) in messages {
            let program = all.iter().find(|program| program.number == number).unwrap();
            program.put(&bytes);
            // `ask` checks that there is an answer, and that a failure has the right form.
            if let Ok(words) = program.ask(label, &words) {
                prop_assert!(![LIST, ENTRIES].contains(&label) || words[0] <= BUFFER_SIZE as u64);
                prop_assert!(label != LOOK_AT || words[0] == 48);
                prop_assert!(label != READ_LINK || (1..=1_024).contains(&words[0]));
            }
            // This compares both numbers.
            init.free(limit);
        }
        let top = init.names("/").unwrap();
        prop_assert!(top.iter().any(|name| name == "home"));
    }
}

/// Every badge that is no program gets `NotAllowed`, whatever it asks.
#[test]
fn strange_badges_are_refused() {
    let root = StandIn::root();
    let world = World::new(&root, 100);
    for badge in [0, 1 << 48 | 1, 1 << 63 | 1, u64::MAX] {
        for label in [SPACE, 0x6_0001, 0x5_0000, 77] {
            let message = Message {
                label,
                words: [0; 4],
                capability: None,
            };
            let answer = world.server.message(badge, message);
            assert_eq!(answer, Some(Error::NotAllowed.encode()));
        }
    }
}
