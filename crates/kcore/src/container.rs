//! How objects die, and how the kernel empties dying containers.
//!
//! A container whose last capability is deleted still has slots to empty, and
//! there can be billions. So its header takes the place of that capability in
//! the derivation tree and joins a list, and each later step empties one slot. A
//! container that dies on the way gets its own place, so there is no recursion.
//!
//! A PageTable or AddressSpace is finished at once. That unmaps what is mapped
//! directly in it, at most 512 short steps. The functions here report it, so that
//! long calls can count them.

use crate::addr::PhysAddr;
use crate::cap::{Cap, Container};
use crate::mem::Window;
use crate::paging::{self, ENTRIES, LINKS, PROGRAM_ENTRIES};
use crate::slot::{
    Link, SlotAddr, clear_slot, load_cap, load_link, store_cap, store_link, store_position,
};
use crate::thread::Scheduler;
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

/// What the kernel remembers about objects outside their own RAM, and must change
/// when one dies.
#[derive(Debug)]
pub(crate) struct Watched {
    /// The containers that are being emptied.
    pub dying: DyingList,
    /// Which Thread runs, and which ones wait.
    pub threads: Scheduler,
    /// Whether the processor may remember an entry that was cleared, or a table
    /// that is finished (rule 22 of the invariants).
    pub flush: bool,
}

impl Watched {
    /// No container is dying, no Thread runs, and no table has been used. A turn
    /// has `turn` units of the timer.
    pub(crate) const fn new(turn: u64) -> Self {
        Self {
            dying: DyingList::EMPTY,
            threads: Scheduler::new(turn),
            flush: false,
        }
    }
}

/// Empties `slot`, as [`Core::delete`](crate::ops::Core::delete) describes.
/// Returns `true` if that finished a PageTable or AddressSpace, which takes up to
/// 512 short steps. Anything else takes a few.
pub(crate) fn delete(mem: &mut Window, watched: &mut Watched, slot: SlotAddr) -> bool {
    let cap = load_cap(mem, slot);
    if cap == Cap::Empty {
        return false;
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
        return false;
    }
    unmap(mem, watched, slot, cap);
    tree::remove(mem, slot);
    clear_slot(mem, slot);
    is_last && finish_object(mem, watched, cap)
}

/// Removes the mapping of `cap`, which is in `slot`, if it has one.
pub(crate) fn unmap(mem: &mut Window, watched: &mut Watched, slot: SlotAddr, cap: Cap) {
    if let Some(entry) = cap.mapped() {
        paging::disconnect(mem, slot, entry);
        watched.flush = true;
    }
}

/// Unmaps everything that is mapped directly in the first `entries` entries of a
/// table.
pub(crate) fn empty_table(mem: &mut Window, watched: &mut Watched, table: PhysAddr, entries: u64) {
    if paging::empty_table(mem, table, entries) {
        watched.flush = true;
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

/// Finishes an object without slots, after its last capability is gone, and marks
/// its RAM as dead. Returns `true` if it was a PageTable or AddressSpace. The RAM
/// of an Untyped can still hold live objects, and device memory is never touched,
/// so those stay as they are.
fn finish_object(mem: &mut Window, watched: &mut Watched, cap: Cap) -> bool {
    match cap {
        Cap::Untyped { .. } | Cap::Page { device: true, .. } => false,
        Cap::PageTable { object, .. } => {
            empty_table(mem, watched, object, ENTRIES);
            retire_table(mem, object);
            true
        }
        Cap::AddressSpace { object } => {
            empty_table(mem, watched, object, PROGRAM_ENTRIES);
            // The processor may be using this very table, even an empty one.
            watched.flush = true;
            retire_table(mem, object);
            true
        }
        _ => {
            if let Some((start, size)) = cap.object() {
                mem.retire(start, size.bytes());
            }
            false
        }
    }
}

/// Marks the RAM of a table as dead. Only the back links get the mark. The
/// processor may still read the entries, where it would look like a mapping.
fn retire_table(mem: &mut Window, table: PhysAddr) {
    mem.retire(table.plus(LINKS), LINKS);
}

/// Lets the header of the container at `object` take the place of `slot`, which
/// holds the last capability for it, and adds the container to the end of the
/// list. The caller clears `slot`.
///
/// A Thread stops here for good, and leaves the queue it is in. So the kernel
/// remembers it nowhere, and its address can name another object later.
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
    if container == Container::Thread {
        watched.threads.stop(mem, object);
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

/// What emptying one slot of a dying container has done.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Emptied {
    /// It was the last slot, so the container is finished. Its slots, and
    /// everything that was in them, must not be used any more.
    pub container_finished: bool,
    /// The slot held the last capability for a PageTable or AddressSpace. See
    /// [`delete`].
    pub table_finished: bool,
}

/// Empties the next slot of the dying container with this header. If it was the
/// last slot, finishes the container.
pub(crate) fn empty_next_slot(
    mem: &mut Window,
    watched: &mut Watched,
    header: SlotAddr,
) -> Emptied {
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
        return Emptied {
            container_finished: false,
            table_finished: false,
        };
    };
    // Deleting the capability can change the links in this very header. So the
    // new position is stored before that, and the header is never written back as
    // a whole.
    store_position(mem, header, position.saturating_add(1));
    let object = header.address();
    let table_finished = delete(mem, watched, SlotAddr::in_container(object, position));
    let container_finished = position >= container.last_slot();
    if container_finished {
        tree::remove(mem, header);
        watched.dying.remove(mem, header);
        mem.retire(object, container.size().bytes());
    }
    Emptied {
        container_finished,
        table_finished,
    }
}
