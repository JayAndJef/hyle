//! Global variables of the kernel.

use core::cell::UnsafeCell;

/// A global variable without a lock.
///
/// It needs none: there is one CPU, and interrupts are off while the kernel
/// runs, so nothing can interrupt one use of it with another. The one exception is
/// the time while the kernel sleeps. An interrupt then uses only the variable of
/// `halt`, which says how that stays apart, and reads those of `protection`, which do not change
/// while the kernel sleeps.
pub struct KernelCell<T>(UnsafeCell<T>);

// SAFETY: only one thing runs in the kernel at a time, so two uses never
// overlap. `get` makes its callers promise the rest.
unsafe impl<T> Sync for KernelCell<T> {}

impl<T> KernelCell<T> {
    /// Makes a variable with its first value.
    pub const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    /// Returns where the value is. Whoever uses the pointer must make sure that
    /// no reference to the value exists at the same time.
    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}
