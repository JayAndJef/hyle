//! The derivation tree: inserting, removing and moving slots.
//!
//! `docs/design/capabilities.md` explains the links. A slot has its parent as
//! `prev` if it is a first child and as `next` if it is a last child. These
//! functions keep rule 8 of the invariants (links agree). They read each link
//! when they need it and write single links, because the slots to change are
//! often the same one: an only child has its parent on both sides.

use crate::mem::Window;
use crate::slot::{Link, SlotAddr, load_link, store_link};

/// Returns the slot that `link` of `slot` points to. Stops the kernel if there is
/// none: every slot in the tree except the root has something on both sides.
fn neighbour(mem: &Window, slot: SlotAddr, link: Link) -> SlotAddr {
    let found = load_link(mem, slot, link);
    assert!(found.is_some(), "{slot:?} is not in the derivation tree");
    found.unwrap_or(slot)
}

/// Returns the first child of a slot.
pub(crate) fn first_child(mem: &Window, slot: SlotAddr) -> Option<SlotAddr> {
    load_link(mem, slot, Link::FirstChild)
}

/// Returns the next child of the same parent. The root and an empty slot have
/// none.
pub(crate) fn next_sibling(mem: &Window, slot: SlotAddr) -> Option<SlotAddr> {
    let next = load_link(mem, slot, Link::Next)?;
    if load_link(mem, next, Link::LastChild) == Some(slot) {
        // `next` is the parent.
        None
    } else {
        Some(next)
    }
}

/// Makes `slot` a child of `parent`, directly after its child `after`, or before
/// all other children if `after` is `None`. `slot` must not be in the tree yet.
pub(crate) fn insert(mem: &mut Window, parent: SlotAddr, after: Option<SlotAddr>, slot: SlotAddr) {
    let before = match after {
        Some(sibling) => next_sibling(mem, sibling),
        None => first_child(mem, parent),
    };
    match after {
        Some(sibling) => {
            store_link(mem, slot, Link::Prev, Some(sibling));
            store_link(mem, sibling, Link::Next, Some(slot));
        }
        None => {
            store_link(mem, slot, Link::Prev, Some(parent));
            store_link(mem, parent, Link::FirstChild, Some(slot));
        }
    }
    match before {
        Some(sibling) => {
            store_link(mem, slot, Link::Next, Some(sibling));
            store_link(mem, sibling, Link::Prev, Some(slot));
        }
        None => {
            store_link(mem, slot, Link::Next, Some(parent));
            store_link(mem, parent, Link::LastChild, Some(slot));
        }
    }
}

/// Makes `slot` the last child of `parent`. `slot` must not be in the tree yet.
pub(crate) fn insert_last(mem: &mut Window, parent: SlotAddr, slot: SlotAddr) {
    let last = load_link(mem, parent, Link::LastChild);
    insert(mem, parent, last, slot);
}

/// Takes `slot` out of the tree. Its children become children of its parent, in
/// the place where it was. Its own links keep their old values, so the caller
/// must clear the slot.
pub(crate) fn remove(mem: &mut Window, slot: SlotAddr) {
    let prev = neighbour(mem, slot, Link::Prev);
    let next = neighbour(mem, slot, Link::Next);
    let is_first = load_link(mem, prev, Link::FirstChild) == Some(slot);
    let is_last = load_link(mem, next, Link::LastChild) == Some(slot);
    let first_child = load_link(mem, slot, Link::FirstChild);
    let last_child = load_link(mem, slot, Link::LastChild);

    // What `prev` and `next` get instead of `slot`: the ends of its list of
    // children, or each other if it has none. If both are the parent, it loses
    // its only child and gets nothing.
    let after_prev = match first_child {
        Some(child) => Some(child),
        None if is_first && is_last => None,
        None => Some(next),
    };
    let before_next = match last_child {
        Some(child) => Some(child),
        None if is_first && is_last => None,
        None => Some(prev),
    };
    if is_first {
        store_link(mem, prev, Link::FirstChild, after_prev);
    } else {
        store_link(mem, prev, Link::Next, after_prev);
    }
    if is_last {
        store_link(mem, next, Link::LastChild, before_next);
    } else {
        store_link(mem, next, Link::Prev, before_next);
    }
    if let Some(child) = first_child {
        store_link(mem, child, Link::Prev, Some(prev));
    }
    if let Some(child) = last_child {
        store_link(mem, child, Link::Next, Some(next));
    }
}

