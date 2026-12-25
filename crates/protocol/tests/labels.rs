//! Tests of the labels of requests.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::Label;

/// What the specification says: protocol × 65,536 + operation.
fn number(protocol: u16, operation: u16) -> u64 {
    u64::from(protocol) * 65_536 + u64::from(operation)
}

/// Checks that `raw` splits into these two numbers, and that they give `raw` again.
fn check(protocol: u16, operation: u16) {
    let raw = number(protocol, operation);
    let label = Label::from_raw(raw).unwrap();
    assert_eq!(
        (label.protocol.get(), label.operation),
        (protocol, operation)
    );
    assert_eq!(label.raw(), raw);
}

#[test]
fn every_protocol_and_every_operation_has_its_label() {
    for number in 1..=u16::MAX {
        for operation in [0, 1, 15, 16, 0x8000, u16::MAX] {
            check(number, operation);
        }
    }
    for operation in 0..=u16::MAX {
        for number in [1, 2, 3, 0x8000, u16::MAX] {
            check(number, operation);
        }
    }
}

#[test]
fn the_example_of_the_specification() {
    // Memory is protocol 1, and `map` its operation 16.
    assert_eq!(number(1, 16), 0x1_0010);
    check(1, 16);
}

#[test]
fn no_label_below_65536_is_one_of_a_request() {
    for raw in 0..65_536 {
        assert_eq!(Label::from_raw(raw), None, "{raw:#x}");
    }
}

#[test]
fn no_label_from_2_to_the_32_on_is_one_of_a_request() {
    // The lower half of each would be a valid label.
    for bit in 32..64 {
        assert_eq!(Label::from_raw(1 << bit), None, "bit {bit}");
        assert_eq!(Label::from_raw((1 << bit) | 0x3_0010), None, "bit {bit}");
    }
    assert_eq!(Label::from_raw(u64::MAX), None);
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_random_number_is_a_label_only_in_the_range(
        raw in prop_oneof![any::<u64>(), 0..(1_u64 << 33)],
    ) {
        match Label::from_raw(raw) {
            Some(label) => prop_assert_eq!(label.raw(), raw),
            None => prop_assert!(!(65_536..1 << 32).contains(&raw)),
        }
    }
}
