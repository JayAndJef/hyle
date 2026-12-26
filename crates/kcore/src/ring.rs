//! Rings of Threads, which all queues consist of.
//!
//! In a ring, the last Thread's `next` is the first one, and the first one's `previous`
//! is the last. So one word is enough to remember both ends. The links are in the
//! Threads, so a Thread is in at most one ring. Where the first one is remembered is up
//! to the caller: `message` does it in the object where the Threads wait, and `queue`
//! in the kernel's own variables.

use crate::addr::PhysAddr;
use crate::mem::Window;
use crate::thread::{NEXT, PREVIOUS, load_link, store_link};

/// Adds a Thread between the last and the first one of the ring that begins at `first`,
/// or makes a ring of it alone. It must not be in any.
///
/// Without any other change it is the last one now. The caller makes it the first one by
/// remembering it as that.
pub(crate) fn insert(mem: &mut Window, first: Option<PhysAddr>, thread: PhysAddr) {
    let Some(first) = first else {
        store_link(mem, thread, NEXT, Some(thread));
        store_link(mem, thread, PREVIOUS, Some(thread));
        return;
    };
    let last = neighbour(mem, first, PREVIOUS);
    store_link(mem, thread, NEXT, Some(first));
    store_link(mem, thread, PREVIOUS, Some(last));
    store_link(mem, last, NEXT, Some(thread));
    store_link(mem, first, PREVIOUS, Some(thread));
}

/// Takes a Thread out of the ring that begins at `first`, and clears its links. The
/// others keep their order. Returns where the ring begins now, or `None` if it is empty.
pub(crate) fn remove(
    mem: &mut Window,
    first: Option<PhysAddr>,
    thread: PhysAddr,
) -> Option<PhysAddr> {
    let next = neighbour(mem, thread, NEXT);
    let previous = neighbour(mem, thread, PREVIOUS);
    store_link(mem, previous, NEXT, Some(next));
    store_link(mem, next, PREVIOUS, Some(previous));
    store_link(mem, thread, NEXT, None);
    store_link(mem, thread, PREVIOUS, None);
    if next == thread {
        None
    } else if first == Some(thread) {
        Some(next)
    } else {
        first
    }
}

/// Returns the Thread after or before one that is in a ring. Stops the kernel if there
/// is none, because a ring has no end.
pub(crate) fn neighbour(mem: &Window, thread: PhysAddr, link: u64) -> PhysAddr {
    let to = load_link(mem, thread, link);
    assert!(
        to.is_some(),
        "{thread:?} is not in the queue where it waits"
    );
    to.unwrap_or(thread)
}
