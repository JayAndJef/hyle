//! Where new objects go inside an Untyped. Only arithmetic on numbers, so that
//! proof tools can check it by itself.
//!
//! All positions are offsets from the start of the Untyped. An Untyped starts at
//! a multiple of its own size, so an offset that is a multiple of a smaller size
//! gives an address that is one too.

use crate::addr::{PhysAddr, SizeBits};

/// The most bytes that one step of a reset clears.
pub(crate) const RESET_STEP: u64 = 4096;

/// The part of an Untyped that a row of new objects takes up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    /// Where the first object starts.
    pub first: u64,
    /// Where the last object ends, which becomes the new `used`.
    pub end: u64,
}

/// Finds room for `count` objects of size `object` in an Untyped of size
/// `untyped`, at the first multiple of `object` at or after `used`. Returns
/// `None` if they do not fit.
pub(crate) fn place(
    used: u64,
    untyped: SizeBits,
    object: SizeBits,
    count: u64,
) -> Option<Placement> {
    // Rounding an address up is the same calculation as rounding an offset up.
    let first = PhysAddr::new(used).align_up(object)?.raw();
    let end = first.checked_add(object.bytes().checked_mul(count)?)?;
    if end <= untyped.bytes() {
        Some(Placement { first, end })
    } else {
        None
    }
}

/// Returns the `used` that follows after one step of a reset. The step clears
/// the bytes between the new value and the old one.
///
/// Every new value is a multiple of [`RESET_STEP`], so only the first step can be
/// shorter.
pub(crate) const fn after_reset_step(used: u64) -> u64 {
    let last_byte = used.saturating_sub(1);
    last_byte.saturating_sub(last_byte % RESET_STEP)
}

/// Returns the address `offset` bytes after `start`.
///
/// No Untyped reaches past the last 64-bit address, so for an offset inside one
/// this is exact.
pub(crate) const fn address(start: PhysAddr, offset: u64) -> PhysAddr {
    PhysAddr::new(start.raw().saturating_add(offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(bits: u8) -> SizeBits {
        SizeBits::new(bits).unwrap()
    }

    #[test]
    fn objects_can_fill_the_untyped() {
        let all = Placement {
            first: 0,
            end: 8192,
        };
        assert_eq!(place(0, bits(13), bits(12), 2), Some(all));
        assert_eq!(place(0, bits(13), bits(12), 3), None);
        assert_eq!(place(8192, bits(13), bits(6), 1), None);
    }

    #[test]
    fn objects_start_at_a_multiple_of_their_size() {
        let second_page = Placement {
            first: 4096,
            end: 8192,
        };
        assert_eq!(place(64, bits(13), bits(12), 1), Some(second_page));
        // Two pages of bytes are free, but not two whole pages.
        assert_eq!(place(64, bits(13), bits(12), 2), None);
    }

    #[test]
    fn an_object_larger_than_the_untyped_does_not_fit() {
        assert_eq!(place(0, bits(6), bits(47), 256), None);
    }

    #[test]
    fn a_reset_reaches_0_in_steps_of_at_most_4096() {
        assert_eq!(after_reset_step(64), 0);
        assert_eq!(after_reset_step(4096), 0);
        assert_eq!(after_reset_step(4160), 4096);
        assert_eq!(after_reset_step(12288), 8192);
    }
}
