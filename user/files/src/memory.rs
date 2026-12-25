//! Makes sure that memory is left before the server keeps something.

use alloc::vec::Vec;
use core::hint::black_box;

use protocol::Error;
use protocol::files::FULL;

/// How many bytes in a row must be free. All small things that one request keeps need much less.
/// So there is also enough left for a request that keeps nothing, but works with a path.
const RESERVE: usize = 1 << 18;

/// Fails if the server has nearly no memory left.
///
/// Rust's maps and `Box` cannot report that there is none: the program ends then. So the server
/// calls this before it adds to a map, and never lets a request choose the size of anything but
/// a `Vec`, which can report it.
///
/// It takes a large block and gives it back at once. The heap of the runtime keeps the block for
/// what comes next.
///
/// # Errors
/// [`FULL`].
pub(crate) fn check() -> Result<(), Error> {
    let mut block = Vec::<u8>::new();
    block.try_reserve_exact(RESERVE).map_err(|_| FULL)?;
    // The compiler may leave out memory that nobody looks at.
    black_box(&block);
    Ok(())
}
