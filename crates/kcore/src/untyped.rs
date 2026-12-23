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

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Any size, or none if the proof does not need to look at this case.
    fn any_size() -> SizeBits {
        let size = SizeBits::new(kani::any());
        // TRUST: these are all sizes there are.
        kani::assume(size.is_some());
        size.unwrap_or(SizeBits::MAX)
    }

    /// Returns any `used` that an Untyped of this size can have.
    fn any_used(untyped: SizeBits) -> u64 {
        let used = kani::any();
        // TRUST: `check_all` tests this for every Untyped (rule 13).
        kani::assume(used <= untyped.bytes());
        used
    }

    /// Returns any number of objects that `Count` allows.
    fn any_count() -> u64 {
        let count = kani::any();
        // TRUST: `Count::new` refuses every other number.
        kani::assume(count >= 1 && count <= 256);
        count
    }

    /// New objects never overlap anything made before, never reach past the end
    /// of the Untyped, and start at a multiple of their size.
    #[kani::proof]
    fn new_objects_lie_in_the_free_part() {
        let untyped = any_size();
        let object = any_size();
        let used = any_used(untyped);
        let count = any_count();
        if let Some(room) = place(used, untyped, object, count) {
            assert!(room.first >= used);
            assert!(room.end <= untyped.bytes());
            assert!(room.first % object.bytes() == 0);
            assert!(room.end - room.first == object.bytes() * count);
        }
    }

    /// `place` fails only if there is no room at any offset.
    #[kani::proof]
    fn room_is_found_if_there_is_any() {
        let untyped = any_size();
        let object = any_size();
        let used = any_used(untyped);
        let count = any_count();
        if place(used, untyped, object, count).is_none() {
            let first: u64 = kani::any();
            let is_candidate = first >= used
                && first <= untyped.bytes()
                && PhysAddr::new(first).is_aligned(object);
            if is_candidate {
                assert!(object.bytes() * count > untyped.bytes() - first);
            }
        }
    }

    /// Each step of a reset frees at least 1 and at most 4,096 bytes.
    #[kani::proof]
    fn a_reset_step_makes_progress() {
        let used: u64 = kani::any();
        let next = after_reset_step(used);
        assert!(used == 0 || next < used);
        assert!(used - next <= RESET_STEP);
    }
}
