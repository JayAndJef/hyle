//! Whether the kernel can protect others from untrusted programs, and which settings the
//! processor needs for that.
//!
//! `docs/spec/untrusted-programs.md` lists the cases. The `kernel` crate only reads the numbers
//! in [`Facts`], and carries out what the functions here answer. Everything that a processor
//! does not say counts against it: it has a flaw unless it says that it does not.
//!
//! The bits come from these documents:
//!
//! - AMD, "Architecture Programmer's Manual", volume 2, section 3.2.9, and volume 3,
//!   appendix E: what `cpuid` says, and what forgetting the guesses (IBPB) covers.
//! - AMD, "Technical Guidance for Mitigating Transient Scheduler Attacks", revision 3.0: the
//!   flaw TSA, and [`VERSIONS`].
//! - AMD, "Technical Update Regarding Speculative Return Stack Overflow": the flaw SRSO.
//! - Intel, "CPUID Enumeration and Architectural MSRs": the bits of `IA32_ARCH_CAPABILITIES`,
//!   and "Post-barrier Return Stack Buffer Predictions": why 32 calls follow there too.

use core::fmt::{self, Display, Formatter};

/// What a processor says about itself. A leaf that it does not have counts as 0, and so does
/// a register of the kernel's (MSR) that may not be read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// The maker's name: `ebx`, `edx` and `ecx` of leaf 0.
    pub maker: [u32; 3],
    /// Family, model and stepping: `eax` of leaf 1.
    pub signature: u32,
    /// `ecx` of leaf 1.
    pub leaf_1_ecx: u32,
    /// `ebx` of leaf 7.
    pub leaf_7_ebx: u32,
    /// `edx` of leaf 7.
    pub leaf_7_edx: u32,
    /// `ebx` of leaf 8000_0008H.
    pub amd_8_ebx: u32,
    /// `eax` of leaf 8000_0021H.
    pub amd_21_eax: u32,
    /// `ecx` of leaf 8000_0021H.
    pub amd_21_ecx: u32,
    /// MSR 10AH, `IA32_ARCH_CAPABILITIES`, if [`Facts::has_capabilities`].
    pub capabilities: u64,
    /// MSR 123H, `IA32_MCU_OPT_CTRL`, if [`Facts::has_switches`].
    pub switches: u64,
    /// The version of the microcode, from MSR 8BH, if [`Facts::has_version`].
    pub version: u32,
}

/// What the kernel must do for each untrusted program, on a processor where it can protect
/// others from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Protection {
    /// A program could see what is left in the buffers, so they must be cleared.
    pub clears_buffers: bool,
    /// Forgetting the guesses leaves those about returns. 32 calls must follow it, which
    /// replace them.
    pub needs_calls: bool,
}

/// Why the kernel cannot protect others from untrusted programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Nothing is known about this maker or this family of processors.
    Unknown,
    /// It needs settings that the kernel does not make.
    Settings,
    /// A program can read all RAM.
    Meltdown,
    /// The kernel could run a program's code by accident.
    NoSmep,
    /// It cannot forget its guesses.
    CannotForget,
    /// It has a flaw, and not the microcode that helps against it.
    OldMicrocode,
}

impl Display for Reason {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unknown => "unknown processor",
            Self::Settings => "the processor needs settings that locOS does not know",
            Self::Meltdown => "the processor has the flaw Meltdown",
            Self::NoSmep => "the processor has no SMEP",
            Self::CannotForget => "the processor cannot forget its guesses",
            Self::OldMicrocode => "the processor needs newer microcode",
        })
    }
}

/// Settings that help all programs. The kernel makes them once at boot. The processor has the
/// MSR for each one that is `true`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Bit 21 of `EFER`: guesses that a program has taught do not count for the kernel.
    pub automatic_ibrs: bool,
    /// Bit 0 of MSR 48H: the same on processors of Intel.
    pub enhanced_ibrs: bool,
    /// Bit 1 of MSR C001_1029H: nothing after `lfence` starts before it is done.
    pub waiting_lfence: bool,
}

/// The makers that this module knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Maker {
    /// `AuthenticAMD`
    Amd,
    /// `GenuineIntel`
    Intel,
    /// Any other one.
    Other,
}

/// AMD's name, as `ebx`, `edx` and `ecx` hold it.
const AMD: [u32; 3] = [
    u32::from_le_bytes(*b"Auth"),
    u32::from_le_bytes(*b"enti"),
    u32::from_le_bytes(*b"cAMD"),
];

/// Intel's name.
const INTEL: [u32; 3] = [
    u32::from_le_bytes(*b"Genu"),
    u32::from_le_bytes(*b"ineI"),
    u32::from_le_bytes(*b"ntel"),
];

