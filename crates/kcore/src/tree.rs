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

#[cfg(test)]
mod tests {
    //! Each test starts from every tree of up to 4 slots, does one operation in
    //! every place, and compares all links with the expected ones. One test does the
    //! same with 5 and 6 slots. So a tree of this size stays one after any number of
    //! operations, and every slot ends up in the right place.
    //!
    //! **Not covered:** larger trees. The tests against the reference model have
    //! some.

    extern crate std;

    use std::collections::BTreeSet;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::addr::PhysAddr;
    use crate::mem::testing::with_window;

    /// The children of each slot, in order, or `None` for a slot outside the tree.
    /// Slot 0 is the root.
    type Tree = Vec<Option<Vec<usize>>>;

    const LINKS: [Link; 4] = [Link::Prev, Link::Next, Link::FirstChild, Link::LastChild];

    fn slot(index: usize) -> SlotAddr {
        SlotAddr::in_container(PhysAddr::new(0x1000), index as u64)
    }

    /// Returns every tree that the root and any of the other slots can form. Starts
    /// with the root alone, and puts each slot that is left into every place.
    fn every_tree(slots: usize) -> Vec<Tree> {
        let mut root = vec![None; slots];
        root[0] = Some(vec![]);
        let mut trees = vec![root];
        let mut seen = BTreeSet::new();
        let mut index = 0;
        while index < trees.len() {
            let tree = trees[index].clone();
            for new in outside(&tree) {
                for parent in inside(&tree) {
                    for place in 0..=children(&tree, parent).len() {
                        let larger = with(&tree, parent, place, new);
                        if seen.insert(larger.clone()) {
                            trees.push(larger);
                        }
                    }
                }
            }
            index += 1;
        }
        trees
    }

    fn inside(tree: &Tree) -> Vec<usize> {
        let slots = 0..tree.len();
        slots.filter(|index| tree[*index].is_some()).collect()
    }

    fn outside(tree: &Tree) -> Vec<usize> {
        let slots = 0..tree.len();
        slots.filter(|index| tree[*index].is_none()).collect()
    }

    fn children(tree: &Tree, slot: usize) -> &[usize] {
        tree[slot].as_ref().unwrap()
    }

    /// Returns the tree with `new` as a child of `parent`.
    fn with(tree: &Tree, parent: usize, place: usize, new: usize) -> Tree {
        let mut tree = tree.clone();
        tree[parent].as_mut().unwrap().insert(place, new);
        tree[new] = Some(vec![]);
        tree
    }

    /// Returns the parent of a slot, and its place among the children.
    fn place_of(tree: &Tree, slot: usize) -> (usize, usize) {
        let place = |parent: &usize| children(tree, *parent).iter().position(|it| *it == slot);
        let parent = inside(tree).into_iter().find(|it| place(it).is_some());
        let parent = parent.unwrap();
        (parent, place(&parent).unwrap())
    }

    /// Returns the links of every slot, in the order of [`LINKS`].
    fn links(tree: &Tree) -> Vec<[Option<SlotAddr>; 4]> {
        let mut links = vec![[None; 4]; tree.len()];
        for parent in inside(tree) {
            let children = children(tree, parent);
            links[parent][2] = children.first().copied().map(slot);
            links[parent][3] = children.last().copied().map(slot);
            for (place, child) in children.iter().enumerate() {
                let prev = if place == 0 {
                    parent
                } else {
                    children[place - 1]
                };
                let next = children.get(place + 1).copied().unwrap_or(parent);
                links[*child][0] = Some(slot(prev));
                links[*child][1] = Some(slot(next));
            }
        }
        links
    }

    /// Does one operation on the tree `before`, clears the links of the slot `gone`
    /// as the callers do, and compares all links with those of `after`.
    fn check(before: &Tree, after: &Tree, gone: Option<usize>, change: impl FnOnce(&mut Window)) {
        with_window(0x1000, 1, |mut mem| {
            for (index, links) in links(before).into_iter().enumerate() {
                for (link, to) in LINKS.into_iter().zip(links) {
                    store_link(&mut mem, slot(index), link, to);
                }
            }
            change(&mut mem);
            if let Some(gone) = gone {
                for link in LINKS {
                    store_link(&mut mem, slot(gone), link, None);
                }
            }
            for (index, links) in links(after).into_iter().enumerate() {
                let found = LINKS.map(|link| load_link(&mem, slot(index), link));
                assert_eq!(found, links, "slot {index}, {before:?} to {after:?}");
            }
        });
    }

    fn check_insert(slots: usize) {
        for tree in every_tree(slots) {
            for new in outside(&tree) {
                for near in inside(&tree) {
                    let after = with(&tree, near, 0, new);
                    check(&tree, &after, None, |mem| {
                        insert(mem, slot(near), None, slot(new));
                    });
                    if near == 0 {
                        // The root has no siblings.
                        continue;
                    }
                    let (parent, place) = place_of(&tree, near);
                    let after = with(&tree, parent, place + 1, new);
                    // `insert` uses the parent only after a last child. In other
                    // places, it must not matter which one it gets.
                    let is_last = place + 1 == children(&tree, parent).len();
                    let given = if is_last { parent } else { 0 };
                    check(&tree, &after, None, |mem| {
                        insert(mem, slot(given), Some(slot(near)), slot(new));
                    });
                }
            }
        }
    }

    fn check_remove(slots: usize) {
        for tree in every_tree(slots) {
            for old in inside(&tree).into_iter().skip(1) {
                let (parent, place) = place_of(&tree, old);
                let mut after = tree.clone();
                let orphans = after[old].take().unwrap();
                let siblings = after[parent].as_mut().unwrap();
                siblings.splice(place..=place, orphans);
                check(&tree, &after, Some(old), |mem| remove(mem, slot(old)));
            }
        }
    }

    fn check_replace(slots: usize) {
        for tree in every_tree(slots) {
            for old in inside(&tree).into_iter().skip(1) {
                let (parent, place) = place_of(&tree, old);
                for new in outside(&tree) {
                    let mut after = tree.clone();
                    after[parent].as_mut().unwrap()[place] = new;
                    after[new] = after[old].take();
                    check(&tree, &after, Some(old), |mem| {
                        replace(mem, slot(old), slot(new));
                    });
                }
            }
        }
    }

    /// The other tests would prove little if trees were missing. With `n` slots
    /// below the root there are n! times the Catalan number C(n) trees, for each
    /// choice of these slots.
    #[test]
    fn no_tree_is_missing() {
        // 1 + 3 * 1 + 3 * 2 * 2 + 1 * 6 * 5.
        assert_eq!(every_tree(4).len(), 46);
        if !cfg!(miri) {
            assert_eq!(every_tree(5).len(), 485);
            assert_eq!(every_tree(6).len(), 7066);
        }
    }

    #[test]
    fn insert_puts_a_slot_into_any_place() {
        check_insert(4);
    }

    #[test]
    fn remove_hands_the_children_to_the_parent() {
        check_remove(4);
    }

    #[test]
    fn replace_keeps_the_place_of_the_old_slot() {
        check_replace(4);
    }

    #[test]
    #[cfg_attr(miri, ignore = "makes 65,000 windows, and Miri is slow")]
    fn larger_trees_stay_whole_too() {
        for slots in [5, 6] {
            check_insert(slots);
            check_remove(slots);
            check_replace(slots);
        }
    }
}
