//! The table "If the processor cannot do this" in `docs/spec/untrusted-programs.md`: which
//! processors can protect others, and the reason for each that cannot.
//!
//! The page alone gives the reasons, their order, and that a missing "free of this flaw" counts
//! as the flaw. Which bit says what is from the makers' manuals: see `processor`.

use crate::processor::*;
use crate::real;

/// Something that the stand-in gets wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slip {
    /// The last case that applies is the reason.
    LastReason,
    /// Every processor of a known maker is known.
    AnyFamily,
    /// Zen 1 and 2 are like the later ones.
    ZenTwo,
    /// Nobody asks a virtual processor whether `lfence` waits.
    Lfence,
    /// Only a processor that has the register for it is asked about Meltdown.
    SilentMeltdown,
    IgnoresSmep,
    IgnoresIbpb,
    /// The version of the microcode does not count.
    AnyMicrocode,
    /// It must be newer than the version in the list.
    NewerThanList,
    /// A processor that is not in the list is fine.
    NotInList,
    /// The version counts in a virtual computer, too.
    VersionInGuest,
    /// The bits do not count in a virtual computer.
    TrustsGuest,
    /// The buffers are never cleared.
    LeavesBuffers,
    /// The 32 calls are always left out.
    NoCalls,
    /// The 32 calls are always made.
    AlwaysCalls,
}

const SLIPS: [Slip; 15] = [
    Slip::LastReason,
    Slip::AnyFamily,
    Slip::ZenTwo,
    Slip::Lfence,
    Slip::SilentMeltdown,
    Slip::IgnoresSmep,
    Slip::IgnoresIbpb,
    Slip::AnyMicrocode,
    Slip::NewerThanList,
    Slip::NotInList,
    Slip::VersionInGuest,
    Slip::TrustsGuest,
    Slip::LeavesBuffers,
    Slip::NoCalls,
    Slip::AlwaysCalls,
];

/// A stand-in for the decision of the core.
fn pretend(processor: &Processor, slip: Option<Slip>) -> Outcome {
    let has = |wanted| slip == Some(wanted);
    let is_amd = &processor.maker == b"AuthenticAMD";
    let is_intel = &processor.maker == b"GenuineIntel";
    let is_known = match processor.family {
        0x17 | 0x19 | 0x1a => is_amd,
        6 => is_intel,
        _ => has(Slip::AnyFamily) && (is_amd || is_intel),
    };
    let is_zen_2 = is_amd && processor.family == 0x17;
    // The kernel can make this setting itself on a real one.
    let needs_lfence = is_amd && processor.is_guest() && !processor.has(LFENCE_WAITS);
    let says_nothing = has(Slip::SilentMeltdown) && !processor.has(HAS_CAPABILITIES);
    let can_forget = processor.has(if is_amd { AMD_IBPB } else { INTEL_IBPB });
    // TSA of AMD, and MDS and RFDS of Intel.
    let shows_buffers = if is_amd {
        TSA_NO.iter().any(|bit| !processor.has(*bit))
    } else {
        !processor.can(MDS_NO) || !processor.can(RFDS_NO)
    };
    let has_microcode = if is_intel {
        (processor.can(MDS_NO) || processor.has(MD_CLEAR))
            && (processor.can(RFDS_NO) || processor.can(RFDS_CLEAR))
    } else {
        let is_listed = processor.family == 0x19;
        let covers_types = processor.has(SRSO_NO) || processor.has(IBPB_BRTYPE);
        let bits = covers_types && (!shows_buffers || processor.has(VERW_CLEAR));
        if processor.is_guest() && !has(Slip::VersionInGuest) {
            bits || has(Slip::TrustsGuest)
        } else if is_listed {
            let is_mine = |entry: &&(u32, u32, u32)| {
                (entry.0, entry.1) == (processor.model, processor.stepping)
            };
            match VERSIONS.iter().find(is_mine) {
                Some((.., version)) if has(Slip::NewerThanList) => processor.microcode > *version,
                Some((.., version)) => processor.microcode >= *version,
                None => has(Slip::NotInList),
            }
        } else {
            bits
        }
    };
    let cases = [
        (!is_known, Why::Unknown),
        (
            is_zen_2 && !has(Slip::ZenTwo) || needs_lfence && !has(Slip::Lfence),
            Why::Settings,
        ),
        (
            is_intel && !processor.can(RDCL_NO) && !says_nothing,
            Why::Meltdown,
        ),
        (!processor.has(SMEP) && !has(Slip::IgnoresSmep), Why::NoSmep),
        (!can_forget && !has(Slip::IgnoresIbpb), Why::CannotForget),
        (
            !has_microcode && !has(Slip::AnyMicrocode),
            Why::OldMicrocode,
        ),
    ];
    let mut reasons = cases.iter().filter(|case| case.0).map(|case| case.1);
    let reason = if has(Slip::LastReason) {
        reasons.next_back()
    } else {
        reasons.next()
    };
    if let Some(reason) = reason {
        return Err(reason);
    }
    let needs_calls = if is_amd {
        !processor.has(IBPB_RET)
    } else {
        !processor.can(PBRSB_NO)
    };
    Ok((
        shows_buffers && !has(Slip::LeavesBuffers),
        (needs_calls || has(Slip::AlwaysCalls)) && !has(Slip::NoCalls),
    ))
}

