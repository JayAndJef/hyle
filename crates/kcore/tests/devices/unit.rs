//! What the tests need from an IOMMU on paper, whoever makes it.

use std::collections::BTreeSet;

use crate::numbers::Step;

/// What comes of an access to memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    /// Nothing happens in RAM, and the IOMMU writes a report.
    Blocked,
    /// The same, but without a report.
    BlockedInSilence,
    /// It reaches this physical address, through the caches of the processor.
    Reaches(u64),
    /// The same, but the device can ask to go past the caches.
    ReachesPastCaches(u64),
    /// The tables are wrong.
    Broken(&'static str),
}

/// What comes of an interrupt message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sent {
    /// Nothing, and the IOMMU writes a report.
    Blocked,
    /// Nothing, without a report.
    BlockedInSilence,
    /// An interrupt with this vector, for the processor with this number.
    Interrupt { vector: u64, processor: u64 },
    /// The interrupt that calls the firmware (SMI). No entry can stop it.
    Firmware,
    /// The message passes as the device has written it.
    Unchecked,
    /// The tables are wrong.
    Broken(&'static str),
}

/// An access that a device has begun, and that may still be on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Begun {
    pub place: u16,
    /// The address that the device uses.
    pub address: u64,
    pub is_write: bool,
    /// The physical address.
    pub reaches: u64,
}

/// RAM, as an IOMMU reads it.
pub trait Memory {
    /// Reads 8 bytes. `None` if there is no RAM.
    fn word(&self, at: u64) -> Option<u64>;
}

impl<F: Fn(u64) -> Option<u64>> Memory for F {
    fn word(&self, at: u64) -> Option<u64> {
        self(at)
    }
}

/// All IOMMUs of a computer.
pub trait Iommu {
    /// Carries out a step of the kernel.
    fn step(&mut self, step: &Step);

    /// Returns what is wrong with the commands or with the tables as a whole.
    fn problem(&self) -> Option<&'static str>;

    /// Returns the accesses that can still be on their way.
    fn begun(&self) -> Vec<Begun>;

    /// A device accesses memory. Returns all that can come of it.
    fn access(
        &mut self,
        ram: &dyn Memory,
        place: u16,
        address: u64,
        is_write: bool,
    ) -> BTreeSet<Outcome>;

    /// A device writes this value to an address where a write is an interrupt. Returns all
    /// that can come of it.
    fn message(&mut self, ram: &dyn Memory, place: u16, address: u64, value: u64)
    -> BTreeSet<Sent>;

    /// Returns messages that a hostile device tries, besides those that all IOMMUs see.
    fn tried_messages(&self) -> Vec<(u64, u64)> {
        Vec::new()
    }

    /// The interrupt controller at this place reports a line whose register holds this.
    /// `None` if lines do not pass through tables that the kernel changes.
    fn line(&mut self, _place: u16, _register: u64) -> Option<BTreeSet<Sent>> {
        None
    }
}