/// AMD's family with Zen 1 and 2.
const ZEN_1_AND_2: u32 = 0x17;
/// The one with Zen 3 and 4.
const ZEN_3_AND_4: u32 = 0x19;
/// The one with Zen 5.
const ZEN_5: u32 = 0x1a;

/// The only family of Intel that this module knows.
const INTEL_FAMILY: u32 = 6;

/// The bits of [`Facts::leaf_1_ecx`].
mod leaf_1_ecx {
    /// This is a virtual computer.
    pub(super) const GUEST: u32 = 1 << 31;
}

/// The bits of [`Facts::leaf_7_ebx`].
mod leaf_7_ebx {
    /// The kernel can forbid itself to run a program's code.
    pub(super) const SMEP: u32 = 1 << 7;
    /// It has transactions (RTM). The flaw TAA needs them.
    pub(super) const TRANSACTIONS: u32 = 1 << 11;
}

/// The bits of [`Facts::leaf_7_edx`]. They count only on processors of Intel.
mod leaf_7_edx {
    /// `MD_CLEAR`: `verw` clears the buffers.
    pub(super) const CLEARS: u32 = 1 << 10;
    /// It has the MSRs 48H and 49H, and can forget its guesses (IBPB).
    pub(super) const FORGETS: u32 = 1 << 26;
    /// It can empty its first cache.
    pub(super) const EMPTIES_CACHE: u32 = 1 << 28;
    /// It has MSR 10AH, `IA32_ARCH_CAPABILITIES`.
    pub(super) const CAPABILITIES: u32 = 1 << 29;
}

/// The bits of [`Facts::amd_8_ebx`].
mod amd_8_ebx {
    /// It has MSR 49H, and can forget its guesses (IBPB).
    pub(super) const FORGETS: u32 = 1 << 12;
    /// `IBPB_RET`: it then forgets those about returns too.
    pub(super) const FORGETS_RETURNS: u32 = 1 << 30;
}

/// The bits of [`Facts::amd_21_eax`].
mod amd_21_eax {
    /// Nothing after `lfence` starts before it is done.
    pub(super) const LFENCE_WAITS: u32 = 1 << 2;
    /// `VERW_CLEAR`: `verw` clears the buffers.
    pub(super) const CLEARS: u32 = 1 << 5;
    /// It has automatic IBRS.
    pub(super) const AUTOMATIC_IBRS: u32 = 1 << 8;
    /// `IBPB_BRTYPE`: it also forgets where it has seen which kind of jump.
    pub(super) const FORGETS_KINDS: u32 = 1 << 28;
    /// It does not have the flaw SRSO.
    pub(super) const NO_SRSO: u32 = 1 << 29;
}

/// The bits of [`Facts::amd_21_ecx`].
mod amd_21_ecx {
    /// It does not have the flaw TSA-SQ.
    pub(super) const NO_TSA_SQ: u32 = 1 << 1;
    /// It does not have the flaw TSA-L1.
    pub(super) const NO_TSA_L1: u32 = 1 << 2;
    /// It does not have the flaw TSA-FILL.
    pub(super) const NO_TSA_FILL: u32 = 1 << 7;
}

/// The bits of [`Facts::capabilities`].
mod capabilities {
    /// It does not have the flaw Meltdown.
    pub(super) const NO_MELTDOWN: u64 = 1 << 0;
    /// It has enhanced IBRS.
    pub(super) const ENHANCED_IBRS: u64 = 1 << 1;
    /// It does not have the flaw MDS.
    pub(super) const NO_MDS: u64 = 1 << 5;
    /// It has MSR 122H, with which the transactions can be switched off. With the same
    /// microcode, `verw` clears the buffers for TAA.
    pub(super) const TRANSACTIONS_OFF: u64 = 1 << 7;
    /// It does not have the flaw TAA.
    pub(super) const NO_TAA: u64 = 1 << 8;
    /// It has none of the three flaws that Intel calls "MMIO stale data".
    pub(super) const NO_MMIO: u64 = 0b111 << 13;
    /// `FB_CLEAR`: `verw` clears the buffers that these three flaws show.
    pub(super) const CLEARS_FOR_MMIO: u64 = 1 << 17;
    /// `PBRSB_NO`: it never uses a guess about a return that it should have forgotten.
    pub(super) const NO_LATE_RETURNS: u64 = 1 << 24;
    /// `FB_CLEAR_CTRL`: MSR 123H has the bit [`NO_CLEARING`](super::switches::NO_CLEARING).
    pub(super) const CLEARING_SWITCH: u64 = 1 << 18;
    /// `GDS_CTRL`: the microcode helps against GDS, and MSR 123H has the bit
    /// [`NO_GDS_HELP`](super::switches::NO_GDS_HELP).
    pub(super) const HELPS_GDS: u64 = 1 << 25;
    /// It does not have the flaw GDS.
    pub(super) const NO_GDS: u64 = 1 << 26;
    /// It does not have the flaw RFDS.
    pub(super) const NO_RFDS: u64 = 1 << 27;
    /// `RFDS_CLEAR`: `verw` clears the registers that this flaw shows.
    pub(super) const CLEARS_FOR_RFDS: u64 = 1 << 28;
}