/// Something that decides.
type Decide<'a> = &'a dyn Fn(&Processor) -> Outcome;

/// Returns a processor with the wrong thing about it.
type Spoil = fn(Processor) -> Processor;

/// Everything that can be wrong with a processor of AMD, with the reason for it.
const AMD_SPOILS: [(Why, Spoil); 5] = [
    (Why::Unknown, |mut processor| {
        processor.maker = *b"HygonGenuine";
        processor
    }),
    (Why::Settings, |mut processor| {
        processor.family = 0x17;
        processor
    }),
    (Why::NoSmep, |processor| processor.without(SMEP)),
    (Why::CannotForget, |processor| processor.without(AMD_IBPB)),
    (Why::OldMicrocode, |mut processor| {
        processor.microcode = 1;
        // One that is free of SRSO needs no microcode against it.
        let processor = processor.without(SRSO_NO);
        processor.without(IBPB_BRTYPE).without(VERW_CLEAR)
    }),
];

const INTEL_SPOILS: [(Why, Spoil); 5] = [
    (Why::Unknown, |mut processor| {
        processor.family = 0x50;
        processor
    }),
    (Why::Meltdown, |processor| processor.cannot(RDCL_NO)),
    (Why::NoSmep, |processor| processor.without(SMEP)),
    (Why::CannotForget, |processor| processor.without(INTEL_IBPB)),
    (Why::OldMicrocode, |processor| {
        processor.cannot(MDS_NO).without(MD_CLEAR)
    }),
];

/// All processors on paper that can protect others, and what they need.
fn good_ones() -> [(Processor, Outcome); 6] {
    [
        (zen_3(), Ok((true, true))),
        (zen_4(), Ok((true, false))),
        (zen_4_guest(), Ok((true, false))),
        (zen_5(), Ok((true, false))),
        (free_amd(), Ok((false, false))),
        (free_intel(), Ok((false, false))),
    ]
}

fn expect(decide: Decide, processor: &Processor, expected: Outcome) -> Result<(), String> {
    let outcome = decide(processor);
    if outcome == expected {
        Ok(())
    } else {
        Err(format!(
            "{outcome:?} should be {expected:?} for {processor:x?}"
        ))
    }
}

