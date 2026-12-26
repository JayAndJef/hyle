//! Mistakes that a kernel could make. The harness puts one of them between the kernel and the
//! IOMMU, and the tests in `mistakes` show that somebody notices.

use crate::intel;
use crate::numbers::Step;

/// The sort of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Message,
    Memory,
    Interrupts,
    ForgetDevice,
    ForgetPages,
    ForgetMessages,
    Wait,
}

pub const COMMANDS: [Sort; 4] = [
    Sort::ForgetDevice,
    Sort::ForgetPages,
    Sort::ForgetMessages,
    Sort::Wait,
];

/// What is wrong. Bits count from the lowest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// All steps of this sort are missing.
    LeaveOut(Sort),
    /// Only the last step of this sort in a round is missing.
    LeaveOutLast(Sort),
    /// All steps of the first sort come before those of the second one.
    Before(Sort, Sort),
    /// This bit of all steps of this sort has the other value. A command has 128 bits, and so
    /// has [`Sort::Memory`].
    Step(Sort, u32),
    /// This bit is wrong in each entry that maps a Page.
    Page(u32),
    /// This bit is wrong in each entry that leads to a table.
    Table(u32),
    /// The same for the kernel and an IOMMU of Intel.
    Intel(intel::Fault),
}

fn sort_of(step: &Step) -> Sort {
    match step {
        Step::Message { .. } => Sort::Message,
        Step::Memory { .. } => Sort::Memory,
        Step::Interrupts { .. } => Sort::Interrupts,
        Step::Command([first, _]) => match first >> 60 {
            1 => Sort::Wait,
            2 => Sort::ForgetDevice,
            3 => Sort::ForgetPages,
            5 => Sort::ForgetMessages,
            other => panic!("the tests do not know the command {other}"),
        },
        _ => panic!("this step is for an IOMMU of Intel"),
    }
}

fn flip(words: [u64; 2], bit: u32) -> [u64; 2] {
    let all = u128::from(words[0]) | u128::from(words[1]) << 64;
    let all = all ^ 1 << bit;
    let low = |all: u128| u64::try_from(all & u128::from(u64::MAX)).unwrap();
    [low(all), low(all >> 64)]
}

impl Fault {
    /// Damages the steps of a round.
    pub fn change(self, mut steps: Vec<Step>) -> Vec<Step> {
        match self {
            Self::LeaveOut(sort) => steps.retain(|step| sort_of(step) != sort),
            Self::LeaveOutLast(sort) => {
                if let Some(last) = steps.iter().rposition(|step| sort_of(step) == sort) {
                    steps.remove(last);
                }
            }
            Self::Before(early, late) => {
                let first = steps.iter().position(|step| sort_of(step) == late);
                if let Some(first) = first {
                    let (moved, rest): (Vec<Step>, Vec<Step>) =
                        { steps.drain(first..) }.partition(|step| sort_of(step) == early);
                    steps.extend(moved);
                    steps.extend(rest);
                }
            }
            Self::Step(sort, bit) => {
                for step in steps.iter_mut().filter(|step| sort_of(step) == sort) {
                    match step {
                        Step::Message { value, .. } => *value ^= 1 << bit,
                        Step::Memory { words, .. } | Step::Command(words) => {
                            *words = flip(*words, bit);
                        }
                        Step::Interrupts { word, .. } => *word ^= 1 << bit,
                        _ => unreachable!("`sort_of` has refused the others"),
                    }
                }
            }
            Self::Page(_) | Self::Table(_) => {}
            Self::Intel(fault) => fault.change(&mut steps),
        }
        steps
    }

    /// Damages a word that the IOMMU reads from a table in RAM.
    pub fn read(self, word: u64) -> u64 {
        let is_page = word >> 9 & 7 == 0;
        match self {
            _ if word & 1 == 0 => word,
            Self::Page(bit) if is_page => word ^ 1 << bit,
            Self::Table(bit) if !is_page => word ^ 1 << bit,
            _ => word,
        }
    }
}
