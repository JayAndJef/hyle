//! Tests of program numbers and badges.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::{Badge, ProgramNumber, ThreadNumber};

/// The highest number of a program: 48 bits.
const HIGHEST: u64 = 0xffff_ffff_ffff;

fn program(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

fn fault(number: u64, thread: u16) -> Badge {
    Badge::Fault {
        program: program(number),
        thread: ThreadNumber::new(thread).unwrap(),
    }
}

#[test]
fn a_program_number_has_48_bits_and_is_not_0() {
    for number in [1, 12, HIGHEST] {
        assert_eq!(program(number).get(), number);
    }
    for number in [0, HIGHEST + 1, 1 << 63, u64::MAX] {
        assert_eq!(ProgramNumber::new(number), None);
    }
    assert_eq!(ProgramNumber::INIT.get(), 1);
}

#[test]
fn a_thread_number_has_15_bits() {
    for number in 0..=u16::MAX {
        let thread = ThreadNumber::new(number).map(ThreadNumber::get);
        assert_eq!(thread, (number < 32_768).then_some(number));
    }
}

#[test]
fn the_examples_of_the_specification() {
    assert_eq!(Badge::Request(program(12)).raw(), 12);
    assert_eq!(Badge::from_raw(12), Some(Badge::Request(program(12))));
    assert_eq!(fault(12, 0).raw(), 0x8000_0000_0000_000c);
    assert_eq!(Badge::from_raw(0x8000_0000_0000_000c), Some(fault(12, 0)));
}

#[test]
fn every_thread_has_its_badge_for_faults() {
    for thread in 0..32_768 {
        for number in [1, 12, HIGHEST] {
            let raw = (1 << 63) + (u64::from(thread) << 48) + number;
            assert_eq!(fault(number, thread).raw(), raw);
            assert_eq!(Badge::from_raw(raw), Some(fault(number, thread)));
        }
    }
}

#[test]
fn a_badge_that_nobody_gets_is_refused() {
    // Program 0, with and without the other parts.
    for raw in [0, 1 << 63, 1 << 48, (1 << 63) | (1 << 48)] {
        assert_eq!(Badge::from_raw(raw), None, "{raw:#x}");
    }
    // The number of a Thread, but no fault.
    for thread in 1..32_768 {
        assert_eq!(Badge::from_raw((thread << 48) | 12), None);
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_random_badge_survives_or_is_refused(
        raw in prop_oneof![any::<u64>(), 0..=HIGHEST],
    ) {
        let is_fault = raw >> 63 == 1;
        let valid = raw & HIGHEST != 0 && (is_fault || raw <= HIGHEST);
        prop_assert_eq!(Badge::from_raw(raw).map(Badge::raw), valid.then_some(raw));
    }
}
