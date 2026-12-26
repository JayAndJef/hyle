//! What the server needs from the computer. The program has the real things, and a test
//! imitations, which can lie.

use crate::trouble::Trouble;

/// The device, and the log.
pub trait Hardware: virtio::Hardware {
    /// Tells the user that something is wrong. The same trouble comes only once in a row.
    fn report(&mut self, trouble: Trouble);
}
