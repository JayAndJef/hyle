//! The buffer that stands in for RAM.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use kcore::addr::PhysAddr;
use kcore::mem::Window;

/// What every byte holds before the core starts. It is not zero, so a test
/// notices RAM that the core forgot to clear. It also differs from the `0xa5`
/// that the core writes over finished objects.
const DIRT: u8 = 0x5b;

/// 4 KiB at an address that is a multiple of 4 KiB, as a `Window` needs.
#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Block([u8; 4096]);

/// Owns the buffer behind a `Window`. Besides the window, the tests reach it
/// where a real computer does: boot fills page tables, and the processor reads
/// them and marks entries as used.
pub struct Ram {
    /// The whole buffer. It is a raw pointer, because a reference would claim
    /// that nobody else uses the bytes.
    blocks: *mut [Block],
    /// The physical address of its first byte.
    start: u64,
}

impl Ram {
    /// Makes `blocks` × 4 KiB of dirty RAM that starts at the physical address
    /// `start`.
    ///
    /// The window must be dropped before the `Ram`, or at least not be used
    /// after it. `Real` in `kernel.rs` owns both and keeps this order.
    pub fn new(blocks: usize, start: u64) -> (Self, Window) {
        let buffer = vec![Block([DIRT; 4096]); blocks].into_boxed_slice();
        let len = u64::try_from(size_of_val(&*buffer)).unwrap();
        let blocks = Box::into_raw(buffer);
        // SAFETY: The pointer comes from a live allocation of `len` initialised
        // bytes, aligned to 4,096 by `Block`. `Ram` frees it only when dropped.
        // Its other methods run between those of the window, never during one,
        // and leave all bytes initialised.
        let window = unsafe { Window::new(blocks.cast(), PhysAddr::new(start), len) };
        (Self { blocks, start }, window)
    }

    /// Returns the 64-bit number at the physical address `at`, as the processor
    /// accesses it.
    fn word(&self, at: u64) -> &AtomicU64 {
        let offset = usize::try_from(at.checked_sub(self.start).unwrap()).unwrap();
        assert!(offset + 8 <= self.blocks.len() * 4096, "{at:#x} is no RAM");
        assert!(offset.is_multiple_of(8), "{at:#x} is not a multiple of 8");
        let word = self.blocks.cast::<u8>().wrapping_add(offset).cast();
        // SAFETY: The 8 bytes are aligned and inside the buffer, which lives as
        // long as `self`. The tests have one thread per window, and no function
        // of the window runs while one of `Ram` does. So no access without
        // atomics happens at the same time.
        unsafe { AtomicU64::from_ptr(word) }
    }

    /// Reads the 64-bit number at the physical address `at`.
    pub fn read(&self, at: u64) -> u64 {
        self.word(at).load(Ordering::Relaxed)
    }

    /// Writes the 64-bit number at the physical address `at`.
    ///
    /// A test that writes to a kernel object breaks point 4 of the contract of
    /// `Window::new` on purpose. The bytes stay initialised, so nothing undefined
    /// happens: the core finds wrong numbers and says so.
    pub fn write(&self, at: u64, value: u64) {
        self.word(at).store(value, Ordering::Relaxed);
    }
}

impl Drop for Ram {
    fn drop(&mut self) {
        // SAFETY: `new` got this pointer from `Box::into_raw`, and only this
        // line turns it back into a box, once.
        drop(unsafe { Box::from_raw(self.blocks) });
    }
}

impl fmt::Debug for Ram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ram({} blocks)", self.blocks.len())
    }
}
