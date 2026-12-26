//! The code under test, and the only file that names what is new in the core: the marks, the
//! moments, and the decision about the processor. The names are those of the core. What the tests
//! expect from them is from the pages alone.

use kcore::machine::Machine;
use kcore::processor::{Facts, Reason};

use crate::booted::Booted;
use crate::machine::X86;
use crate::numbers::*;
use crate::processor::{Outcome, Processor, Why};

/// What boot tells the core.
fn machine(has_protection: bool) -> Machine {
    Machine {
        can_protect: has_protection,
        ..X86
    }
}

/// Returns what the kernel would read from this processor.
fn facts(processor: &Processor) -> Facts {
    let [_, _, leaf_1_ecx, _] = processor.leaf(1);
    let [_, leaf_7_ebx, _, leaf_7_edx] = processor.leaf(7);
    let [_, amd_8_ebx, ..] = processor.leaf(0x8000_0008);
    let [amd_21_eax, _, amd_21_ecx, _] = processor.leaf(0x8000_0021);
    let mut facts = Facts {
        maker: processor.maker_words(),
        signature: processor.signature(),
        leaf_1_ecx,
        leaf_7_ebx,
        leaf_7_edx,
        amd_8_ebx,
        amd_21_eax,
        amd_21_ecx,
        capabilities: 0,
        // Nothing is switched off.
        switches: 0,
        version: 0,
    };
    // The kernel reads these two only if the core says that they are there.
    if facts.has_capabilities() {
        facts.capabilities = processor.capabilities.unwrap_or(0);
    }
    if facts.has_version() {
        facts.version = processor.microcode;
    }
    facts
}

/// Decides whether this processor can protect others.
pub fn decide(processor: &Processor) -> Outcome {
    match facts(processor).protection() {
        Ok(protection) => Ok((protection.clears_buffers, protection.needs_calls)),
        Err(reason) => Err(match reason {
            Reason::Unknown => Why::Unknown,
            Reason::Settings => Why::Settings,
            Reason::Meltdown => Why::Meltdown,
            Reason::NoSmep => Why::NoSmep,
            Reason::CannotForget => Why::CannotForget,
            Reason::OldMicrocode => Why::OldMicrocode,
        }),
    }
}

/// The core.
pub struct Real {
    booted: Booted,
    /// What it has said last about the Thread that runs.
    next: Option<Next>,
}

impl Real {
    pub fn new(scene: &Scene) -> Self {
        let booted = Booted::new(scene, machine(scene.has_protection), true);
        let mut real = Self { booted, next: None };
        real.choose();
        real
    }

    fn choose(&mut self) {
        let thread = self.booted.choose();
        // The kernel asks exactly once before each return to a program.
        self.next = thread.map(|_| {
            let protect = self.booted.core.protect_next();
            Next {
                forget: protect.forget,
                is_marked: protect.is_marked,
            }
        });
    }
}

impl Kernel for Real {
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen {
        let answer = self.booted.enter(now, cause, steps);
        self.choose();
        self.booted.look(answer, self.next)
    }

    fn look(&self) -> Seen {
        self.booted.look(None, self.next)
    }

    fn thread_in(&self, slot: u64) -> Option<u64> {
        self.booted.thread_in(slot)
    }

    fn fill(&mut self, page: u64, value: u64) {
        self.booted.fill(page, value);
    }
}