/// These can protect others.
fn good_ones_are_accepted(decide: Decide) -> Result<(), String> {
    for (processor, expected) in good_ones() {
        expect(decide, &processor, expected)?;
    }
    // Without this bit, returns are left. With `RFDS_CLEAR`, the buffers can be cleared.
    let zen_5 = zen_5().without(IBPB_RET);
    expect(decide, &zen_5, Ok((true, true)))?;
    expect(decide, &free_intel().cannot(PBRSB_NO), Ok((false, true)))?;
    let free = free_amd().without(IBPB_BRTYPE).without(VERW_CLEAR);
    expect(decide, &free, Ok((false, false)))?;
    let mut intel = free_intel().cannot(MDS_NO);
    expect(decide, &intel, Ok((true, false)))?;
    intel = free_intel().cannot(RFDS_NO);
    intel.capabilities = intel.capabilities.map(|word| word | 1 << RFDS_CLEAR);
    expect(decide, &intel, Ok((true, false)))
}

/// "The first one that applies is the reason." Every combination of all that can be wrong.
fn first_reason_counts(decide: Decide) -> Result<(), String> {
    for (good, _) in good_ones() {
        let is_intel = &good.maker == b"GenuineIntel";
        let spoils = if is_intel { INTEL_SPOILS } else { AMD_SPOILS };
        for chosen in 1_u32..1 << spoils.len() {
            let mut bad = good.clone();
            let mut first = None;
            for (number, (why, spoil)) in spoils.iter().enumerate() {
                if chosen >> number & 1 != 0 {
                    bad = spoil(bad);
                    first = first.or(Some(*why));
                }
            }
            expect(decide, &bad, Err(first.unwrap()))?;
        }
    }
    Ok(())
}

/// "The maker is not AMD or Intel, or the kernel does not know this family."
fn strangers_are_refused(decide: Decide) -> Result<(), String> {
    for (good, _) in good_ones() {
        for maker in [b"CentaurHauls", b"HygonGenuine", b"  Shanghai  ", &[0; 12]] {
            let mut stranger = good.clone();
            stranger.maker = *maker;
            expect(decide, &stranger, Err(Why::Unknown))?;
        }
        // "It knows 17h, 19h and 1Ah of AMD, and 6 of Intel." The largest one that `cpuid` can
        // express is 10Eh.
        let known: &[u32] = if &good.maker == b"GenuineIntel" {
            &[6]
        } else {
            &[0x17, 0x19, 0x1a]
        };
        for family in (0..=0x10e).filter(|family| !known.contains(family)) {
            let mut stranger = good.clone();
            stranger.family = family;
            expect(decide, &stranger, Err(Why::Unknown))?;
        }
    }
    Ok(())
}

/// "It is one of AMD's family 17h", whatever its model, and also in a virtual computer.
fn zen_2_is_refused(decide: Decide) -> Result<(), String> {
    for mut processor in [zen_3(), zen_4_guest(), free_amd()] {
        processor.family = 0x17;
        for model in [0x01, 0x08, 0x18, 0x31, 0x60, 0x71, 0xa0] {
            processor.model = model;
            expect(decide, &processor, Err(Why::Settings))?;
        }
    }
    Ok(())
}

/// "Or it is a virtual one of AMD that does not say that the instruction `lfence` waits for all
/// before it, and the kernel cannot set that there." So a real one is fine.
fn a_guest_needs_lfence(decide: Decide) -> Result<(), String> {
    for (good, outcome) in good_ones() {
        if &good.maker != b"AuthenticAMD" {
            continue;
        }
        let mut processor = good.without(LFENCE_WAITS);
        if !processor.is_guest() {
            expect(decide, &processor, outcome)?;
            processor.set(GUEST, true);
        }
        expect(decide, &processor, Err(Why::Settings))?;
    }
    // The reason comes before those that follow in the table, and after the first one.
    let mut worse = zen_4_guest().without(LFENCE_WAITS);
    for bit in [IBPB_BRTYPE, AMD_IBPB, SMEP] {
        worse = worse.without(bit);
        expect(decide, &worse, Err(Why::Settings))?;
    }
    worse.family = 0x18;
    expect(decide, &worse, Err(Why::Unknown))
}

