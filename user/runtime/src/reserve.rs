//! Finding out whether a program still has memory, before it needs some.

use alloc::vec::Vec;
use core::hint::black_box;

/// Returns whether the program can still get so many bytes in a row.
///
/// Rust's maps and `Box` cannot report that there is no memory: the program ends then. So a
/// server calls this before it adds something small for a client to a map, with a number that is
/// far larger than what it adds.
///
/// It takes a block of this size and gives it back at once. The heap keeps the block for what
/// comes next.
///
/// # Examples
/// ```
/// assert!(runtime::reserve::has_memory(1 << 16));
/// assert!(!runtime::reserve::has_memory(usize::MAX));
/// ```
#[must_use]
pub fn has_memory(bytes: usize) -> bool {
    let mut block = Vec::<u8>::new();
    let is_there = block.try_reserve_exact(bytes).is_ok();
    // The compiler may leave out memory that nobody looks at.
    black_box(&block);
    is_there
}