/// The bits of [`Facts::switches`]. Each switches a protection off, and the firmware can set it.
mod switches {
    /// `FB_CLEAR_DIS`: `verw` does not clear all buffers.
    pub(super) const NO_CLEARING: u64 = 1 << 3;
    /// `GDS_MITG_DIS`: the microcode does not help against GDS.
    pub(super) const NO_GDS_HELP: u64 = 1 << 4;
}

/// The oldest microcode for each processor with Zen 3 or 4 with which `verw` clears the
/// buffers: the model, the stepping and the version. From the appendix of AMD's paper about
/// TSA, of November 2026.
///
/// These processors do not say by `cpuid` what their microcode can do. The versions are newer
/// than those that helped against SRSO in 2023, so the same list serves for both.
const VERSIONS: [(u32, u32, u32); 16] = [
    (0x01, 1, 0x0a00_11d7),
    (0x01, 2, 0x0a00_123b),
    (0x08, 2, 0x0a00_820d),
    (0x11, 1, 0x0a10_114c),
    (0x11, 2, 0x0a10_124c),
    (0x18, 1, 0x0a10_8109),
    (0x21, 0, 0x0a20_102e),
    (0x21, 2, 0x0a20_1211),
    (0x44, 1, 0x0a40_4108),
    (0x50, 0, 0x0a50_0012),
    (0x61, 2, 0x0a60_120a),
    (0x74, 1, 0x0a70_4108),
    (0x75, 2, 0x0a70_5208),
    (0x78, 0, 0x0a70_8008),
    (0x7c, 0, 0x0a70_c008),
    (0xa0, 2, 0x0aa0_0216),
];

impl Facts {
    /// Returns who has made the processor.
    fn maker(&self) -> Maker {
        if self.maker == AMD {
            Maker::Amd
        } else if self.maker == INTEL {
            Maker::Intel
        } else {
            Maker::Other
        }
    }

    /// Returns the family. The second field counts only if the first one is full.
    const fn family(&self) -> u32 {
        let first = self.signature >> 8 & 0xf;
        if first == 0xf {
            first.saturating_add(self.signature >> 20 & 0xff)
        } else {
            first
        }
    }

    /// Returns the model, for a family where both of its fields count.
    const fn model(&self) -> u32 {
        self.signature >> 4 & 0xf | self.signature >> 12 & 0xf0
    }

    /// Returns the stepping, which is the version of the model.
    const fn stepping(&self) -> u32 {
        self.signature & 0xf
    }

    /// Reports whether this is a virtual computer.
    const fn is_guest(&self) -> bool {
        self.leaf_1_ecx & leaf_1_ecx::GUEST != 0
    }

    /// Reports whether the family is one of AMD's from Zen 1 to Zen 5.
    fn is_zen(&self) -> bool {
        self.maker() == Maker::Amd && matches!(self.family(), ZEN_1_AND_2 | ZEN_3_AND_4 | ZEN_5)
    }

    /// Reports whether the processor has MSR 10AH, for [`Facts::capabilities`]. Virtual
    /// computers with a processor of AMD can say so too, but nothing there is about it.
    #[must_use]
    pub fn has_capabilities(&self) -> bool {
        self.maker() == Maker::Intel && self.leaf_7_edx & leaf_7_edx::CAPABILITIES != 0
    }

    /// Reports whether the processor has MSR 123H, for [`Facts::switches`]. The kernel must have read
    /// [`Facts::capabilities`] before.
    #[must_use]
    pub fn has_switches(&self) -> bool {
        let either = capabilities::CLEARING_SWITCH | capabilities::HELPS_GDS;
        self.has_capabilities() && self.capabilities & either != 0
    }

    /// Reports whether MSR 8BH has a version that [`Facts::version`] needs. In a virtual
    /// computer it means nothing.
    #[must_use]
    pub fn has_version(&self) -> bool {
        self.maker() == Maker::Amd && self.family() == ZEN_3_AND_4 && !self.is_guest()
    }

    /// Returns the settings that this processor has.
    #[must_use]
    pub fn settings(&self) -> Settings {
        let is_amd = self.maker() == Maker::Amd;
        let has_ibrs = self.has_capabilities() && self.leaf_7_edx & leaf_7_edx::FORGETS != 0;
        Settings {
            automatic_ibrs: is_amd && self.amd_21_eax & amd_21_eax::AUTOMATIC_IBRS != 0,
            enhanced_ibrs: has_ibrs && self.capabilities & capabilities::ENHANCED_IBRS != 0,
            waiting_lfence: self.is_zen() && !self.is_guest() && !self.lfence_waits(),
        }
    }

