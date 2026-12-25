//! Makes sure that memory is left before the server keeps something.

use protocol::Error;
use protocol::files::FULL;
use runtime::reserve::has_memory;

/// How many bytes in a row must be free. All small things that one request keeps need much less.
/// So there is also enough left for a request that keeps nothing, but works with a path.
const RESERVE: usize = 1 << 18;

/// Fails if the server has nearly no memory left.
///
/// Rust's maps and `Box` cannot report that there is none: the program ends then. So the server
/// calls this before it adds to a map, and never lets a request choose the size of anything but
/// a `Vec`, which can report it.
///
/// # Errors
/// [`FULL`].
pub(crate) fn check() -> Result<(), Error> {
    check_for(0)
}

/// Does the same before something that needs up to `bytes` more. RedoxFS cannot report either
/// that there is no memory.
///
/// # Errors
/// [`FULL`].
pub(crate) fn check_for(bytes: usize) -> Result<(), Error> {
    has_memory(bytes.saturating_add(RESERVE))
        .then_some(())
        .ok_or(FULL)
}