/// Puts `new` into the place of `old`, with the same parent, siblings and
/// children. `new` must not be in the tree yet. The links of `old` keep their old
/// values, so the caller must clear it.
pub(crate) fn replace(mem: &mut Window, old: SlotAddr, new: SlotAddr) {
    let prev = neighbour(mem, old, Link::Prev);
    let next = neighbour(mem, old, Link::Next);
    let is_first = load_link(mem, prev, Link::FirstChild) == Some(old);
    let is_last = load_link(mem, next, Link::LastChild) == Some(old);
    let first_child = load_link(mem, old, Link::FirstChild);
    let last_child = load_link(mem, old, Link::LastChild);

    store_link(mem, new, Link::Prev, Some(prev));
    store_link(mem, new, Link::Next, Some(next));
    store_link(mem, new, Link::FirstChild, first_child);
    store_link(mem, new, Link::LastChild, last_child);
    if is_first {
        store_link(mem, prev, Link::FirstChild, Some(new));
    } else {
        store_link(mem, prev, Link::Next, Some(new));
    }
    if is_last {
        store_link(mem, next, Link::LastChild, Some(new));
    } else {
        store_link(mem, next, Link::Prev, Some(new));
    }
    if let Some(child) = first_child {
        store_link(mem, child, Link::Prev, Some(new));
    }
    if let Some(child) = last_child {
        store_link(mem, child, Link::Next, Some(new));
    }
}

#[cfg(kani)]
mod proofs {
    //! Each proof starts from any tree of [`SLOTS`] slots, some of which may be
    //! outside it, does one operation, and shows that the result is a tree again.
    //! So every tree of this size stays one after any number of operations.
    //!
    //! `Shape::is_tree` holds for exactly the 46 trees that 4 slots can form,
    //! counted by a separate program.
    //!
    //! **Not proved:** that each slot ends up in the right place, and anything
    //! about larger trees. The tests against the reference model cover both.

    use super::*;
    use crate::addr::PhysAddr;
    use crate::mem::proving::{Ram, window};

    /// How many slots there are, with the root as slot 0.
    const SLOTS: usize = 4;

    /// Stands for "no link" in a [`Shape`].
    const NONE: usize = SLOTS;

    /// Where the slots are.
    const START: PhysAddr = PhysAddr::new(0x1000);

    /// The links of all slots, as slot numbers. Reading RAM is slow in a proof,
    /// so the comparisons work on this copy.
    struct Shape {
        prev: [usize; SLOTS],
        next: [usize; SLOTS],
        first_child: [usize; SLOTS],
        last_child: [usize; SLOTS],
    }

    /// Returns slot number `index`.
    fn slot(index: usize) -> SlotAddr {
        SlotAddr::in_container(START, index as u64)
    }

    /// Returns the slot with a number from a [`Shape`].
    fn to_link(index: usize) -> Option<SlotAddr> {
        if index == NONE {
            None
        } else {
            Some(slot(index))
        }
    }

    /// Undoes [`to_link`].
    fn from_link(link: Option<SlotAddr>) -> usize {
        match link {
            Some(slot) => {
                let index = (slot.address().raw() - START.raw()) / SlotAddr::SIZE;
                assert!(index < SLOTS as u64);
                index as usize
            }
            None => NONE,
        }
    }

    /// Returns any of the slots.
    fn any_index() -> usize {
        let index = kani::any();
        // TRUST: the bound of these proofs.
        kani::assume(index < SLOTS);
        index
    }

    impl Shape {
        /// Reads the links of all slots.
        fn load(mem: &Window) -> Self {
            let mut shape = Self {
                prev: [NONE; SLOTS],
                next: [NONE; SLOTS],
                first_child: [NONE; SLOTS],
                last_child: [NONE; SLOTS],
            };
            for index in 0..SLOTS {
                let at = slot(index);
                shape.prev[index] = from_link(load_link(mem, at, Link::Prev));
                shape.next[index] = from_link(load_link(mem, at, Link::Next));
                shape.first_child[index] = from_link(load_link(mem, at, Link::FirstChild));
                shape.last_child[index] = from_link(load_link(mem, at, Link::LastChild));
            }
            shape
        }

        /// Writes the links of all slots.
        fn store(&self, mem: &mut Window) {
            for index in 0..SLOTS {
                let at = slot(index);
                store_link(mem, at, Link::Prev, to_link(self.prev[index]));
                store_link(mem, at, Link::Next, to_link(self.next[index]));
                store_link(mem, at, Link::FirstChild, to_link(self.first_child[index]));
                store_link(mem, at, Link::LastChild, to_link(self.last_child[index]));
            }
        }

        /// Reports whether a slot is in the tree.
        fn holds(&self, index: usize) -> bool {
            index == 0 || self.prev[index] != NONE
        }

        /// Reports whether every link is answered by exactly one link back.
        fn agrees(&self) -> bool {
            // The root has nothing on either side.
            let mut agrees = self.prev[0] == NONE && self.next[0] == NONE;
            for this in 0..SLOTS {
                let prev = self.prev[this];
                let next = self.next[this];
                let first = self.first_child[this];
                let last = self.last_child[this];
                agrees &= (prev == NONE) == (next == NONE);
                agrees &= (first == NONE) == (last == NONE);
                // A slot outside the tree has no link at all.
                agrees &= self.holds(this) || first == NONE;
                if prev != NONE {
                    agrees &= (self.first_child[prev] == this) != (self.next[prev] == this);
                }
                if next != NONE {
                    agrees &= (self.last_child[next] == this) != (self.prev[next] == this);
                }
                if first != NONE {
                    agrees &= self.prev[first] == this;
                }
                if last != NONE {
                    agrees &= self.next[last] == this;
                }
            }
            agrees
        }

