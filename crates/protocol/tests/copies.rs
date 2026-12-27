//! Tests of signals and sets of them, against `docs/spec/copies.md`. `programs.rs` checks
//! the requests and answers of that page.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::programs::{Request, Signal, SignalSet};
use protocol::{Message, TypedRequest};

const HANDLE: u64 = 0x2_003e;
const BECOME: u64 = 0x2_003c;

/// Signal 9 in a set.
const KILL: u64 = 1 << 8;

fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn signal(number: u64) -> Signal {
    Signal::new(number).unwrap()
}

/// "A signal is a number from 1 to 64." "The root program knows only two of them by their
/// meaning: 9 and 17."
#[test]
fn signals_are_numbers_from_1_to_64() {
    for number in (0..1000).chain([(1 << 8) + 1, (1 << 32) + 1, u64::MAX]) {
        let found = Signal::new(number).map(Signal::get);
        assert_eq!(found, (1..=64).contains(&number).then_some(number));
    }
    assert_eq!((Signal::KILL.get(), Signal::CHILD.get()), (9, 17));
}

/// "A set of signals is one word, in which bit `n` − 1 stands for signal `n`."
#[test]
fn a_set_has_one_bit_for_each_signal() {
    assert_eq!(SignalSet::EMPTY, SignalSet(0));
    assert_eq!(SignalSet::EMPTY.lowest(), None);
    for number in 1..=64 {
        let one = signal(number);
        let bit = 1 << (number - 1);
        assert_eq!(SignalSet::of(one), SignalSet(bit));
        assert!(SignalSet(bit).has(one));
        assert!(!SignalSet(!bit).has(one));
        assert_eq!(SignalSet::EMPTY.with(one), SignalSet(bit));
        assert_eq!(SignalSet(u64::MAX).without(one), SignalSet(!bit));
        assert_eq!(SignalSet(bit).lowest(), Some(one));
        assert_eq!(SignalSet(u64::MAX << (number - 1)).lowest(), Some(one));
    }
}

/// "Bit 8, for signal 9, is ignored here and in `become`."
#[test]
fn bit_8_is_not_an_error() {
    for set in [KILL, u64::MAX, 0x1_0002 | KILL] {
        let sent = message(HANDLE, [set, 0, 0, 0]);
        let Ok(Request::Handle { signals, .. }) = Request::decode(&sent) else {
            panic!("{sent:x?}");
        };
        assert_eq!(signals.without(Signal::KILL), SignalSet(set & !KILL));
        let sent = message(BECOME, [33, 0, 0, set]);
        let Ok(Request::Become { signals, .. }) = Request::decode(&sent) else {
            panic!("{sent:x?}");
        };
        assert_eq!(signals.without(Signal::KILL), SignalSet(set & !KILL));
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn sets_work_bit_by_bit(first in any::<u64>(), second in any::<u64>(), number in 1..=64_u64) {
        let (left, right) = (SignalSet(first), SignalSet(second));
        prop_assert_eq!(left.common(right), SignalSet(first & second));
        prop_assert_eq!(left.minus(right), SignalSet(first & !second));
        prop_assert_eq!(left.has(signal(number)), first >> (number - 1) & 1 == 1);
        let lowest = (1..=64).find(|number| first >> (number - 1) & 1 == 1);
        prop_assert_eq!(left.lowest().map(Signal::get), lowest);
    }
}
