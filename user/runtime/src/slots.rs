//! Which slots of a program are empty.

use abi::SlotName;
use protocol::programs::{LAST_SLOT, ROOT_SLOT};

use crate::calls::SlotCalls;

/// How many slots a program has, with slot 0, which nobody can use.
const SLOTS: usize = 256;

/// Hands out the empty slots of a program, from 2 to 255.
///
/// It only counts. If a program makes a second one, or uses slots without asking, two
/// capabilities want the same slot, and the second one does not arrive. So make one when the
/// program starts, and pass it on.
///
/// # Examples
/// ```
/// use abi::SlotName;
/// use runtime::slots::FreeSlots;
///
/// let mut slots = FreeSlots::new();
/// assert_eq!(slots.take(), Some(SlotName::own(2)));
/// assert_eq!(slots.take(), Some(SlotName::own(3)));
///
/// slots.give_back(SlotName::own(2));
/// assert_eq!(slots.take(), Some(SlotName::own(2)));
/// ```
#[derive(Debug)]
pub struct FreeSlots {
    /// Whether each slot is free.
    free: [bool; SLOTS],
}

impl FreeSlots {
    /// All slots are free, as when a program starts. Only [`ROOT_SLOT`] is not.
    #[must_use]
    pub const fn new() -> Self {
        let mut free = [true; SLOTS];
        let [none, root, ..] = &mut free;
        (*none, *root) = (false, false);
        Self { free }
    }

    /// Returns the free slot with the lowest number, or `None` if there is none.
    pub fn take(&mut self) -> Option<SlotName> {
        let index = self.free.iter().position(|is_free| *is_free)?;
        *self.free.get_mut(index)? = false;
        u32::try_from(index).ok().map(SlotName::own)
    }

    /// Makes a slot free again. It must be empty, as after `move`, or after a request that
    /// has failed. Slots that never belong to the empty ones are ignored.
    pub fn give_back(&mut self, slot: SlotName) {
        if ROOT_SLOT.raw() < slot.raw()
            && slot.raw() <= LAST_SLOT.raw()
            && let Ok(index) = usize::try_from(slot.raw())
            && let Some(is_free) = self.free.get_mut(index)
        {
            *is_free = true;
        }
    }

    /// Deletes the capability in a slot, if there is one, and makes the slot free again.
    pub fn delete(&mut self, calls: &mut impl SlotCalls, slot: SlotName) {
        calls.delete(slot);
        self.give_back(slot);
    }

    /// Returns how many slots are free.
    #[must_use]
    pub fn count(&self) -> usize {
        self.free.iter().filter(|is_free| **is_free).count()
    }
}

impl Default for FreeSlots {
    fn default() -> Self {
        Self::new()
    }
}
