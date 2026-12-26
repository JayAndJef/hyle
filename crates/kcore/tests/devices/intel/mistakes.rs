//! Tests of the tests, as in the other file `mistakes`, for IOMMUs of Intel. Each one damages
//! what the kernel does, and shows that somebody notices.

use super::fault::{ALL, FLUSHES, Fault, Sort};
use super::{laptop, mixed, virtual_machine};
use crate::fault;
use crate::mistakes::tour_on;
use crate::numbers::*;
use crate::os::Subject;
use crate::sequences::{Spaces, sequence};

/// Returns which of these nobody notices on this computer.
fn missed_on(
    scene: &Scene,
    subject: Subject,
    faults: impl IntoIterator<Item = Fault>,
) -> Vec<Fault> {
    let is_missed =
        |fault: &Fault| tour_on(scene, subject, Some(fault::Fault::Intel(*fault))).is_ok();
    faults.into_iter().filter(is_missed).collect()
}

/// The same for the stand-in on a laptop, where nothing is flushed by the hardware.
fn missed(faults: impl IntoIterator<Item = Fault>) -> Vec<Fault> {
    missed_on(&laptop(&Scene::with_iommu()), Subject::Pretend, faults)
}

/// Without a mistake, nobody complains.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn the_tour_is_right_at_intel() {
    for computer in [laptop, virtual_machine, mixed] {
        for subject in [Subject::Pretend, Subject::Core] {
            tour_on(&computer(&Scene::with_iommu()), subject, None).unwrap();
        }
    }
}

/// Each sort of step is needed, and also its last one in a round. This includes the flush of
/// zeros in a new table.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_missing_step_is_noticed_at_intel() {
    for computer in [laptop, mixed] {
        let scene = computer(&Scene::with_iommu());
        for subject in [Subject::Pretend, Subject::Core] {
            let missed = |faults| missed_on(&scene, subject, faults);
            assert_eq!(missed(ALL.map(Fault::LeaveOut)), []);
            assert_eq!(missed(ALL.map(Fault::LeaveOutLast)), []);
        }
    }
}

/// A computer whose IOMMU reads through the caches needs no flush, but all the rest. That is
/// why QEMU cannot show such a mistake.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn only_a_coherent_iommu_needs_no_flush() {
    let scene = virtual_machine(&Scene::with_iommu());
    let missed = missed_on(&scene, Subject::Pretend, ALL.map(Fault::LeaveOut));
    assert_eq!(missed, FLUSHES.map(Fault::LeaveOut));
}

/// All IOMMUs must have forgotten before a call returns. The first IOMMU of a laptop has only the
/// graphics chip, which has nothing to forget.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn an_iommu_that_hears_nothing_is_noticed() {
    assert_eq!(missed((0..3).map(Fault::Deaf)), [Fault::Deaf(0)]);
}

/// Sections 6.2.2.1 and 9.9: an entry of 16 bytes must change at once, or be missing meanwhile.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn an_entry_in_two_halves_is_noticed() {
    assert_eq!(missed([Fault::InHalves]), []);
}

/// Every order of two sorts of steps.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_wrong_order_is_noticed_at_intel() {
    use Sort::*;
    let mut wrong = Vec::new();
    for (index, late) in ALL.into_iter().enumerate() {
        for early in &ALL[index + 1..] {
            wrong.push(Fault::Before(*early, late));
        }
    }
    let is_harmless = |early: Sort, late: Sort| match (early, late) {
        // The stand-in makes tables in another call than it uses them. For the order of both,
        // there is `zeros_must_arrive_before_the_entry_above`.
        (FlushZeros, Zeros) => false,
        (_, Zeros | FlushZeros) => true,
        // Interrupts have a table and a cache of their own.
        (Interrupt | FlushInterrupt | ForgetInterrupt, late) => {
            !matches!(late, Interrupt | FlushInterrupt)
        }
        (early, Interrupt | FlushInterrupt) => !matches!(early, Wait),
        // Entries of tables and of devices work without each other, as long as translations
        // are forgotten after both.
        (Context | FlushContext | ForgetContext, Entry | FlushEntry) => true,
        _ => false,
    };
    let unexpected: Vec<Fault> = { missed(wrong).into_iter() }
        .filter(|fault| !matches!(fault, Fault::Before(early, late) if is_harmless(*early, *late)))
        .collect();
    assert_eq!(unexpected, []);
}

