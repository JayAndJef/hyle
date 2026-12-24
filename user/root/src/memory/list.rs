//! A list with a fixed amount of space.

/// Up to `N` items in a row. Every operation takes at most `N` steps.
#[derive(Clone, Copy, Debug)]
pub(crate) struct List<T, const N: usize> {
    /// The items, and then values without a meaning.
    items: [T; N],
    /// How many items there are.
    length: usize,
}

impl<T: Copy, const N: usize> List<T, N> {
    /// Makes an empty list. The unused space holds copies of `filler`.
    pub(crate) const fn new(filler: T) -> Self {
        Self {
            items: [filler; N],
            length: 0,
        }
    }

    /// Returns all items.
    pub(crate) fn as_slice(&self) -> &[T] {
        self.items.get(..self.length).unwrap_or_default()
    }

    /// Returns all items, to change them.
    pub(crate) fn as_mut_slice(&mut self) -> &mut [T] {
        self.items.get_mut(..self.length).unwrap_or_default()
    }

    /// Returns whether there is no space for another item.
    pub(crate) fn is_full(&self) -> bool {
        self.length >= N
    }

    /// Removes all items.
    pub(crate) fn clear(&mut self) {
        self.length = 0;
    }

    /// Puts an item in front of the one with this index, or at the end. Returns `None`
    /// without doing anything if the list is full or shorter.
    pub(crate) fn insert(&mut self, index: usize, item: T) -> Option<()> {
        let length = self.length.checked_add(1)?;
        let moved = self.items.get_mut(index..length)?;
        moved.rotate_right(1);
        *moved.first_mut()? = item;
        self.length = length;
        Some(())
    }

    /// Takes out the item with this index, if there is one.
    pub(crate) fn remove(&mut self, index: usize) -> Option<T> {
        let moved = self.items.get_mut(index..self.length)?;
        let item = *moved.first()?;
        moved.rotate_left(1);
        self.length = self.length.saturating_sub(1);
        Some(item)
    }
}
