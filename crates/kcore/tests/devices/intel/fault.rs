//! Mistakes that a kernel for IOMMUs of Intel could make.

use super::hand;
use crate::numbers::Step;

/// The sort of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// The zeros of a new table.
    Zeros,
    FlushZeros,
    /// An entry of a table for a DeviceSpace.
    Entry,
    FlushEntry,
    Interrupt,
    FlushInterrupt,
    Context,
    FlushContext,
    ForgetContext,
    ForgetPages,
    ForgetInterrupt,
    Wait,
}

/// The right order.
pub const ALL: [Sort; 12] = [
    Sort::Zeros,
    Sort::FlushZeros,
    Sort::Entry,
    Sort::FlushEntry,
    Sort::Interrupt,
    Sort::FlushInterrupt,
    Sort::Context,
    Sort::FlushContext,
    Sort::ForgetContext,
    Sort::ForgetPages,
    Sort::ForgetInterrupt,
    Sort::Wait,
];

pub const FLUSHES: [Sort; 4] = [
    Sort::FlushZeros,
    Sort::FlushEntry,
    Sort::FlushInterrupt,
    Sort::FlushContext,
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
    /// This bit of all steps of this sort has the other value.
    Bit(Sort, u32),
    /// This bit is wrong in each entry that maps a Page.
    Page(u32),
    /// This bit is wrong in each entry that leads to a table.
    Table(u32),
    /// The IOMMU with this number gets no commands.
    Deaf(usize),
    /// 16 bytes are written in two halves, the lower one first.
    InHalves,
}

fn sort_of(step: &Step) -> Option<Sort> {
    let is_in = |at: &u64, start: u64, len: u64| (start..start + len).contains(at);
    Some(match step {
        // No table is there now, so a mistake shows only later. `manual`
        // has tests for that.
        Step::Elsewhere { .. } | Step::FlushElsewhere { .. } => return None,
        Step::Clear { .. } => Sort::Zeros,
        Step::Write { .. } => Sort::Entry,
        Step::WritePair { at, .. } if is_in(at, hand::INTERRUPTS, 0x1000) => Sort::Interrupt,
        Step::WritePair { .. } => Sort::Context,
        Step::Flush { lines: 64, .. } => Sort::FlushZeros,
        Step::Flush { at, .. } if is_in(at, hand::INTERRUPTS, 0x1000) => Sort::FlushInterrupt,
        Step::Flush { at, .. } if is_in(at, hand::CONTEXTS, 0x10_0000) => Sort::FlushContext,
        Step::Flush { .. } => Sort::FlushEntry,
        Step::Order { words, .. } => match words[0] & 0xf {
            1 => Sort::ForgetContext,
            2 => Sort::ForgetPages,
            4 => Sort::ForgetInterrupt,
            5 => Sort::Wait,
            other => panic!("the tests do not know the command {other}"),
        },
        _ => panic!("{step:?} is not for an IOMMU of Intel"),
    })
}

/// Entries for Pages of DeviceSpaces have SNP, and others do not.
const fn is_page(word: u64) -> bool {
    word & hand::SNOOPS != 0
}

impl Fault {
    /// Damages the steps of a round.
    pub fn change(self, steps: &mut Vec<Step>) {
        match self {
            Self::LeaveOut(sort) => steps.retain(|step| sort_of(step) != Some(sort)),
            Self::LeaveOutLast(sort) => {
                if let Some(last) = steps.iter().rposition(|step| sort_of(step) == Some(sort)) {
                    steps.remove(last);
                }
            }
            Self::Before(early, late) => {
                let first = steps.iter().position(|step| sort_of(step) == Some(late));
                if let Some(first) = first {
                    let (moved, rest): (Vec<Step>, Vec<Step>) =
                        { steps.drain(first..) }.partition(|step| sort_of(step) == Some(early));
                    steps.extend(moved);
                    steps.extend(rest);
                }
            }
            Self::Bit(sort, bit) => {
                for step in steps.iter_mut().filter(|step| sort_of(step) == Some(sort)) {
                    if let Step::WritePair { words, .. } | Step::Order { words, .. } = step {
                        words[usize::from(bit >= 64)] ^= 1 << (bit % 64);
                    }
                }
            }
            Self::Page(bit) | Self::Table(bit) => {
                for step in steps {
                    if let Step::Write { word, .. } = step
                        && *word != 0
                        && is_page(*word) == matches!(self, Self::Page(_))
                    {
                        *word ^= 1 << bit;
                    }
                }
            }
            Self::Deaf(deaf) => {
                steps.retain(|step| !matches!(step, Step::Order { unit, .. } if *unit == deaf));
            }
            Self::InHalves => {
                let halves = |step| match step {
                    Step::WritePair { at, words } => vec![
                        Step::Write { at, word: words[0] },
                        Step::Write {
                            at: at + 8,
                            word: words[1],
                        },
                    ],
                    step => vec![step],
                };
                *steps = steps.iter().copied().flat_map(halves).collect();
            }
        }
    }
}
