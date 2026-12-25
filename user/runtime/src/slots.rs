//! Which slots of a program are empty.

use abi::SlotName;
use protocol::programs::INTERRUPT_SLOTS;

use crate::calls::SlotCalls;
use crate::log::LOG_SLOT;

/// How many slots a program has, with slot 0, which nobody can use.
const SLOTS: usize = 256;

/// The last slot before those that a program can use as it likes.
const LAST_KEPT: SlotName = {
    let [.., last] = INTERRUPT_SLOTS;
    last
};

/// Hands out the empty slots of a program, from 7 to 254. Slot 1 is that of the root program,
/// slot 2 is kept for [I/O ports](protocol::programs::PORTS_SLOT), slots 3 to 6 for
/// [interrupts](INTERRUPT_SLOTS), and slot 255 for [printing](LOG_SLOT).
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
/// assert_eq!(slots.take(), Some(SlotName::own(7)));
/// assert_eq!(slots.take(), Some(SlotName::own(8)));
///
/// slots.give_back(SlotName::own(7));
/// assert_eq!(slots.take(), Some(SlotName::own(7)));
/// ```
#[derive(Debug)]
pub struct FreeSlots {
    /// Whether each slot is free.
    free: [bool; SLOTS],
}

impl FreeSlots {
    /// All slots are free that a program can use as it likes.
    #[must_use]
    pub const fn new() -> Self {
        let mut free = [true; SLOTS];
        let [none, root, ports, one, two, three, four, .., log] = &mut free;
        (*none, *root, *ports, *log) = (false, false, false, false);
        // The slots for interrupts.
        (*one, *two, *three, *four) = (false, false, false, false);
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
        if LAST_KEPT.raw() < slot.raw()
            && slot.raw() < LOG_SLOT.raw()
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
