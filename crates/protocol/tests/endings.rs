//! Tests of how a program has ended, against `docs/spec/process-server.md`.

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::programs::{Crash, Ending};

/// What the page says about `how` and the two words after it.
fn is_ending([how, third, fourth]: [u64; 3]) -> bool {
    match how {
        0 => fourth == 0,
        1 => third == 0 && fourth == 0,
        // Processors number their faults with 8 bits.
        _ => how % 256 == 2 && how / 256 < 256 && (how / 256 == 14 || third == 0),
    }
}

/// Checks the words against the page, and that they come back.
fn check(words: [u64; 3]) {
    let ending = Ending::from_words(words);
    assert_eq!(ending.is_some(), is_ending(words), "{words:x?}");
    if let Some(ending) = ending {
        assert_eq!(ending.words(), words);
    }
}

#[test]
fn every_value_of_how() {
    for how in (0..=0x2_0000).chain([1 << 32, (1 << 63) + 2, u64::MAX - 253, u64::MAX]) {
        for third in [0, 1, u64::MAX] {
            for fourth in [0, 1, u64::MAX] {
                check([how, third, fourth]);
            }
        }
    }
}

#[test]
fn every_ending_has_the_words_of_the_page() {
    for code in [0, 1, u64::MAX] {
        let ending = Ending::Exited { code };
        assert_eq!(ending.words(), [0, code, 0]);
        assert_eq!(Ending::from_words([0, code, 0]), Some(ending));
    }
    assert_eq!(Ending::Stopped.words(), [1, 0, 0]);
    assert_eq!(Ending::from_words([1, 0, 0]), Some(Ending::Stopped));
    for fault in 0..=u8::MAX {
        for address in [0, 1, u64::MAX] {
            let crash = Crash::new(fault, address, 0x1_2345);
            assert_eq!(crash.is_some(), fault == 14 || address == 0);
            let Some(crash) = crash else { continue };
            assert_eq!(crash.fault(), fault);
            assert_eq!(crash.address(), (fault == 14).then_some(address));
            assert_eq!(crash.instruction(), 0x1_2345);
            let words = [2 + 256 * u64::from(fault), address, 0x1_2345];
            assert_eq!(Ending::Crashed(crash).words(), words);
            assert_eq!(Ending::from_words(words), Some(Ending::Crashed(crash)));
        }
    }
    assert_eq!(Crash::FORBIDDEN_ACCESS, 14);
    let highest = Crash::new(14, u64::MAX, u64::MAX).unwrap();
    assert_eq!(
        Ending::Crashed(highest).words(),
        [0xe02, u64::MAX, u64::MAX]
    );
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_words_are_checked_like_the_page(
        how in prop_oneof![0..3_u64, (0..300_u64).prop_map(|fault| 2 + 256 * fault), any::<u64>()],
        third in prop_oneof![Just(0_u64), any::<u64>()],
        fourth in prop_oneof![Just(0_u64), any::<u64>()],
    ) {
        check([how, third, fourth]);
    }
}