    /// Reports whether nothing after `lfence` starts before it is done, without a setting.
    const fn lfence_waits(&self) -> bool {
        self.amd_21_eax & amd_21_eax::LFENCE_WAITS != 0
    }

    /// Decides whether the kernel can protect others from untrusted programs.
    ///
    /// # Errors
    /// The first [`Reason`] that applies, if it cannot.
    pub fn protection(&self) -> Result<Protection, Reason> {
        match self.maker() {
            Maker::Amd => self.protection_on_amd(),
            Maker::Intel => self.protection_on_intel(),
            Maker::Other => Err(Reason::Unknown),
        }
    }

    /// The same for a processor of AMD. None of them has the flaw Meltdown.
    fn protection_on_amd(&self) -> Result<Protection, Reason> {
        match self.family() {
            ZEN_3_AND_4 | ZEN_5 => {}
            ZEN_1_AND_2 => return Err(Reason::Settings),
            _ => return Err(Reason::Unknown),
        }
        // Without `lfence`, a wrong guess could go past the forgetting. The kernel can make
        // this setting only on a real processor.
        if self.is_guest() && !self.lfence_waits() {
            return Err(Reason::Settings);
        }
        self.check_smep()?;
        if self.amd_8_ebx & amd_8_ebx::FORGETS == 0 {
            return Err(Reason::CannotForget);
        }
        let is_new = self.has_new_version();
        // Before the microcode against SRSO, forgetting left out where which kind of jump is.
        let kinds = amd_21_eax::NO_SRSO | amd_21_eax::FORGETS_KINDS;
        if self.amd_21_eax & kinds == 0 && !is_new {
            return Err(Reason::OldMicrocode);
        }
        let clears_buffers = self.has_tsa();
        if clears_buffers && self.amd_21_eax & amd_21_eax::CLEARS == 0 && !is_new {
            return Err(Reason::OldMicrocode);
        }
        Ok(Protection {
            clears_buffers,
            needs_calls: self.amd_8_ebx & amd_8_ebx::FORGETS_RETURNS == 0,
        })
    }

    /// Reports whether a processor with Zen 3, 4 or 5 has one of the flaws TSA.
    const fn has_tsa(&self) -> bool {
        let mut needed = amd_21_ecx::NO_TSA_SQ | amd_21_ecx::NO_TSA_L1;
        // Zen 3 and 4 never have the third one, but do not say so.
        if self.family() != ZEN_3_AND_4 {
            needed |= amd_21_ecx::NO_TSA_FILL;
        }
        self.amd_21_ecx & needed != needed
    }

    /// Reports whether the microcode is at least as new as [`VERSIONS`] wants. The versions of
    /// different processors cannot be compared.
    fn has_new_version(&self) -> bool {
        let (model, stepping) = (self.model(), self.stepping());
        let mut is_new = false;
        for (known_model, known_stepping, oldest) in VERSIONS {
            is_new |= known_model == model && known_stepping == stepping && self.version >= oldest;
        }
        is_new && self.has_version()
    }

    /// Reports whether all these bits of [`Facts::capabilities`] are set. Without the MSR,
    /// none is, so every flaw counts.
    const fn says(&self, bits: u64) -> bool {
        self.capabilities & bits == bits
    }

    /// The same as [`Facts::protection`] for a processor of Intel.
    fn protection_on_intel(&self) -> Result<Protection, Reason> {
        if self.family() != INTEL_FAMILY {
            return Err(Reason::Unknown);
        }
        let clears = self.leaf_7_edx & leaf_7_edx::CLEARS != 0;
        let empties_cache = self.leaf_7_edx & leaf_7_edx::EMPTIES_CACHE != 0;
        let has_transactions = self.leaf_7_ebx & leaf_7_ebx::TRANSACTIONS != 0;
        let has_mds = !self.says(capabilities::NO_MDS);
        let has_taa = has_transactions && !self.says(capabilities::NO_TAA);
        let has_mmio = !self.says(capabilities::NO_MMIO);
        let has_rfds = !self.says(capabilities::NO_RFDS);
        let has_gds = !self.says(capabilities::NO_GDS);
        let clears_buffers = has_mds || has_taa || has_mmio || has_rfds;
        // The firmware can have switched off what helps.
        if has_gds && self.switches & switches::NO_GDS_HELP != 0
            || clears_buffers && self.switches & switches::NO_CLEARING != 0
        {
            return Err(Reason::Settings);
        }
        if !self.says(capabilities::NO_MELTDOWN) {
            return Err(Reason::Meltdown);
        }
        self.check_smep()?;
        if self.leaf_7_edx & leaf_7_edx::FORGETS == 0 {
            return Err(Reason::CannotForget);
        }
        // A processor without MDS clears its buffers for TAA only with the microcode that
        // also brought MSR 122H.
        let helps_taa = clears && (has_mds || self.says(capabilities::TRANSACTIONS_OFF));
        // One with MDS does not say `FB_CLEAR`, and needs only the microcode against MDS.
        let helps_mmio =
            self.says(capabilities::CLEARS_FOR_MMIO) || (has_mds && clears && empties_cache);
        if has_mds && !clears
            || has_taa && !helps_taa
            || has_mmio && !helps_mmio
            || has_rfds && !self.says(capabilities::CLEARS_FOR_RFDS)
            || has_gds && !self.says(capabilities::HELPS_GDS)
        {
            return Err(Reason::OldMicrocode);
        }
        // Right after the forgetting, some processors still guess the target of the last
        // `call`, which is one of the program.
        Ok(Protection {
            clears_buffers,
            needs_calls: !self.says(capabilities::NO_LATE_RETURNS),
        })
    }

