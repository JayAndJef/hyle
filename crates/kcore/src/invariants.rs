//! Checks the rules in `docs/spec/invariants.md`.

use crate::addr::PhysAddr;
use crate::ops::Core;

/// A rule that does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The number of the rule in `docs/spec/invariants.md`.
    pub rule: u8,
    /// The slot or object where the problem shows.
    pub place: PhysAddr,
}

/// Checks every rule that a state can break, and returns the first broken one.
///
/// It is slow, so it is meant for tests and small systems.
///
/// # Errors
/// Fails if a rule does not hold.
pub fn check_all(_core: &Core) -> Result<(), Violation> {
    todo!()
}
