//! The parts of the computer that limit what devices reach: the IOMMUs.
//!
//! [`amd`] and [`intel`] know their registers. Here is what both have in common.
//! `docs/design/iommu.md` explains the steps.

use core::arch::asm;
use core::fmt;
use core::hint::spin_loop;

use kcore::acpi::Controllers;
use kcore::addr::PhysAddr;
use kcore::boot::BootError;
use kcore::iommu::{IommuWork, Unusable};

use super::clock::KernelClock;
use super::paging::{MapError, PAGE};
use super::{apic, io_apic};
use crate::boot::RAM_START;

pub mod amd;
pub mod intel;

/// Where the kernel maps the registers of the first IOMMU: behind those of the interrupt
/// controllers for devices.
const REGISTERS: u64 = io_apic::REGISTERS + Controllers::MAX as u64 * PAGE;

/// How far the registers of the next IOMMU are from there. No kind needs more.
const REGISTERS_DISTANCE: u64 = 8 * PAGE;

/// The vector of the first interrupt that is a message, which has the number 128.
const FIRST_MESSAGE: u8 = (apic::FIRST_DEVICE + 128) as u8;

/// Returns where the registers of IOMMU number `index`, below
/// [`MAX_UNITS`](kcore::iommu::MAX_UNITS), belong.
pub const fn address_of_registers(index: usize) -> u64 {
    REGISTERS + index as u64 * REGISTERS_DISTANCE
}

/// Why the kernel cannot use the IOMMUs.
#[derive(Debug)]
pub enum Failure {
    /// The firmware or the hardware does not offer what the kernel needs.
    Unusable(Unusable),
    /// There is not enough RAM.
    Ram(BootError),
    /// The registers could not be mapped.
    Map(MapError),
    /// An IOMMU did not do what it should. This was its status.
    NoAnswer(u64),
    /// Something else.
    Other(&'static str),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unusable(reason) => write!(f, "{reason}"),
            Self::Ram(reason) => write!(f, "no RAM for the IOMMUs: {reason:?}"),
            Self::Map(reason) => write!(f, "{reason}"),
            Self::NoAnswer(status) => {
                write!(f, "the IOMMU does not answer (status {status:#x})")
            }
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

impl From<Unusable> for Failure {
    fn from(reason: Unusable) -> Self {
        Self::Unusable(reason)
    }
}

impl From<BootError> for Failure {
    fn from(reason: BootError) -> Self {
        Self::Ram(reason)
    }
}

impl From<MapError> for Failure {
    fn from(reason: MapError) -> Self {
        Self::Map(reason)
    }
}

/// The registers of one IOMMU.
#[derive(Clone, Copy)]
pub enum Registers {
    /// Of AMD.
    Amd(amd::Registers),
    /// Of Intel.
    Intel(intel::Registers),
}

impl Registers {
    /// Switches the IOMMU off, unless it is off already. Then nothing limits devices.
    ///
    /// # Errors
    /// `NoAnswer` if it does not stop.
    pub fn stop(self, clock: &mut KernelClock) -> Result<(), Failure> {
        match self {
            Self::Amd(registers) => registers.stop(clock),
            Self::Intel(registers) => registers.stop(clock),
        }
    }
}

/// All IOMMUs of the computer, which limit what devices reach. They run.
pub enum Iommus {
    /// Those of AMD.
    Amd(amd::Iommus),
    /// Those of Intel.
    Intel(intel::Iommus),
}

impl Iommus {
    /// Returns how many there are, and who has made them.
    pub fn count(&self) -> (usize, &'static str) {
        match self {
            Self::Amd(iommus) => (iommus.count(), "AMD"),
            Self::Intel(iommus) => (iommus.count(), "Intel"),
        }
    }

    /// Tells all IOMMUs what has changed. When this returns, no device can use anything old
    /// any more.
    ///
    /// # Errors
    /// `NoAnswer` if an IOMMU does not answer. The kernel must not go on then, because a
    /// device could still reach RAM that is about to be used for something else.
    pub fn tell(&mut self, work: &IommuWork, clock: &mut KernelClock) -> Result<(), Failure> {
        match self {
            Self::Amd(iommus) => iommus.tell(work, clock),
            Self::Intel(iommus) => iommus.tell(work, clock),
        }
    }

    /// Looks for reports about what was blocked, and writes at most one line.
    pub fn report(&mut self, now: u64) {
        match self {
            Self::Amd(iommus) => iommus.report(now),
            Self::Intel(iommus) => iommus.report(now),
        }
    }

    /// Returns when the kernel must call [`Iommus::report`] again, if there is something left
    /// to write.
    pub fn next_line_at(&self) -> Option<u64> {
        match self {
            Self::Amd(iommus) => iommus.next_line_at(),
            Self::Intel(iommus) => iommus.next_line_at(),
        }
    }
}

/// Waits until something is true, but not for long: [`Patience`](kcore::clock::Patience)
/// says when this gives up. Returns whether it is true.
fn wait_until(clock: &mut KernelClock, is_true: impl Fn() -> bool) -> bool {
    let mut patience = clock.patience();
    loop {
        if is_true() {
            return true;
        }
        if clock.is_over(&mut patience) {
            // Something outside the kernel can have held up the CPU since the last look.
            return is_true();
        }
        spin_loop();
    }
}

/// Returns where the kernel reaches the byte `offset` behind a physical address.
const fn at(start: PhysAddr, offset: u64) -> *mut u8 {
    (RAM_START + start.raw() + offset) as *mut u8
}

/// Writes 16 bytes so that the IOMMU never sees only half of them. An ordinary write does not
/// promise that for more than 8.
///
/// The function for this instruction in `core` cannot be linked in a debug build: it calls
/// another one that does not exist here.
///
/// # Safety
/// The CPU must have `cmpxchg16b`. `place` must be a multiple of 16, and mapped for writing.
/// Nothing but the caller may write there.
unsafe fn write_at_once(place: *mut [u64; 2], [low, high]: [u64; 2]) {
    // It writes only if `rdx` and `rax` hold what is there already, and otherwise loads that
    // into them. Nobody else writes there, so the second time succeeds.
    //
    // SAFETY: the caller promises that the instruction exists and may write there. It needs
    // `rbx`, which the compiler keeps for itself, so that gets its old value back.
    unsafe {
        asm!(
            "xchg rbx, {low}",
            "2:",
            "lock cmpxchg16b [rdi]",
            "jne 2b",
            "mov rbx, {low}",
            // Not in any register, because that could be `rbx`.
            in("rdi") place,
            low = inout(reg) low => _,
            in("rcx") high,
            inout("rax") 0_u64 => _,
            inout("rdx") 0_u64 => _,
            options(nostack),
        );
    };
}
