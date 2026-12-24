//! Waiting for an interrupt while no program can run.
//!
//! This is the only time when interrupts are on in the kernel. The interrupt then
//! enters the kernel from the kernel. The entry code calls [`note`], which only
//! remembers it. The functions here return it to the code that has waited.

use core::arch::asm;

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
    true
}

/// Lets the CPU sleep until an interrupt comes, and returns its number.
pub fn until_interrupt() -> u64 {
    loop {
        open();
        // SAFETY: `sti` lets interrupts in only after the next instruction. So none
        // can come before `hlt` and be slept through. `note` handles the one that
        // comes, and `cli` is for the case that something else has woken the CPU.
        unsafe { asm!("sti", "hlt", "cli") };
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
