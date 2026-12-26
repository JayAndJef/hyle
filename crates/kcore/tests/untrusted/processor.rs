//! What a processor says about itself, as raw numbers of `cpuid` and of its registers.
//!
//! The bits are from the makers' manuals: AMD's 24594 (appendix E), "Technical Guidance for
//! Mitigating Transient Scheduler Attacks" and "Speculative Return Stack Overflow", and Intel's
//! "CPUID Enumeration and Architectural MSRs".

use std::collections::BTreeMap;

/// Whether the buffers must be cleared, and whether 32 calls are needed to forget all returns.
/// Otherwise the first reason why the kernel cannot protect others.
pub type Outcome = Result<(bool, bool), Why>;

/// The reasons of the table "If the processor cannot do this", in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    Unknown,
    Settings,
    Meltdown,
    NoSmep,
    CannotForget,
    OldMicrocode,
}

/// The four registers after `cpuid`: `eax`, `ebx`, `ecx` and `edx`.
pub type Leaf = [u32; 4];

const EAX: usize = 0;
const EBX: usize = 1;
const ECX: usize = 2;
const EDX: usize = 3;

/// One bit of `cpuid`: the leaf, the register and the number of the bit.
pub type Bit = (u32, usize, u32);

pub const GUEST: Bit = (1, ECX, 31);
pub const SMEP: Bit = (7, EBX, 7);
const SMAP: Bit = (7, EBX, 20);

// AMD.
pub const AMD_IBPB: Bit = (0x8000_0008, EBX, 12);
/// Forgetting covers returns, too.
pub const IBPB_RET: Bit = (0x8000_0008, EBX, 30);
/// Nothing after the instruction `lfence` starts before it is done.
pub const LFENCE_WAITS: Bit = (0x8000_0021, EAX, 2);
/// `verw` clears the buffers.
pub const VERW_CLEAR: Bit = (0x8000_0021, EAX, 5);
const AUTOMATIC_IBRS: Bit = (0x8000_0021, EAX, 8);
const SBPB: Bit = (0x8000_0021, EAX, 27);
/// Forgetting covers the types of branches, too.
pub const IBPB_BRTYPE: Bit = (0x8000_0021, EAX, 28);
/// Free of the flaw SRSO.
pub const SRSO_NO: Bit = (0x8000_0021, EAX, 29);
/// Three bits: the processor is free of one kind of TSA each.
pub const TSA_NO: [Bit; 3] = [
    (0x8000_0021, ECX, 1),
    (0x8000_0021, ECX, 2),
    (0x8000_0021, ECX, 7),
];

// Intel.
pub const MD_CLEAR: Bit = (7, EDX, 10);
pub const INTEL_IBPB: Bit = (7, EDX, 26);
pub const HAS_CAPABILITIES: Bit = (7, EDX, 29);

/// Bits of `IA32_ARCH_CAPABILITIES`.
pub const RDCL_NO: u32 = 0;
const IBRS_ALL: u32 = 1;
pub const MDS_NO: u32 = 5;
const TAA_NO: u32 = 8;
/// Free of the flaws with old data of devices.
const MMIO_NO: [u32; 3] = [13, 14, 15];
const FB_CLEAR: u32 = 17;
const BHI_NO: u32 = 20;
/// Forgetting covers the last return, too.
pub const PBRSB_NO: u32 = 24;
const GDS_NO: u32 = 26;
pub const RFDS_NO: u32 = 27;
pub const RFDS_CLEAR: u32 = 28;
const ITS_NO: u32 = 62;

/// A processor on paper.
#[derive(Clone, Debug)]
pub struct Processor {
    /// The maker, as `cpuid` leaf 0 spells it.
    pub maker: [u8; 12],
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    leaves: BTreeMap<u32, Leaf>,
    /// `IA32_ARCH_CAPABILITIES`, if the processor has it.
    pub capabilities: Option<u64>,
    /// The version of the microcode.
    pub microcode: u32,
}

impl Processor {
    fn new(maker: [u8; 12], [family, model, stepping]: [u32; 3], bits: &[Bit]) -> Self {
        let mut processor = Self {
            maker,
            family,
            model,
            stepping,
            leaves: BTreeMap::new(),
            capabilities: None,
            microcode: 0,
        };
        for bit in [SMEP, SMAP].iter().chain(bits) {
            processor.set(*bit, true);
        }
        processor
    }

    /// Returns the name of the maker as `cpuid` leaf 0 has it: in `ebx`, `edx` and `ecx`.
    pub fn maker_words(&self) -> [u32; 3] {
        let word = |at: usize| u32::from_le_bytes(self.maker[at..at + 4].try_into().unwrap());
        [word(0), word(4), word(8)]
    }

