//! What protects others from untrusted programs at each entry into the kernel and at each
//! return to a program.
//!
//! `docs/design/threads.md` says why these moments, and in which order. `kcore` decides for
//! which Thread. The assembly code in `entry` does the work, because no `ret` of the compiler
//! may come before the processor has forgotten its guesses. It looks only at the variables here.
//! It never looks at the Thread, which can be stopped or gone by then.

use kcore::ops::Protect;
use kcore::processor::Protection;

use super::tables::KERNEL_DATA;
use crate::cell::KernelCell;

/// Whether a marked Thread runs, or was the last one to run before this entry. The processor
/// must then forget its guesses at the next entry from a program.
///
/// It is `false` while the kernel sleeps. So an interrupt that comes then changes nothing.
pub static IS_MARKED: KernelCell<bool> = KernelCell::new(false);

/// Whether the processor must forget its guesses right before the next return to a program.
pub static FORGETS: KernelCell<bool> = KernelCell::new(false);

/// Whether the buffers must be cleared at each return to the Thread that runs.
pub static CLEARS: KernelCell<bool> = KernelCell::new(false);

/// Whether 32 calls must follow the write to MSR 49H. Never changes after boot.
pub static NEEDS_CALLS: KernelCell<bool> = KernelCell::new(false);

/// Whether this processor could show a program what is left in its buffers. Never changes
/// after boot.
static HAS_BUFFERS: KernelCell<bool> = KernelCell::new(false);

/// What `verw` reads: a segment that can be written to. Intel says that it is fastest with
/// one of these. It is a constant, so it lies in RAM that cannot change.
pub static SELECTOR: u16 = KERNEL_DATA;

/// How often the processor has forgotten its guesses since boot.
#[cfg(feature = "testing")]
pub static FORGOTTEN: KernelCell<u64> = KernelCell::new(0);

/// How often the buffers have been cleared since boot.
#[cfg(feature = "testing")]
pub static CLEARED: KernelCell<u64> = KernelCell::new(0);

/// Changes a variable that the assembly code reads.
fn set(variable: &KernelCell<bool>, value: bool) {
    // SAFETY: the kernel runs, so the assembly code does not read it now. No reference to it
    // exists. The compiler does not see the reader, so the write must not be left out.
    unsafe { variable.get().write_volatile(value) };
}

/// Notes at boot what this processor needs.
pub fn prepare(protection: Protection) {
    set(&NEEDS_CALLS, protection.needs_calls);
    set(&HAS_BUFFERS, protection.clears_buffers);
}

/// Notes that no program runs. An interrupt that wakes the kernel comes from no program, and
/// the processor has forgotten its guesses already at the entry from the last one.
pub fn leave_program() {
    set(&IS_MARKED, false);
    set(&CLEARS, false);
}

/// Notes what `kcore` has said about the Thread that runs next.
pub fn set_next(protect: Protect) {
    // SAFETY: only `prepare` writes this, during boot. No reference to it exists.
    let has_buffers = unsafe { HAS_BUFFERS.get().read() };
    set(&IS_MARKED, protect.is_marked);
    set(&FORGETS, protect.forget);
    set(&CLEARS, protect.is_marked && has_buffers);
}

/// Returns how often the processor has forgotten its guesses, and how often its buffers have
/// been cleared.
#[cfg(feature = "testing")]
pub fn counts() -> [u64; 2] {
    // SAFETY: only the assembly code writes these, at the start of an entry and at the end.
    // No reference to them exists, and the compiler must not remember older values.
    [&FORGOTTEN, &CLEARED].map(|count| unsafe { count.get().read_volatile() })
}
