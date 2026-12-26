//! Copies of blocks of the disk, so that not every request has to wait for it.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::blocks::BLOCK;

/// A place for one block.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    /// Which block is there.
    block: Option<u64>,
    /// Whether somebody has read it since the hand came by.
    is_used: bool,
}

/// Blocks as they are on the disk. Whoever writes to the disk has to keep it right, with
/// [`put`](Self::put) or [`clear`](Self::clear).
///
/// If all places are taken, a hand goes around them. It skips each one that was used since it
/// last came by, and takes the first other one. So blocks that are used often stay, and finding
/// a place takes few steps.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    /// The bytes, with [`BLOCK`] for each place.
    bytes: Vec<u8>,
    /// What is in each place.
    places: Vec<Place>,
    /// The place of each block.
    found: BTreeMap<u64, usize>,
    /// The place where the hand is.
    hand: usize,
}

impl Cache {
    /// Has room for `blocks` blocks, or for fewer if there is not enough memory.
    pub(crate) fn new(mut blocks: usize) -> Self {
        let mut bytes = Vec::new();
        while blocks > 0
            && bytes
                .try_reserve_exact(blocks.saturating_mul(BLOCK))
                .is_err()
        {
            blocks /= 2;
        }
        bytes.resize(blocks.saturating_mul(BLOCK), 0);
        let mut places = Vec::new();
        places.resize(blocks, Place::default());
        Self {
            bytes,
            places,
            found: BTreeMap::new(),
            hand: 0,
        }
    }

    /// Returns how many blocks fit.
    pub(crate) const fn room(&self) -> usize {
        self.places.len()
    }

    /// Returns the bytes of a place.
    fn bytes(&mut self, place: usize) -> Option<&mut [u8]> {
        let start = place.checked_mul(BLOCK)?;
        self.bytes.get_mut(start..start.checked_add(BLOCK)?)
    }

    /// Copies a block out. Returns whether it was there.
    pub(crate) fn get(&mut self, block: u64, copy: &mut [u8]) -> bool {
        let Some(index) = self.found.get(&block).copied() else {
            return false;
        };
        if let Some(place) = self.places.get_mut(index) {
            place.is_used = true;
        }
        match self.bytes(index) {
            Some(bytes) if bytes.len() == copy.len() => {
                copy.copy_from_slice(bytes);
                true
            }
            _ => false,
        }
    }

    /// Returns whether a block is there.
    pub(crate) fn has(&self, block: u64) -> bool {
        self.found.contains_key(&block)
    }

    /// Keeps a copy of a block, which is on the disk like this.
    pub(crate) fn put(&mut self, block: u64, bytes: &[u8]) {
        let known = self.found.get(&block).copied();
        let Some(index) = known.or_else(|| self.make_room()) else {
            return;
        };
        let Some(copy) = self.bytes(index) else {
            return;
        };
        if copy.len() != bytes.len() {
            return;
        }
        copy.copy_from_slice(bytes);
        if let Some(place) = self.places.get_mut(index) {
            place.block = Some(block);
            self.found.insert(block, index);
        }
    }

    /// Forgets everything.
    pub(crate) fn clear(&mut self) {
        self.places.fill(Place::default());
        self.found.clear();
    }

    /// Empties a place. Returns `None` if there are none at all.
    fn make_room(&mut self) -> Option<usize> {
        // After one round, no place is marked as used any more. So the second one ends it.
        for _ in 0..=self.places.len() {
            let index = self.hand;
            let next = index.saturating_add(1);
            self.hand = if next < self.places.len() { next } else { 0 };
            let place = self.places.get_mut(index)?;
            if place.is_used {
                place.is_used = false;
                continue;
            }
            if let Some(old) = place.block.take() {
                self.found.remove(&old);
            }
            return Some(index);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::*;

    /// Returns a block full of this byte.
    fn full(byte: u8) -> [u8; BLOCK] {
        [byte; BLOCK]
    }

    #[test]
    fn what_is_used_stays() {
        let mut cache = Cache::new(3);
        for block in 1..=3 {
            cache.put(block, &full(1));
        }
        assert!(cache.get(1, &mut full(0)));
        cache.put(4, &full(4));
        cache.put(5, &full(5));
        assert!(cache.has(1) && !cache.has(2) && !cache.has(3));
        cache.clear();
        assert!(!cache.get(1, &mut full(0)) && !cache.has(5));
    }

    #[test]
    fn without_room_it_keeps_nothing() {
        let mut cache = Cache::new(0);
        cache.put(1, &full(1));
        assert!(!cache.has(1));
    }

    proptest! {
        /// Whatever it returns is what came last. It has never more blocks than places.
        #[test]
        fn it_returns_what_was_put(
            steps in prop::collection::vec((0..3, 0..9_u64, any::<u8>()), 1..100),
        ) {
            let mut cache = Cache::new(4);
            let mut disk = BTreeMap::new();
            for (step, block, byte) in steps {
                let mut copy = full(0);
                if step == 0 {
                    cache.put(block, &full(byte));
                    disk.insert(block, full(byte));
                    prop_assert!(cache.has(block));
                } else if cache.get(block, &mut copy) {
                    prop_assert_eq!(Some(&copy), disk.get(&block));
                }
                prop_assert!(cache.found.len() <= 4);
            }
        }
    }
}
