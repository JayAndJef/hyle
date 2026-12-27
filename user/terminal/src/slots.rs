//! The slots for the Notifications of clients, divided between the two kinds of `listen`.
//!
//! A program has 255 slots, and the terminal can have 256 clients. So not all of them can listen.
//! `listen` of [streams](protocol::streams) gets most slots, because every Unix program that waits
//! for several things at once needs one. The terminal's own `listen` is for the shell and for
//! programs that read by keys, of which there are few.

use core::array;

use abi::SlotName;
use runtime::slots::FreeSlots;

/// How many slots the terminal's own `listen` has. The program has 221 for both, so the 192 that
/// the other one can use at most are left.
const COUNT: usize = 28;

/// The slots for the terminal's own `listen`.
#[derive(Debug)]
pub(crate) struct OwnSlots {
    /// Those that are free.
    free: [Option<SlotName>; COUNT],
}

impl OwnSlots {
    /// Takes them out of `slots`. What stays there is for somebody else.
    pub(crate) fn take_from(slots: &mut FreeSlots) -> Self {
        Self {
            free: array::from_fn(|_| slots.take()),
        }
    }

    /// Returns a free slot. The last one is only for the controller. Otherwise other programs
    /// could use up all of them, and a new shell would never hear of a key.
    pub(crate) fn take(&mut self, is_controller: bool) -> Option<SlotName> {
        let count = self.free.iter().flatten().count();
        if count == 1 && !is_controller {
            return None;
        }
        self.free.iter_mut().find_map(Option::take)
    }

    /// Makes a slot free again. It must be empty, and come from here.
    pub(crate) fn give_back(&mut self, slot: SlotName) {
        if let Some(place) = self.free.iter_mut().find(|place| place.is_none()) {
            *place = Some(slot);
        }
    }
}
