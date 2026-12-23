//! The buffer that stands in for RAM.

use std::fmt;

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

/// Owns the buffer behind a `Window`. Only the window reads or writes it.
pub struct Ram {
    /// The whole buffer. It is a raw pointer, because a reference would claim
    /// that nobody else uses the bytes.
    blocks: *mut [Block],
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
        // bytes, aligned to 4,096 by `Block`. `Ram` frees it only when dropped,
        // and has no method that touches the bytes before that.
        let window = unsafe { Window::new(blocks.cast(), PhysAddr::new(start), len) };
        (Self { blocks }, window)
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
