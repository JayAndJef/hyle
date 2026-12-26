//! "The FADT or the DSDT is missing or damaged. A damaged SSDT is left out."

use abi::PowerOff;
use kcore::acpi::{Fadt, OffKinds};

use super::every;
use super::tables::{BOTH, Definition, HEADER, OLD, dsdt, five_and_six, seal, ssdt, switch, table};

/// The numbers for a computer with two ports.
fn kinds(programs: &[Vec<u8>]) -> Option<(u64, u64)> {
    let found = switch(&BOTH.bytes(), programs)?;
    Some((found.kind_a, found.kind_b))
}

/// The table with one wrong byte, for each of its bytes, and each shorter piece of it.
fn damaged(right: &[u8]) -> Vec<Vec<u8>> {
    let changed = (0..right.len()).flat_map(|at| {
        [1, 0x80, 0xff].map(|change: u8| {
            let mut bytes = right.to_vec();
            bytes[at] = bytes[at].wrapping_add(change);
            bytes
        })
    });
    let shorter = (0..right.len()).map(|len| right[..len].to_vec());
    changed.chain(shorter).step_by(every(17)).collect()
}

/// "So does every table whose bytes do not add up to 0": each byte counts, also those that
/// mean nothing else.
#[test]
fn a_damaged_fadt_says_nothing() {
    for plan in [OLD, BOTH] {
        let right = plan.bytes();
        assert!(Fadt::new(&right).is_some());
        for wrong in damaged(&right) {
            assert_eq!(Fadt::new(&wrong), None, "{wrong:x?}");
        }
    }
    // Another table, with a right sum.
    let other = table(*b"FADT", &BOTH.bytes()[HEADER..]);
    assert_eq!(Fadt::new(&other), None);
}

/// Without a DSDT nothing is known, also if an SSDT has all that is needed.
#[test]
fn a_damaged_dsdt_is_as_good_as_none() {
    let right = Definition::usual(5, 6).bytes();
    let helper = ssdt(&right);
    assert_eq!(kinds(&[five_and_six(), helper.clone()]), Some((5, 6)));
    for wrong in damaged(&five_and_six()) {
        assert_eq!(kinds(std::slice::from_ref(&wrong)), None, "{wrong:x?}");
        let programs = [wrong, helper.clone()];
        assert_eq!(kinds(&programs), None, "{:x?}", programs[0]);
    }
}

#[test]
fn without_a_dsdt_nothing_is_known() {
    let right = Definition::usual(5, 6).bytes();
    assert_eq!(kinds(&[]), None);
    assert_eq!(kinds(&[ssdt(&right)]), None);
    assert_eq!(kinds(&[ssdt(&right), ssdt(&right)]), None);
    // It needs no definition of its own, and it can come at any time.
    for programs in [
        vec![dsdt(&[]), ssdt(&right)],
        vec![ssdt(&right), dsdt(&[])],
        vec![ssdt(&[]), ssdt(&right), dsdt(&right)],
    ] {
        assert_eq!(kinds(&programs), Some((5, 6)));
    }
}

/// Neither its right definitions count, nor its wrong ones.
#[test]
fn a_damaged_ssdt_is_left_out() {
    for (first, second) in [(5, 6), (1, 2), (8, 8)] {
        let program = ssdt(&Definition::usual(first, second).bytes());
        let is_right = (first, second) == (5, 6);
        let expected = is_right.then_some((5, 6));
        assert_eq!(kinds(&[five_and_six(), program.clone()]), expected);
        for wrong in damaged(&program) {
            let beside = [five_and_six(), wrong.clone()];
            assert_eq!(kinds(&beside), Some((5, 6)), "{wrong:x?}");
            let first = [wrong.clone(), five_and_six()];
            assert_eq!(kinds(&first), Some((5, 6)), "{wrong:x?}");
            assert_eq!(kinds(&[dsdt(&[]), wrong]), None);
        }
    }
}

/// The same numbers can be asked for before the last table is read. Nothing is remembered
/// wrongly.
#[test]
fn each_table_can_change_the_answer() {
    let fadt = Fadt::new(&BOTH.bytes()).unwrap();
    let mut kinds = OffKinds::new();
    let known = |found: Option<PowerOff>| found.map(|found| (found.kind_a, found.kind_b));
    assert_eq!(known(fadt.power_off(&kinds)), None);
    kinds.read(&ssdt(&Definition::usual(5, 6).bytes()));
    assert_eq!(known(fadt.power_off(&kinds)), None);
    kinds.read(&dsdt(&[]));
    assert_eq!(known(fadt.power_off(&kinds)), Some((5, 6)));
    let mut wrong = ssdt(&Definition::usual(1, 1).bytes());
    wrong[HEADER + 8] ^= 1;
    kinds.read(&wrong);
    assert_eq!(known(fadt.power_off(&kinds)), Some((5, 6)));
    seal(&mut wrong);
    kinds.read(&wrong);
    assert_eq!(known(fadt.power_off(&kinds)), None);
    kinds.read(&five_and_six());
    assert_eq!(known(fadt.power_off(&kinds)), None);
}