        /// Returns the parent of a slot in the tree, found by following `side`
        /// to the end of the row of siblings. `ends` has the slot at that end for
        /// every parent. Returns `NONE` if the row has no end.
        fn parent(side: &[usize; SLOTS], ends: &[usize; SLOTS], slot: usize) -> usize {
            let mut at = slot;
            let mut parent = NONE;
            // A row has at most 3 slots, because the root is in none.
            for _ in 1..SLOTS {
                if parent == NONE {
                    let next = side[at];
                    if ends[next] == at {
                        parent = next;
                    }
                    at = next;
                }
            }
            parent
        }

        /// Reports whether the links agree and form one tree: each slot finds the
        /// same parent in both directions, and going from parent to parent leads
        /// to the root.
        fn is_tree(&self) -> bool {
            if !self.agrees() {
                return false;
            }
            let mut parents = [0; SLOTS];
            for slot in 1..SLOTS {
                if self.holds(slot) {
                    let parent = Self::parent(&self.next, &self.last_child, slot);
                    let same = Self::parent(&self.prev, &self.first_child, slot);
                    if parent == NONE || parent != same {
                        return false;
                    }
                    parents[slot] = parent;
                }
            }
            let mut is_tree = true;
            for slot in 1..SLOTS {
                let mut at = slot;
                for _ in 1..SLOTS {
                    at = parents[at];
                }
                is_tree &= at == 0;
            }
            is_tree
        }

        /// Returns any tree.
        fn any() -> Self {
            let shape = Self {
                prev: kani::any(),
                next: kani::any(),
                first_child: kani::any(),
                last_child: kani::any(),
            };
            for index in 0..SLOTS {
                // TRUST: the bound of these proofs.
                kani::assume(
                    shape.prev[index] <= NONE
                        && shape.next[index] <= NONE
                        && shape.first_child[index] <= NONE
                        && shape.last_child[index] <= NONE,
                );
            }
            // TRUST: the starting point of the proof by induction.
            kani::assume(shape.is_tree());
            shape
        }
    }

    /// Clears the links of a slot, as clearing the slot does.
    fn unlink(mem: &mut Window, slot: SlotAddr) {
        store_link(mem, slot, Link::Prev, None);
        store_link(mem, slot, Link::Next, None);
        store_link(mem, slot, Link::FirstChild, None);
        store_link(mem, slot, Link::LastChild, None);
    }

    #[kani::proof]
    #[kani::solver(kissat)]
    #[kani::unwind(5)]
    fn insert_keeps_the_tree_whole() {
        let mut ram = Ram([0; 32]);
        let mut mem = window(&mut ram, START);
        let before = Shape::any();
        before.store(&mut mem);
        let new = any_index();
        let near = any_index();
        // TRUST: what `insert` asks of its caller.
        kani::assume(!before.holds(new) && before.holds(near));
        if kani::any() {
            insert(&mut mem, slot(near), None, slot(new));
        } else {
            // TRUST: the root has no siblings.
            kani::assume(near != 0);
            // `insert` uses the parent only after a last child.
            let next = before.next[near];
            let parent = if before.last_child[next] == near {
                next
            } else {
                0
            };
            insert(&mut mem, slot(parent), Some(slot(near)), slot(new));
        }
        let after = Shape::load(&mem);
        assert!(after.is_tree());
        assert!(after.holds(new));
    }

    #[kani::proof]
    #[kani::solver(kissat)]
    #[kani::unwind(5)]
    fn remove_keeps_the_tree_whole() {
        let mut ram = Ram([0; 32]);
        let mut mem = window(&mut ram, START);
        let before = Shape::any();
        before.store(&mut mem);
        let old = any_index();
        // TRUST: what `remove` asks of its caller.
        kani::assume(old != 0 && before.holds(old));
        remove(&mut mem, slot(old));
        unlink(&mut mem, slot(old));
        assert!(Shape::load(&mem).is_tree());
    }

    #[kani::proof]
    #[kani::solver(kissat)]
    #[kani::unwind(5)]
    fn replace_keeps_the_tree_whole() {
        let mut ram = Ram([0; 32]);
        let mut mem = window(&mut ram, START);
        let before = Shape::any();
        before.store(&mut mem);
        let old = any_index();
        let new = any_index();
        // TRUST: what `replace` asks of its caller.
        kani::assume(old != 0 && before.holds(old) && !before.holds(new));
        replace(&mut mem, slot(old), slot(new));
        unlink(&mut mem, slot(old));
        let after = Shape::load(&mem);
        assert!(after.is_tree());
        assert!(after.holds(new));
    }
}
