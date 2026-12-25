//! The keys that nobody has asked for.

use protocol::keyboard::{Key, MAX_KEYS};

/// Up to [`MAX_KEYS`] keys, in the order in which they were pressed.
#[derive(Debug)]
pub(crate) struct Queue {
    /// The keys. The one that was pressed first is at `first`, and the others follow, at the end
    /// from the start again.
    keys: [Option<Key>; MAX_KEYS],
    /// Where the next key to hand out is.
    first: usize,
    /// How many there are.
    count: usize,
}

impl Queue {
    /// Has none.
    pub(crate) const fn new() -> Self {
        Self {
            keys: [None; MAX_KEYS],
            first: 0,
            count: 0,
        }
    }

    /// Adds a key. Returns `false` if there is no room, and the key is lost.
    pub(crate) fn add(&mut self, key: Key) -> bool {
        if self.count == MAX_KEYS {
            return false;
        }
        let place = self.keys.get_mut((self.first + self.count) % MAX_KEYS);
        let Some(place) = place else {
            return false;
        };
        *place = Some(key);
        self.count += 1;
        true
    }

    /// Takes out the key that was pressed first.
    pub(crate) fn take(&mut self) -> Option<Key> {
        let key = self.keys.get_mut(self.first)?.take()?;
        self.first = (self.first + 1) % MAX_KEYS;
        self.count -= 1;
        Some(key)
    }
}
