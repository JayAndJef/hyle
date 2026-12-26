//! The generator of the processor, and the check whether it is good.

use core::fmt;

/// How many numbers the check takes.
pub const NUMBERS: usize = 64;

/// How often the check tries to get each number.
pub const TRIES: usize = 1_000;

/// An instruction with which the processor gives out random numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instruction {
    /// Noise that was only cleaned.
    RdSeed,
    /// Numbers that the processor computes from such noise. It has them faster.
    RdRand,
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RdSeed => "RDSEED",
            Self::RdRand => "RDRAND",
        })
    }
}

/// What the server needs from the processor.
pub trait Processor {
    /// Returns whether the processor has this instruction.
    fn has(&mut self, instruction: Instruction) -> bool;

    /// Asks once for a number with 64 bits. `None` if there is none at the moment. The server
    /// calls this only for an instruction that exists.
    fn number(&mut self, instruction: Instruction) -> Option<u64>;

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// Why an instruction is not good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The processor does not have it.
    Missing,
    /// It has delivered nothing in [`TRIES`] tries.
    Silent,
    /// It has delivered a number that is 0 or has all bits set.
    Wrong(u64),
    /// It has delivered the same number twice.
    Repeats(u64),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The numbers are no secret: nobody uses anything from this source.
        match self {
            Self::Missing => write!(f, "this processor does not have it"),
            Self::Silent => write!(f, "it delivers nothing in {TRIES} tries"),
            Self::Wrong(number) => write!(f, "it delivers {number:#x}"),
            Self::Repeats(number) => write!(f, "it delivers {number:#x} twice"),
        }
    }
}

/// Returns whether a number is one that broken generators deliver.
pub(crate) const fn is_wrong(number: u64) -> bool {
    matches!(number, 0 | u64::MAX)
}

/// Takes [`NUMBERS`] numbers, and returns them if all are good.
///
/// # Errors
/// The first [`Problem`].
pub(crate) fn collect(
    processor: &mut impl Processor,
    instruction: Instruction,
) -> Result<[u64; NUMBERS], Problem> {
    if !processor.has(instruction) {
        return Err(Problem::Missing);
    }
    let mut numbers = [0; NUMBERS];
    for index in 0..NUMBERS {
        let mut tries = (0..TRIES).filter_map(|_| processor.number(instruction));
        let number = tries.next().ok_or(Problem::Silent)?;
        if is_wrong(number) {
            return Err(Problem::Wrong(number));
        }
        let (before, rest) = numbers.split_at_mut(index);
        if before.contains(&number) {
            return Err(Problem::Repeats(number));
        }
        if let Some(place) = rest.first_mut() {
            *place = number;
        }
    }
    Ok(numbers)
}