    /// Fails unless the processor has SMEP. Both makers use the same bit for it.
    const fn check_smep(&self) -> Result<(), Reason> {
        if self.leaf_7_ebx & leaf_7_ebx::SMEP == 0 {
            return Err(Reason::NoSmep);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::ToString;

    use super::*;

    /// Returns `eax` of leaf 1 for a family from 15 on.
    fn signature(family: u32, model: u32, stepping: u32) -> u32 {
        (family - 15) << 20 | (model >> 4) << 16 | 0xf00 | (model & 15) << 4 | stepping
    }

    /// The computer on which locOS is made, with Zen 4 and microcode that is new enough.
    fn zen_4() -> Facts {
        Facts {
            maker: AMD,
            signature: 0x00a7_0f80,
            leaf_7_ebx: 1 << 7,
            amd_8_ebx: 1 << 12 | 1 << 30,
            amd_21_eax: 1 << 2 | 1 << 8,
            version: 0x0a70_800a,
            ..Facts::default()
        }
    }

    /// What KVM shows of it.
    fn zen_4_in_kvm() -> Facts {
        let real = zen_4();
        Facts {
            leaf_1_ecx: 1 << 31,
            amd_21_eax: real.amd_21_eax | 1 << 5 | 1 << 27 | 1 << 28,
            version: 0,
            ..real
        }
    }

    /// One with Zen 5 and all microcode.
    fn zen_5() -> Facts {
        Facts {
            signature: signature(0x1a, 0x44, 0),
            amd_21_eax: 1 << 2 | 1 << 5 | 1 << 8 | 1 << 28,
            version: 0,
            ..zen_4()
        }
    }

    /// One of Intel that says to have no flaw.
    fn intel() -> Facts {
        Facts {
            maker: INTEL,
            signature: 0x000a_06a4,
            leaf_7_ebx: 1 << 7,
            leaf_7_edx: 1 << 26 | 1 << 29,
            capabilities: ALL_FREE,
            ..Facts::default()
        }
    }

    /// Free of every flaw, with enhanced IBRS.
    const ALL_FREE: u64 = 1 | 1 << 1 | 1 << 5 | 1 << 8 | 0b111 << 13 | 1 << 24 | 1 << 26 | 1 << 27;

    const fn protected(clears_buffers: bool, needs_calls: bool) -> Result<Protection, Reason> {
        Ok(Protection {
            clears_buffers,
            needs_calls,
        })
    }

    #[test]
    fn family_model_and_stepping_are_decoded() {
        let facts = zen_4();
        let decoded = (facts.family(), facts.model(), facts.stepping());
        assert_eq!(decoded, (0x19, 0x78, 0));
        let facts = Facts {
            signature: signature(0x1a, 0x44, 3),
            ..facts
        };
        let decoded = (facts.family(), facts.model(), facts.stepping());
        assert_eq!(decoded, (0x1a, 0x44, 3));
        assert_eq!(intel().family(), 6);
    }

    #[test]
    fn every_reason_has_the_words_of_the_specification() {
        let page = include_str!("../../../docs/spec/untrusted-programs.md");
        for reason in [
            Reason::Unknown,
            Reason::Settings,
            Reason::Meltdown,
            Reason::NoSmep,
            Reason::CannotForget,
            Reason::OldMicrocode,
        ] {
            assert!(page.contains(&std::format!("| `{reason}` |")), "{reason}");
        }
        assert_eq!(Reason::Unknown.to_string(), "unknown processor");
    }

    #[test]
    fn unknown_makers_and_families_are_not_protected() {
        let hygon = [*b"Hygo", *b"nGen", *b"uine"].map(u32::from_le_bytes);
        for maker in [[0; 3], hygon, [AMD[0], AMD[1], INTEL[2]]] {
            let facts = Facts { maker, ..zen_4() };
            assert_eq!(facts.protection(), Err(Reason::Unknown));
        }
        for family in [15, 0x10, 0x15, 0x16, 0x18, 0x1b] {
            let signature = signature(family, 0x78, 0);
            let facts = Facts {
                signature,
                ..zen_4()
            };
            assert_eq!(facts.protection(), Err(Reason::Unknown), "{family:x}");
        }
        for signature in [0x0000_0f41, 0x0000_0543, 0x0030_0f00] {
            let facts = Facts {
                signature,
                ..intel()
            };
            assert_eq!(facts.protection(), Err(Reason::Unknown), "{signature:x}");
        }
    }

    #[test]
    fn zen_1_and_2_need_unknown_settings() {
        for model in [0x01, 0x08, 0x31, 0x71, 0xa0] {
            let signature = signature(0x17, model, 0);
            for facts in [zen_4(), zen_4_in_kvm(), zen_5()] {
                let facts = Facts { signature, ..facts };
                assert_eq!(facts.protection(), Err(Reason::Settings), "{model:x}");
            }
        }
        // In a virtual computer, the kernel cannot make `lfence` wait.
        let guest = zen_4_in_kvm();
        let facts = Facts {
            amd_21_eax: guest.amd_21_eax & !(1 << 2),
            ..guest
        };
        assert_eq!(facts.protection(), Err(Reason::Settings));
    }

    #[test]
    fn the_first_reason_counts() {
        // Each step takes away the reason before.
        let mut facts = Facts::default();
        assert_eq!(facts.protection(), Err(Reason::Unknown));
        facts.maker = INTEL;
        facts.signature = 0x0009_06ea;
        assert_eq!(facts.protection(), Err(Reason::Meltdown));
        facts.capabilities = 1;
        assert_eq!(facts.protection(), Err(Reason::NoSmep));
        facts.leaf_7_ebx = 1 << 7;
        assert_eq!(facts.protection(), Err(Reason::CannotForget));
        facts.leaf_7_edx = 1 << 26;
        assert_eq!(facts.protection(), Err(Reason::OldMicrocode));
        facts.capabilities = ALL_FREE;
        assert_eq!(facts.protection(), protected(false, false));

        let mut facts = Facts {
            maker: AMD,
            signature: 0x00a7_0f80,
            ..Facts::default()
        };
        assert_eq!(facts.protection(), Err(Reason::NoSmep));
        facts.leaf_7_ebx = 1 << 7;
        assert_eq!(facts.protection(), Err(Reason::CannotForget));
        facts.amd_8_ebx = 1 << 12;
        assert_eq!(facts.protection(), Err(Reason::OldMicrocode));
        facts.version = 0x0a70_8008;
        assert_eq!(facts.protection(), protected(true, true));
        facts.amd_8_ebx |= 1 << 30;
        assert_eq!(facts.protection(), protected(true, false));
    }

    /// The list of AMD's paper, copied a second time from there, as the numbers that `cpuid`
    /// and the MSR return.
    #[test]
    fn every_processor_with_zen_3_or_4_needs_its_microcode() {
        let paper = [
            (0x00a0_0f11, 0x0a00_11d7),
            (0x00a0_0f12, 0x0a00_123b),
            (0x00a0_0f82, 0x0a00_820d),
            (0x00a1_0f11, 0x0a10_114c),
            (0x00a1_0f12, 0x0a10_124c),
            (0x00a1_0f81, 0x0a10_8109),
            (0x00a2_0f10, 0x0a20_102e),
            (0x00a2_0f12, 0x0a20_1211),
            (0x00a4_0f41, 0x0a40_4108),
            (0x00a5_0f00, 0x0a50_0012),
            (0x00a6_0f12, 0x0a60_120a),
            (0x00a7_0f41, 0x0a70_4108),
            (0x00a7_0f52, 0x0a70_5208),
            (0x00a7_0f80, 0x0a70_8008),
            (0x00a7_0fc0, 0x0a70_c008),
            (0x00aa_0f02, 0x0aa0_0216),
        ];
        assert_eq!(paper.len(), VERSIONS.len());
        for (signature, oldest) in paper {
            let with = |version| {
                let facts = Facts {
                    signature,
                    version,
                    ..zen_4()
                };
                facts.protection()
            };
            assert_eq!(with(oldest), protected(true, false), "{signature:x}");
            assert_eq!(with(oldest + 1), protected(true, false), "{signature:x}");
            for old in [0, oldest - 1] {
                assert_eq!(with(old), Err(Reason::OldMicrocode), "{signature:x}");
            }
            // Another stepping of the same model is not in the list with this version.
            let other = Facts {
                signature: signature ^ 8,
                version: u32::MAX,
                ..zen_4()
            };
            assert_eq!(other.protection(), Err(Reason::OldMicrocode));
        }
    }

    #[test]
    fn a_virtual_computer_with_zen_4_is_believed() {
        let guest = zen_4_in_kvm();
        assert_eq!(guest.protection(), protected(true, false));
        assert!(!guest.has_version());
        // The version of the host means nothing, even if it is new enough.
        for missing in [5, 28] {
            let facts = Facts {
                amd_21_eax: guest.amd_21_eax & !(1 << missing),
                version: u32::MAX,
                ..guest
            };
            assert_eq!(facts.protection(), Err(Reason::OldMicrocode), "{missing}");
        }
    }

    #[test]
    fn amd_can_say_to_be_free_of_flaws() {
        // Of SRSO: then it does not need to forget the kinds of jumps.
        let facts = Facts {
            amd_21_eax: 1 << 2 | 1 << 5 | 1 << 29,
            ..zen_5()
        };
        assert_eq!(facts.protection(), protected(true, false));
        // That the kernel alone is safe from SRSO is not enough.
        let facts = Facts {
            amd_21_eax: 1 << 2 | 1 << 5 | 1 << 30,
            ..facts
        };
        assert_eq!(facts.protection(), Err(Reason::OldMicrocode));
        // Of TSA: all three on Zen 5, and the first two on Zen 4.
        for (facts, needed) in [(zen_5(), 0x86), (zen_4_in_kvm(), 0x06)] {
            let facts = Facts {
                amd_21_eax: facts.amd_21_eax & !(1 << 5),
                ..facts
            };
            for ecx in 0..=u32::from(u8::MAX) {
                let facts = Facts {
                    amd_21_ecx: ecx,
                    ..facts
                };
                let expected = if ecx & needed == needed {
                    protected(false, false)
                } else {
                    Err(Reason::OldMicrocode)
                };
                assert_eq!(facts.protection(), expected, "{ecx:x}");
            }
        }
        // The list of versions is not for Zen 5.
        let facts = Facts {
            signature: signature(0x1a, 0x78, 0),
            amd_21_eax: 1 << 2,
            version: u32::MAX,
            ..zen_5()
        };
        assert_eq!(facts.protection(), Err(Reason::OldMicrocode));
        assert_eq!(zen_5().protection(), protected(true, false));
    }

    #[test]
    fn intel_must_say_to_be_free_of_each_flaw() {
        assert_eq!(intel().protection(), protected(false, false));
        let without = |bit: u32| Facts {
            capabilities: ALL_FREE & !(1 << bit),
            ..intel()
        };
        assert_eq!(without(0).protection(), Err(Reason::Meltdown));
        // Enhanced IBRS helps, but the forgetting covers the same.
        assert_eq!(without(1).protection(), protected(false, false));
        assert_eq!(without(24).protection(), protected(false, true));
        // MDS, the three about devices, GDS and RFDS.
        for bit in [5, 13, 14, 15, 26, 27] {
            let result = without(bit).protection();
            assert_eq!(result, Err(Reason::OldMicrocode), "{bit}");
        }
        // Without transactions, TAA does not matter.
        assert_eq!(without(8).protection(), protected(false, false));
        let facts = Facts {
            leaf_7_ebx: 1 << 7 | 1 << 11,
            ..without(8)
        };
        assert_eq!(facts.protection(), Err(Reason::OldMicrocode));
        let facts = Facts {
            leaf_7_ebx: 1 << 7 | 1 << 11,
            ..intel()
        };
        assert_eq!(facts.protection(), protected(false, false));
    }

    #[test]
    fn the_firmware_of_intel_can_switch_a_protection_off() {
        // GDS: the microcode helps, unless it is told not to.
        let gds = Facts {
            capabilities: ALL_FREE & !(1 << 26) | 1 << 25,
            ..intel()
        };
        assert!(gds.has_switches());
        assert_eq!(gds.protection(), protected(false, false));
        for (switches, expected) in [
            (1 << 4, Err(Reason::Settings)),
            (!(1 << 4), protected(false, false)),
        ] {
            let facts = Facts { switches, ..gds };
            assert_eq!(facts.protection(), expected, "{switches:#x}");
        }
        // MMIO stale data: `verw` helps, unless it is told not to.
        let mmio = Facts {
            capabilities: ALL_FREE & !(1 << 13) | 1 << 17 | 1 << 18,
            ..intel()
        };
        assert!(mmio.has_switches());
        assert_eq!(mmio.protection(), protected(true, false));
        for (switches, expected) in [
            (1 << 3, Err(Reason::Settings)),
            (!(1 << 3), protected(true, false)),
        ] {
            let facts = Facts { switches, ..mmio };
            assert_eq!(facts.protection(), expected, "{switches:#x}");
        }
        // Nothing matters to a processor without flaws, and most have no such register.
        assert!(!intel().has_switches());
        let free = Facts {
            switches: u64::MAX,
            ..intel()
        };
        assert_eq!(free.protection(), protected(false, false));
        let amd = Facts {
            capabilities: u64::MAX,
            ..zen_4()
        };
        assert!(!amd.has_switches());
        // This reason comes before the flaw Meltdown.
        let old = Facts {
            capabilities: gds.capabilities & !1,
            switches: 1 << 4,
            ..gds
        };
        assert_eq!(old.protection(), Err(Reason::Settings));
    }

    #[test]
    fn microcode_of_intel_helps_against_each_flaw() {
        let clears = 1 << 26 | 1 << 29 | 1 << 10;
        let transactions = 1 << 7 | 1 << 11;
        let plain = 1 << 7;
        // The bit that is missing, those that say that the microcode helps, `ebx` and `edx`
        // of leaf 7, and whether the buffers must be cleared then.
        for (missing, helping, leaf_7_ebx, leaf_7_edx, clears_buffers) in [
            (1_u64 << 5, 0_u64, plain, clears, true),
            (1 << 8, 1 << 7, transactions, clears, true),
            (0b111 << 13, 1 << 17, plain, clears, true),
            // One with MDS, which does not say `FB_CLEAR`.
            (1 << 5 | 0b111 << 13, 0, plain, clears | 1 << 28, true),
            (1 << 27, 1 << 28, plain, clears, true),
            (1 << 26, 1 << 25, plain, clears, false),
        ] {
            let facts = Facts {
                leaf_7_ebx,
                leaf_7_edx,
                capabilities: ALL_FREE & !missing | helping,
                ..intel()
            };
            let expected = protected(clears_buffers, false);
            assert_eq!(facts.protection(), expected, "{missing:x}");
            // Without any one of the bits that help, it needs newer microcode.
            if helping != 0 {
                let facts = Facts {
                    capabilities: ALL_FREE & !missing,
                    ..facts
                };
                let result = facts.protection();
                assert_eq!(result, Err(Reason::OldMicrocode), "{missing:x}");
            }
        }
        for (missing, leaf_7_ebx, leaf_7_edx) in [
            // MDS, and TAA, without `MD_CLEAR`.
            (1_u64 << 5, plain, 1 << 26 | 1 << 29),
            (1 << 8, transactions, 1 << 26 | 1 << 29),
            // Those about devices, if it has MDS but cannot empty its cache.
            (1 << 5 | 0b111 << 13, plain, clears),
        ] {
            let facts = Facts {
                leaf_7_ebx,
                leaf_7_edx,
                capabilities: ALL_FREE & !missing | 1 << 7,
                ..intel()
            };
            let result = facts.protection();
            assert_eq!(result, Err(Reason::OldMicrocode), "{missing:x}");
        }
    }

    /// The kernel stops if it uses an MSR that the processor does not have.
    #[test]
    fn no_setting_needs_an_msr_that_is_missing() {
        let settings = |automatic_ibrs, enhanced_ibrs, waiting_lfence| Settings {
            automatic_ibrs,
            enhanced_ibrs,
            waiting_lfence,
        };
        assert_eq!(zen_4().settings(), settings(true, false, false));
        assert_eq!(intel().settings(), settings(false, true, false));
        // Nobody says anything.
        assert_eq!(Facts::default().settings(), settings(false, false, false));
        let zen_3 = Facts {
            signature: signature(0x19, 0x21, 2),
            amd_21_eax: 0,
            ..zen_4()
        };
        assert_eq!(zen_3.settings(), settings(false, false, true));
        let guest = Facts {
            leaf_1_ecx: 1 << 31,
            ..zen_3
        };
        assert_eq!(guest.settings(), settings(false, false, false));
        // A family that nothing is known about, and another maker.
        for (maker, family) in [(AMD, 0x15), ([1, 2, 3], 0x19)] {
            let signature = signature(family, 1, 1);
            let facts = Facts {
                maker,
                signature,
                ..zen_3
            };
            assert_eq!(facts.settings(), settings(false, false, false));
            assert!(!facts.has_version() && !facts.has_capabilities());
        }
        // KVM shows the bits of Intel on processors of AMD too.
        let mixed = Facts {
            leaf_7_edx: 1 << 26 | 1 << 29,
            capabilities: ALL_FREE,
            ..zen_4_in_kvm()
        };
        assert!(!mixed.has_capabilities());
        assert_eq!(mixed.settings(), settings(true, false, false));
        let mixed = Facts {
            amd_21_eax: u32::MAX,
            leaf_7_edx: 1 << 26,
            ..intel()
        };
        assert!(!mixed.has_capabilities() && !mixed.has_version());
        assert_eq!(mixed.settings(), settings(false, false, false));
        let without_ibrs = Facts {
            leaf_7_edx: 1 << 29,
            ..intel()
        };
        assert!(without_ibrs.has_capabilities());
        assert_eq!(without_ibrs.settings(), settings(false, false, false));
        assert!(zen_4().has_version() && !zen_5().has_version());
    }
}
