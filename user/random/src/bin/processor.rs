//! The instructions of the real processor.

use core::arch::x86_64::{__cpuid, _rdrand64_step, _rdseed64_step};

use random::{Instruction, Processor};
use runtime::kernel;

/// The bit of `ecx` in part 1 of `CPUID` that says that there is `RDRAND`.
const HAS_RDRAND: u32 = 1 << 30;

/// The bit of `ebx` in part 7 of `CPUID` that says that there is `RDSEED`.
const HAS_RDSEED: u32 = 1 << 18;

/// The processor on which this program runs.
#[derive(Clone, Copy, Debug)]
pub struct RealProcessor {
    /// Whether it has `RDSEED`.
    has_rdseed: bool,
    /// Whether it has `RDRAND`.
    has_rdrand: bool,
}

impl RealProcessor {
    /// Asks the processor what it has. The kernel allows `CPUID` for programs.
    #[must_use]
    pub fn new() -> Self {
        // A processor answers for a part above its last one with anything.
        let last = __cpuid(0).eax;
        Self {
            has_rdseed: last >= 7 && __cpuid(7).ebx & HAS_RDSEED != 0,
            has_rdrand: last >= 1 && __cpuid(1).ecx & HAS_RDRAND != 0,
        }
    }
}

impl Processor for RealProcessor {
    fn has(&mut self, instruction: Instruction) -> bool {
        match instruction {
            Instruction::RdSeed => self.has_rdseed,
            Instruction::RdRand => self.has_rdrand,
        }
    }

    fn number(&mut self, instruction: Instruction) -> Option<u64> {
        if !self.has(instruction) {
            return None;
        }
        let mut number = 0;
        let is_there = match instruction {
            // SAFETY: `CPUID` has said that the processor has this instruction. It changes only
            // the number and the flags.
            Instruction::RdSeed => unsafe { _rdseed64_step(&mut number) },
            // SAFETY: the same.
            Instruction::RdRand => unsafe { _rdrand64_step(&mut number) },
        };
        (is_there == 1).then_some(number)
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }
}
