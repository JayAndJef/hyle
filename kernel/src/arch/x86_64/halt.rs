//! Waiting for an interrupt while no program can run.
//!
//! This is the only time when interrupts are on in the kernel. The interrupt then
//! enters the kernel from the kernel. The entry code calls [`note`], which only
//! remembers it. The functions here return it to the code that has waited.

use core::arch::{asm, naked_asm};

use super::entry::Registers;
use crate::cell::KernelCell;

/// Whether the kernel waits, and which interrupt has come.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Interrupts are off.
    No,
    /// One may come now.
    Open,
    /// This one has come.
    Came(u64),
}

/// The state of the wait.
static WAIT: KernelCell<Wait> = KernelCell::new(Wait::No);

/// Remembers an interrupt that has come while the kernel waits, and keeps others from
/// coming before it is handled. Returns `false` if the kernel does not wait.
pub fn note(registers: &mut Registers) -> bool {
    // SAFETY: the code that waits uses `WAIT` only while interrupts are off.
    let was = unsafe { WAIT.get().read() };
    if was != Wait::Open {
        return false;
    }
    // SAFETY: as above.
    unsafe { WAIT.get().write(Wait::Came(registers.cause)) };
    // Returning restores the flags, and with them "interrupts are on". A second one
    // could then come before the first is handled, and the first would be lost.
    registers.rflags &= !(1 << 9);
    // An interrupt should never come between `sti` and `hlt`. But if the firmware
    // interrupts the CPU there, some may forget that. The CPU would then sleep with
    // interrupts off, for ever. So the kernel goes on after `hlt` in any case.
    let halt = sleep as *const () as u64 + STI_LENGTH;
    if registers.rip == halt {
        registers.rip += HLT_LENGTH;
    }
    true
}

/// The length of the instruction `sti`.
const STI_LENGTH: u64 = 1;
/// The length of the instruction `hlt`.
const HLT_LENGTH: u64 = 1;

/// Lets interrupts in, and sleeps until one comes. They are off again at the end.
///
/// `sti` lets them in only after the next instruction. So none can come before `hlt`
/// and be slept through. `cli` is for the case that something else has woken the CPU.
/// [`note`] relies on `hlt` being the second instruction.
///
/// # Safety
/// [`WAIT`] must be `Open`.
#[unsafe(naked)]
unsafe extern "C" fn sleep() {
    naked_asm!("sti", "hlt", "cli", "ret", "int3")
}

/// Lets the CPU sleep until an interrupt comes, and returns its number.
pub fn until_interrupt() -> u64 {
    loop {
        open();
        // SAFETY: `open` has said that one may come, and `note` handles it.
        unsafe { sleep() };
        if let Some(vector) = close() {
            return vector;
        }
    }
}

/// Returns the number of an interrupt that is waiting already, if there is one.
pub fn waiting_interrupt() -> Option<u64> {
    open();
    // SAFETY: as in `until_interrupt`. An interrupt that waits comes after `nop`.
    unsafe { asm!("sti", "nop", "cli") };
    close()
}

/// Says that an interrupt may come now.
fn open() {
    // SAFETY: interrupts are off, so `note` does not run.
    unsafe { WAIT.get().write_volatile(Wait::Open) };
}

/// Says that none may come any more, and returns the one that has.
fn close() -> Option<u64> {
    // SAFETY: interrupts are off again, so `note` does not run.
    let wait = unsafe { WAIT.get().read_volatile() };
    // SAFETY: as above.
    unsafe { WAIT.get().write(Wait::No) };
    match wait {
        Wait::Came(vector) => Some(vector),
        Wait::No | Wait::Open => None,
    }
}