    /// Returns `eax` of `cpuid` leaf 1. Bits 0 to 3 are the stepping, 4 to 7 and 16 to 19 the
    /// lower and the upper half of the model, 8 to 11 the family. What is left of a family
    /// above 15 is in bits 20 to 27. Both manuals say so.
    pub fn signature(&self) -> u32 {
        let family = self.family.min(15);
        let more = self.family - family;
        assert!(self.stepping < 16 && self.model < 256 && more < 256);
        self.stepping | (self.model & 15) << 4 | family << 8 | (self.model >> 4) << 16 | more << 20
    }

    /// Returns a leaf. One that the processor does not have is all zero.
    pub fn leaf(&self, number: u32) -> Leaf {
        self.leaves.get(&number).copied().unwrap_or([0; 4])
    }

    pub fn has(&self, (leaf, register, bit): Bit) -> bool {
        self.leaf(leaf)[register] >> bit & 1 != 0
    }

    pub fn set(&mut self, (leaf, register, bit): Bit, is_set: bool) {
        let word = &mut self.leaves.entry(leaf).or_default()[register];
        *word = *word & !(1 << bit) | u32::from(is_set) << bit;
    }

    /// Returns this processor without a bit.
    pub fn without(mut self, bit: Bit) -> Self {
        self.set(bit, false);
        self
    }

    /// Whether a bit of `IA32_ARCH_CAPABILITIES` is there and set.
    pub fn can(&self, bit: u32) -> bool {
        let is_there = self.has(HAS_CAPABILITIES);
        is_there && self.capabilities.is_some_and(|word| word >> bit & 1 != 0)
    }

    /// Returns this processor without a bit of `IA32_ARCH_CAPABILITIES`.
    pub fn cannot(mut self, bit: u32) -> Self {
        self.capabilities = self.capabilities.map(|word| word & !(1 << bit));
        self
    }

    pub fn is_guest(&self) -> bool {
        self.has(GUEST)
    }

    /// Returns all bits of `cpuid` that are set.
    pub fn bits(&self) -> Vec<Bit> {
        let all = self.leaves.keys().flat_map(|leaf| {
            (0..4).flat_map(move |register| (0..32).map(move |bit| (*leaf, register, bit)))
        });
        all.filter(|bit| self.has(*bit)).collect()
    }
}

const AMD: [u8; 12] = *b"AuthenticAMD";
const INTEL: [u8; 12] = *b"GenuineIntel";

/// "AMD's Zen 3 and 4 do not say which protection their microcode has." Family 19h: the model,
/// the stepping, and the oldest version of the microcode that protects from TSA. From AMD's
/// guidance on TSA, appendix. These are newer than those against SRSO.
pub const VERSIONS: [(u32, u32, u32); 16] = [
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

/// Zen 3, a Ryzen of the series 5000, with the microcode against TSA.
pub fn zen_3() -> Processor {
    let mut processor = Processor::new(AMD, [0x19, 0x21, 2], &[AMD_IBPB, LFENCE_WAITS]);
    processor.microcode = 0x0a20_1211;
    processor
}

/// Zen 4, a Ryzen of the series 8000 for laptops.
pub fn zen_4() -> Processor {
    let bits = [AMD_IBPB, IBPB_RET, LFENCE_WAITS, AUTOMATIC_IBRS];
    let mut processor = Processor::new(AMD, [0x19, 0x78, 0], &bits);
    processor.microcode = 0x0a70_800a;
    processor
}

/// The same in a virtual computer. The version of the microcode means nothing there, but the
/// host sets three bits.
pub fn zen_4_guest() -> Processor {
    let mut processor = zen_4();
    for bit in [GUEST, VERW_CLEAR, SBPB, IBPB_BRTYPE] {
        processor.set(bit, true);
    }
    processor.microcode = 0x0100_0065;
    processor
}

/// Zen 5, which says itself what its microcode can do.
pub fn zen_5() -> Processor {
    let bits = [
        AMD_IBPB,
        IBPB_RET,
        LFENCE_WAITS,
        AUTOMATIC_IBRS,
        VERW_CLEAR,
        SBPB,
        IBPB_BRTYPE,
    ];
    let mut processor = Processor::new(AMD, [0x1a, 0x44, 0], &bits);
    processor.microcode = 0x0b40_4032;
    processor
}

/// A later one, that says that it is free of all flaws which matter here.
pub fn free_amd() -> Processor {
    let mut processor = zen_5();
    for bit in TSA_NO.into_iter().chain([SRSO_NO]) {
        processor.set(bit, true);
    }
    processor
}

/// A processor of Intel that says that it is free of all flaws which matter here.
pub fn free_intel() -> Processor {
    let bits = [INTEL_IBPB, HAS_CAPABILITIES, MD_CLEAR];
    let mut processor = Processor::new(INTEL, [6, 0xcf, 2], &bits);
    let mut good = vec![RDCL_NO, IBRS_ALL, MDS_NO, TAA_NO, FB_CLEAR, BHI_NO];
    good.extend(MMIO_NO);
    good.extend([PBRSB_NO, GDS_NO, RFDS_NO, ITS_NO]);
    processor.capabilities = Some(good.iter().map(|bit| 1 << bit).sum());
    processor.microcode = 0x2100_0283;
    processor
}