/// Checks that every one of these bits is noticed, apart from those that are harmless. A
/// harmless mistake takes long, because the whole tour runs. So only the first and the last bit
/// of each harmless range is tried.
fn check_bits(bits: u32, fault: impl Fn(u32) -> Fault, is_harmless: fn(u32) -> bool) {
    let is_inside = |bit: u32| {
        let first = bit.saturating_sub(1);
        let last = (bit + 1).min(bits - 1);
        bit != 0 && bit != bits - 1 && (first..=last).all(is_harmless)
    };
    let tried: Vec<u32> = (0..bits).filter(|bit| !is_inside(*bit)).collect();
    let harmless = tried.iter().filter(|bit| is_harmless(**bit));
    let harmless: Vec<Fault> = harmless.map(|bit| fault(*bit)).collect();
    assert_eq!(missed(tried.into_iter().map(fault)), harmless);
}

/// Every bit of what the kernel writes into tables, apart from those that the hardware ignores
/// (tables 42 to 47).
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_wrong_bit_in_a_table_is_noticed_at_intel() {
    check_bits(64, Fault::Page, |bit| matches!(bit, 2..=10 | 52..=60 | 63));
    // Bit 7 would mean a large Page.
    check_bits(
        64,
        Fault::Table,
        |bit| matches!(bit, 2..=6 | 8..=10 | 52..=60 | 63),
    );
}

#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_wrong_bit_in_an_entry_is_noticed_at_intel() {
    // Section 9.3, bits 70:67.
    let context = |bit| Fault::Bit(Sort::Context, bit);
    check_bits(128, context, |bit| matches!(bit, 67..=70));
    // Section 9.9: RH and the processor with the lowest priority, which is the only one, and
    // AVAIL.
    let interrupt = |bit| Fault::Bit(Sort::Interrupt, bit);
    check_bits(128, interrupt, |bit| matches!(bit, 3 | 5 | 8..=11));
}

#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_wrong_bit_in_a_command_is_noticed_at_intel() {
    let command = |sort| move |bit| Fault::Bit(sort, bit);
    // The whole domain, or a mask: the command names more than it must.
    check_bits(128, command(Sort::ForgetContext), |bit| {
        matches!(bit, 4 | 48 | 49)
    });
    // The fields for some Pages do not count for a whole domain.
    check_bits(
        128,
        command(Sort::ForgetPages),
        |bit| matches!(bit, 64..=70 | 76..),
    );
    // All entries, or a mask.
    check_bits(128, command(Sort::ForgetInterrupt), |bit| {
        matches!(bit, 4 | 27..=31)
    });
    // A wait can also raise an interrupt, hold up later commands, and write any number to any
    // address. The code that waits must know where to look.
    check_bits(
        128,
        command(Sort::Wait),
        |bit| matches!(bit, 4 | 6 | 32..=63 | 66..),
    );
}

/// The random sequences find missing steps too, without a tour.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn random_sequences_notice_missing_steps_at_intel() {
    let laptop = Spaces::AtIntel(0);
    let sorts = ALL.into_iter();
    let mut faults: Vec<Fault> = sorts.clone().map(Fault::LeaveOut).collect();
    faults.extend(sorts.map(Fault::LeaveOutLast));
    faults.extend([Fault::Deaf(1), Fault::Deaf(2)]);
    for fault in faults {
        let damaged = Some(fault::Fault::Intel(fault));
        let mut seeds = 0..40;
        let found = seeds.any(|seed| sequence(seed, laptop, Subject::Pretend, damaged).is_err());
        assert!(found, "nobody notices {fault:?}");
    }
}