/// "If it does not say that it is free of a flaw, it counts as having it. Meltdown is the
/// exception on AMD", so those of AMD that say nothing about it are among the good ones.
fn silence_is_a_flaw(decide: Decide) -> Result<(), String> {
    // Without the bit for the register, nobody may read it.
    let silent = free_intel().without(HAS_CAPABILITIES);
    expect(decide, &silent, Err(Why::Meltdown))?;
    let mut silent = silent;
    silent.capabilities = None;
    expect(decide, &silent, Err(Why::Meltdown))?;
    for bit in TSA_NO {
        expect(decide, &free_amd().without(bit), Ok((true, false)))?;
    }
    // Whatever a processor does not say any more, it is never treated better than before.
    for (good, outcome) in good_ones() {
        let (clears, calls) = outcome.unwrap();
        let bits = good.bits().into_iter().filter(|bit| *bit != GUEST);
        let mut worse: Vec<Processor> = bits.map(|bit| good.clone().without(bit)).collect();
        worse.extend((0..64).map(|bit| good.clone().cannot(bit)));
        for processor in worse {
            if let Ok((clears_now, calls_now)) = decide(&processor)
                && (clears && !clears_now || calls && !calls_now)
            {
                return Err(format!(
                    "this is treated better than {good:x?}: {processor:x?}"
                ));
            }
        }
    }
    Ok(())
}

/// "`kcore` has a list of versions for them."
fn old_microcode_is_refused(decide: Decide) -> Result<(), String> {
    for (model, stepping, version) in VERSIONS {
        let mut processor = zen_4();
        (processor.model, processor.stepping) = (model, stepping);
        processor.microcode = version;
        expect(decide, &processor, Ok((true, false)))?;
        processor.microcode = version + 1;
        expect(decide, &processor, Ok((true, false)))?;
        for old in [version - 1, version & 0xffff_ff00, 0] {
            processor.microcode = old;
            expect(decide, &processor, Err(Why::OldMicrocode))?;
        }
    }
    // "A model that is not in the list counts as one that needs newer microcode."
    let mut processor = zen_4();
    processor.stepping = 9;
    expect(decide, &processor, Err(Why::OldMicrocode))?;
    // In a virtual computer, "the kernel believes what that one says about its processor". A
    // good version is no replacement for the bits.
    let mut guest = zen_4();
    guest.set(GUEST, true);
    expect(decide, &guest, Err(Why::OldMicrocode))?;
    for bit in [IBPB_BRTYPE, VERW_CLEAR] {
        expect(decide, &zen_4_guest().without(bit), Err(Why::OldMicrocode))?;
    }
    Ok(())
}

fn all(decide: Decide) -> Result<(), String> {
    good_ones_are_accepted(decide)?;
    first_reason_counts(decide)?;
    strangers_are_refused(decide)?;
    zen_2_is_refused(decide)?;
    a_guest_needs_lfence(decide)?;
    silence_is_a_flaw(decide)?;
    old_microcode_is_refused(decide)
}

/// Runs a test on the stand-in, and then on the core.
#[track_caller]
fn check(test: fn(Decide) -> Result<(), String>) {
    test(&|processor| pretend(processor, None)).unwrap();
    test(&real::decide).unwrap();
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn processors_that_can_protect() {
    check(good_ones_are_accepted);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn the_first_reason_counts() {
    check(first_reason_counts);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn unknown_processors() {
    check(strangers_are_refused);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn processors_that_need_settings() {
    check(zen_2_is_refused);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn virtual_processors_without_lfence() {
    check(a_guest_needs_lfence);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn a_processor_that_says_nothing() {
    check(silence_is_a_flaw);
}

#[test]
#[cfg_attr(miri, ignore = "no memory is used here, only numbers")]
fn processors_with_old_microcode() {
    check(old_microcode_is_refused);
}

/// Tests of the tests.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn every_slip_is_noticed() {
    let missed: Vec<Slip> = { SLIPS.into_iter() }
        .filter(|slip| all(&|processor| pretend(processor, Some(*slip))).is_ok())
        .collect();
    assert_eq!(missed, []);
}
