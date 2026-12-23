//! How objects die, and how the kernel empties dying containers.
//!
//! A container whose last capability is deleted still has slots to empty, and
//! there can be billions. So its header takes the place of that capability in
//! the derivation tree and joins a list, and each later step empties one slot. A
//! container that dies on the way gets its own place, so there is no recursion.

use crate::addr::PhysAddr;
use crate::cap::{Cap, Container};
use crate::mem::Window;
use crate::slot::{
    Link, SlotAddr, clear_slot, load_cap, load_link, store_cap, store_link, store_position,
};
use crate::tree;

/// The two ends of the list of dying containers. The headers hold the links
/// between them (rule 14 of the invariants).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DyingList {
    /// The one that has been dying the longest.
    oldest: Option<SlotAddr>,
    /// The one that joined last.
    newest: Option<SlotAddr>,
}

impl DyingList {
    /// A list without containers.
    pub(crate) const EMPTY: Self = Self {
        oldest: None,
        newest: None,
    };

    /// Returns the header of the container that has been dying the longest.
    pub(crate) const fn oldest(&self) -> Option<SlotAddr> {
        self.oldest
    }

    /// Takes a header out of the list.
    fn remove(&mut self, mem: &mut Window, header: SlotAddr) {
        let older = load_link(mem, header, Link::Older);
        let newer = load_link(mem, header, Link::Newer);
        match older {
            Some(other) => store_link(mem, other, Link::Newer, newer),
            None => self.oldest = newer,
        }
        match newer {
            Some(other) => store_link(mem, other, Link::Older, older),
            None => self.newest = older,
        }
    }
}

/// What the kernel remembers about containers outside their own RAM, and must
/// change when one dies.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Watched {
    /// The containers that are being emptied.
    pub dying: DyingList,
    /// The Thread that runs, or `None` if there is none or it has died.
    pub current: Option<PhysAddr>,
}

impl Watched {
    /// No container is dying and no Thread runs.
    pub(crate) const NONE: Self = Self {
        dying: DyingList::EMPTY,
        current: None,
    };
}

/// Empties `slot`, as [`Core::delete`](crate::ops::Core::delete) describes. Takes
/// a fixed number of steps, whatever dies.
pub(crate) fn delete(mem: &mut Window, watched: &mut Watched, slot: SlotAddr) {
    let cap = load_cap(mem, slot);
    if cap == Cap::Empty {
        return;
    }
    assert!(
        !matches!(cap, Cap::Root | Cap::Dying { .. }),
        "{slot:?} holds no capability that can be deleted"
    );
    let is_last = is_last_for_object(mem, slot, cap);
    if let Some((object, container)) = cap.container()
        && is_last
    {
        start_dying(mem, watched, slot, object, container);
        clear_slot(mem, slot);
        return;
    }
    tree::remove(mem, slot);
    clear_slot(mem, slot);
    if is_last {
        finish_object(mem, cap);
    }
}

/// Reports whether no other capability names the object of `cap`, which is in
/// `slot`. Rules 10 and 11 of the invariants keep all capabilities for one object
/// next to each other, so its neighbours in the tree are enough.
fn is_last_for_object(mem: &Window, slot: SlotAddr, cap: Cap) -> bool {
    !names_object_of(mem, load_link(mem, slot, Link::Prev), cap)
        && !names_object_of(mem, load_link(mem, slot, Link::Next), cap)
        && !names_object_of(mem, load_link(mem, slot, Link::FirstChild), cap)
}

/// Reports whether `slot` exists and names the same object as `cap`.
fn names_object_of(mem: &Window, slot: Option<SlotAddr>, cap: Cap) -> bool {
    match slot {
        Some(slot) => load_cap(mem, slot).same_object(cap),
        None => false,
    }
}

/// Marks the RAM of an object without slots as dead, after its last capability
/// is gone. The RAM of an Untyped can still hold live objects, and device memory
/// is never touched, so those stay as they are.
fn finish_object(mem: &mut Window, cap: Cap) {
    if matches!(cap, Cap::Untyped { .. } | Cap::Page { device: true, .. }) {
        return;
    }
    // **Not done:** the CPU can still be using this table, so marking its RAM
    // would damage a running address space. M3 must stop that use first.
    if matches!(cap, Cap::PageTable { .. }) {
        return;
    }
    if let Some((start, size)) = cap.object() {
        mem.retire(start, size.bytes());
    }
}

/// Lets the header of the container at `object` take the place of `slot`, which
/// holds the last capability for it, and adds the container to the end of the
/// list. The caller clears `slot`.
///
/// If the container is the current Thread, the kernel forgets it here. Its
/// address could name another object later.
fn start_dying(
    mem: &mut Window,
    watched: &mut Watched,
    slot: SlotAddr,
    object: PhysAddr,
    container: Container,
) {
    let header = SlotAddr::in_container(object, 0);
    assert!(
        mem.is_zero(header.address(), SlotAddr::SIZE),
        "the header of the live container at {object:?} is not zero"
    );
    // No other container starts at the address of a live Thread (rule 1).
    if watched.current == Some(object) {
        watched.current = None;
    }
    let dying = &mut watched.dying;
    let older = dying.newest;
    let cap = Cap::Dying {
        container,
        position: 1,
        older,
        newer: None,
    };
    store_cap(mem, header, cap);
    tree::replace(mem, slot, header);
    match older {
        Some(other) => store_link(mem, other, Link::Newer, Some(header)),
        None => dying.oldest = Some(header),
    }
    dying.newest = Some(header);
}

/// Empties the next slot of the dying container with this header. If it was the
/// last slot, finishes the container and returns `true`. Its slots, and
/// everything that was in them, must then not be used any more.
pub(crate) fn empty_next_slot(mem: &mut Window, watched: &mut Watched, header: SlotAddr) -> bool {
    let cap = load_cap(mem, header);
    assert!(
        matches!(cap, Cap::Dying { .. }),
        "{header:?} is not the header of a dying container"
    );
    let Cap::Dying {
        container,
        position,
        ..
    } = cap
    else {
        return false;
    };
    // Deleting the capability can change the links in this very header. So the
    // new position is stored before that, and the header is never written back as
    // a whole.
    store_position(mem, header, position.saturating_add(1));
    let object = header.address();
    delete(mem, watched, SlotAddr::in_container(object, position));
    if position < container.last_slot() {
        return false;
    }
    tree::remove(mem, header);
    watched.dying.remove(mem, header);
    mem.retire(object, container.size().bytes());
    true
}
