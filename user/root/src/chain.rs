//! Lists that run through the notes themselves.
//!
//! An item has two [`Links`], and whoever has the list keeps a [`Chain`] with its two ends.
//! So an item is added or taken out in a few steps, however long the list is, and no list
//! needs space of its own.
//!
//! The items are named by numbers. What a number means says a [`Linked`]: a view of the notes
//! that finds the links of an item. The ends of a list often lie in the same notes as its
//! items. So a caller takes a copy of the [`Chain`], changes the list, and puts it back.

use crate::frames::Link;

/// The neighbours of an item in its list. An item that is in no list has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Links {
    /// The one before it.
    previous: Link,
    /// The one after it.
    next: Link,
}

impl Links {
    /// For an item that is in no list.
    pub(crate) const NONE: Self = Self {
        previous: Link::NONE,
        next: Link::NONE,
    };

    /// Returns the item after this one.
    pub(crate) fn next(self) -> Option<u32> {
        self.next.get()
    }
}

/// Notes in which items have links.
pub(crate) trait Linked {
    /// Returns the links of an item, or `None` if there is no such item.
    fn links(&mut self, item: u32) -> Option<&mut Links>;
}

/// The two ends of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chain {
    /// The first item.
    first: Link,
    /// The last item.
    last: Link,
}

impl Chain {
    /// The list without items.
    pub(crate) const EMPTY: Self = Self {
        first: Link::NONE,
        last: Link::NONE,
    };

    /// Returns the first item.
    pub(crate) fn first(self) -> Option<u32> {
        self.first.get()
    }

    /// Returns whether it has no items.
    pub(crate) fn is_empty(self) -> bool {
        self.first().is_none()
    }

    /// Adds an item at the end. It is in no list that uses the same links.
    pub(crate) fn push(&mut self, items: &mut impl Linked, item: u32) {
        let last = self.last;
        let Some(links) = items.links(item) else {
            debug_assert!(false, "there is no item {item}");
            return;
        };
        *links = Links {
            previous: last,
            next: Link::NONE,
        };
        self.last = Link::to(item);
        match last.get().and_then(|last| items.links(last)) {
            Some(links) => links.next = Link::to(item),
            None => self.first = Link::to(item),
        }
    }

    /// Adds an item before all others. It is in no list that uses the same links.
    pub(crate) fn push_front(&mut self, items: &mut impl Linked, item: u32) {
        let first = self.first;
        let Some(links) = items.links(item) else {
            debug_assert!(false, "there is no item {item}");
            return;
        };
        *links = Links {
            previous: Link::NONE,
            next: first,
        };
        self.first = Link::to(item);
        match first.get().and_then(|first| items.links(first)) {
            Some(links) => links.previous = Link::to(item),
            None => self.last = Link::to(item),
        }
    }

    /// Takes out an item of this list.
    pub(crate) fn remove(&mut self, items: &mut impl Linked, item: u32) {
        let Some(links) = items.links(item) else {
            debug_assert!(false, "there is no item {item}");
            return;
        };
        let Links { previous, next } = core::mem::replace(links, Links::NONE);
        match previous.get().and_then(|previous| items.links(previous)) {
            Some(links) => links.next = next,
            None => self.first = next,
        }
        match next.get().and_then(|next| items.links(next)) {
            Some(links) => links.previous = previous,
            None => self.last = previous,
        }
    }

    /// Takes out the first item and returns it.
    pub(crate) fn pop(&mut self, items: &mut impl Linked) -> Option<u32> {
        let first = self.first()?;
        self.remove(items, first);
        Some(first)
    }

    /// Returns all items for a test. `links_of` finds the links of an item.
    ///
    /// # Panics
    /// If the links do not fit each other.
    #[cfg(any(test, feature = "fake"))]
    pub(crate) fn items(self, links_of: impl Fn(u32) -> Option<Links>) -> std::vec::Vec<u32> {
        let mut found = std::vec::Vec::new();
        let (mut link, mut previous) = (self.first, Link::NONE);
        while let Some(item) = link.get() {
            let links = links_of(item).unwrap_or(Links::NONE);
            assert_eq!(links.previous, previous, "the link back of item {item}");
            assert!(!found.contains(&item), "a list has no end");
            found.push(item);
            (link, previous) = (links.next, link);
        }
        assert_eq!(self.last, previous, "the end of a list");
        found
    }
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;

    impl Linked for Vec<Links> {
        fn links(&mut self, item: u32) -> Option<&mut Links> {
            self.get_mut(usize::try_from(item).unwrap())
        }
    }

    #[test]
    fn items_can_join_at_both_ends() {
        // Each bit says at which end the next item joins.
        for ends in 0..1_u32 << 4 {
            let mut items = vec![Links::NONE; 4];
            let mut chain = Chain::EMPTY;
            let mut expected = Vec::new();
            for item in 0..4 {
                if ends >> item & 1 == 0 {
                    chain.push(&mut items, item);
                    expected.push(item);
                } else {
                    chain.push_front(&mut items, item);
                    expected.insert(0, item);
                }
                let links_of = |item| items.get(usize::try_from(item).unwrap()).copied();
                assert_eq!(chain.items(links_of), expected);
            }
        }
    }

    #[test]
    fn items_can_leave_in_every_order() {
        // Each number says which of the items that are left goes next.
        for order in (0..4).flat_map(|a| (0..3).flat_map(move |b| (0..2).map(move |c| [a, b, c]))) {
            let mut items = vec![Links::NONE; 6];
            let mut chain = Chain::EMPTY;
            let mut left = vec![4, 0, 5, 2];
            for &item in &left {
                chain.push(&mut items, item);
            }
            for index in order {
                let links_of = |item| items.get(usize::try_from(item).unwrap()).copied();
                assert_eq!(chain.items(links_of), left);
                chain.remove(&mut items, left.remove(index));
            }
            chain.push(&mut items, 1);
            left.push(1);
            for expected in left {
                assert_eq!(chain.pop(&mut items), Some(expected));
            }
            assert_eq!((chain, chain.pop(&mut items)), (Chain::EMPTY, None));
            assert!(items.iter().all(|links| *links == Links::NONE));
        }
    }
}
