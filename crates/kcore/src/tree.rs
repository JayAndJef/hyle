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
