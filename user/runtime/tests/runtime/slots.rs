//! The empty slots of a program.

use std::collections::BTreeSet;

use abi::SlotName;
use proptest::prelude::*;
use runtime::slots::FreeSlots;

#[test]
fn every_slot_from_10_to_242_comes_once() {
    let mut slots = FreeSlots::new();
    assert_eq!(slots.count(), 233);
    let all: Vec<_> = std::iter::from_fn(|| slots.take()).collect();
    assert!(all.into_iter().eq((10..=242).map(SlotName::own)));
    assert_eq!((slots.count(), slots.take()), (0, None));
}

#[test]
fn a_slot_with_a_purpose_never_comes() {
    let mut slots = FreeSlots::new();
    while slots.take().is_some() {}
    // Slot 0, the root program's, that for ports, those for interrupts, those for more ports, those for links,
    // that for the log, one behind the last, and one of another CapTable.
    for slot in [
        SlotName::own(0),
        SlotName::own(1),
        SlotName::own(2),
        SlotName::own(3),
        SlotName::own(4),
        SlotName::own(5),
        SlotName::own(6),
        SlotName::own(7),
        SlotName::own(8),
        SlotName::own(9),
        SlotName::own(243),
        SlotName::own(254),
        SlotName::own(255),
        SlotName::own(256),
        SlotName::new(1, 10),
    ] {
        slots.give_back(slot);
        assert_eq!(slots.take(), None, "{slot:?}");
    }
    slots.give_back(SlotName::own(242));
    slots.give_back(SlotName::own(242));
    assert_eq!(slots.take(), Some(SlotName::own(242)));
    assert_eq!(slots.take(), None);
}

proptest! {
    /// No slot is given out twice, and always the lowest one that is free.
    #[test]
    fn it_behaves_like_a_set(steps in prop::collection::vec(prop::option::of(0_usize..300), 0..600)) {
        let mut slots = FreeSlots::new();
        let mut free: BTreeSet<u32> = (10..=242).collect();
        let mut taken = Vec::new();
        for step in steps {
            match step {
                Some(index) if index < taken.len() => {
                    let slot = taken.swap_remove(index);
                    free.insert(slot);
                    slots.give_back(SlotName::own(slot));
                }
                _ => {
                    let slot = free.pop_first();
                    prop_assert_eq!(slots.take(), slot.map(SlotName::own));
                    taken.extend(slot);
                }
            }
            prop_assert_eq!(slots.count(), free.len());
        }
    }
}
