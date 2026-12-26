//! How objects die, and how the kernel empties dying objects.
//!
//! A container whose last capability is deleted still has slots to empty, and
//! there can be billions. So its header takes the place of that capability in
//! the derivation tree and joins a list, and each later step empties one slot. A
//! container that dies on the way gets its own place, so there is no recursion.
//!
//! An Endpoint or Notification with Threads in its queue dies in the same way, and
//! each step ends the wait of one Thread. The same goes for an Endpoint if a Thread
//! waits for the answer to a message that came through it. All other objects are
//! finished at once.
//!
//! A PageTable, AddressSpace or DeviceSpace is finished at once. That unmaps what is mapped
//! directly in it, at most 512 short steps. The functions here report it, so that
//! long calls can count them.

use crate::addr::PhysAddr;
use crate::cap::{Cap, Container, Reader};
use crate::machine::Machine;
use crate::mem::Window;
use crate::message;
use crate::paging::{self, ENTRIES, LINKS, PROGRAM_ENTRIES};
use crate::slot::{
    Link, SlotAddr, clear_slot, encode_address, load_cap, load_link, store_cap, store_link,
    store_position,
};
use crate::thread::Scheduler;
use crate::tree;

/// The two ends of the list of dying objects. The headers hold the links between
/// them (rule 14 of the invariants).
///
/// The kernel empties them in turns: it does one step of the oldest, which then
/// becomes the newest. So a large CapTable does not hold up the Threads that wait
/// at a dying Endpoint, and nobody can keep the others from being emptied by adding
/// more.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DyingList {
    /// The one whose next step comes first. All others have joined, or had a step,
    /// more recently.
    oldest: Option<SlotAddr>,
    /// The one that joined last or had the last step.
    newest: Option<SlotAddr>,
}

impl DyingList {
    /// A list without objects.
    pub(crate) const EMPTY: Self = Self {
        oldest: None,
        newest: None,
    };

    /// Returns the header of the object whose next step comes first.
    pub(crate) const fn oldest(&self) -> Option<SlotAddr> {
        self.oldest
    }

    /// Makes `header`, which already links to its new neighbours, one of the ends of
    /// the list or both.
    fn connect(&mut self, mem: &mut Window, header: SlotAddr) {
        match load_link(mem, header, Link::Older) {
            Some(older) => store_link(mem, older, Link::Newer, Some(header)),
            None => self.oldest = Some(header),
        }
        match load_link(mem, header, Link::Newer) {
            Some(newer) => store_link(mem, newer, Link::Older, Some(header)),
            None => self.newest = Some(header),
        }
    }

    /// Makes a header in the list the newest, after it had its step.
    pub(crate) fn postpone(&mut self, mem: &mut Window, header: SlotAddr) {
        if self.newest == Some(header) {
            return;
        }
        self.remove(mem, header);
        store_link(mem, header, Link::Older, self.newest);
        store_link(mem, header, Link::Newer, None);
        self.connect(mem, header);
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
    /// The objects that are being emptied.
    pub dying: DyingList,
    /// Which Thread runs, and which ones are Ready.
    pub threads: Scheduler,
    /// The Thread whose vector registers the processor holds, if any (rule 26 of the
    /// invariants).
    pub owner: Option<PhysAddr>,
    /// The last Thread that a program ran in, if it still exists. The processor has learned
    /// from no other one since. Not set if nobody has run yet.
    pub last: Option<PhysAddr>,
    /// Whether the processor may remember an entry that was cleared, or a table
    /// that is finished (rule 22 of the invariants).
    pub flush: bool,
    /// The same for the IOMMUs. It is also set when an entry was empty before, because an
    /// IOMMU can remember that too.
    pub flush_devices: bool,
    /// Whether the kernel uses IOMMUs. Without them, nobody could answer that they have
    /// forgotten anything, so nothing is announced.
    has_iommus: bool,
}

impl Watched {
    /// Nothing is dying, no Thread runs, and no table has been used.
    pub(crate) const fn new(machine: &Machine) -> Self {
        Self {
            dying: DyingList::EMPTY,
            threads: Scheduler::new(machine),
            owner: None,
            last: None,
            flush: false,
            flush_devices: false,
            has_iommus: machine.iommu.is_some(),
        }
    }

    /// Notes that `reader` may remember something that is not true any more.
    pub(crate) const fn announce(&mut self, reader: Reader) {
        match reader {
            Reader::Processor => self.flush = true,
            Reader::Iommu => self.flush_devices = self.has_iommus,
        }
    }

    /// Reports whether anybody may still use an old translation. Then no RAM can be used
    /// for something else.
    pub(crate) const fn has_old_translations(&self) -> bool {
        self.flush || self.flush_devices
    }

    /// Forgets that this Thread was the last one that ran, if it was. Another object can get
    /// its address, also a new Thread.
    pub(crate) fn forget_last(&mut self, thread: PhysAddr) {
        if self.last == Some(thread) {
            self.last = None;
        }
    }

    /// Forgets that the processor holds the vector registers of this Thread, if it
    /// does. Its values there are lost.
    pub(crate) fn forget_owner(&mut self, thread: PhysAddr) {
        if self.owner == Some(thread) {
            self.owner = None;
        }
    }
}

/// Empties `slot`, as [`Core::delete`](crate::ops::Core::delete) describes.
/// Returns `true` if that finished a PageTable, AddressSpace or DeviceSpace, which takes up
/// to 512 short steps. Anything else takes a few.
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
    if is_last && let Some((object, container)) = dies_slowly(mem, cap) {
        start_dying(mem, watched, slot, object, container);
        clear_slot(mem, slot);
        return false;
    }
    unmap(mem, watched, slot, cap);
    if matches!(cap, Cap::DeviceSpace { .. }) {
        // This can be the kernel's own capability, with which a connection ends.
        watched.announce(Reader::Iommu);
    }
    tree::remove(mem, slot);
    clear_slot(mem, slot);
    is_last && finish_object(mem, watched, cap)
}

/// Returns the object that `cap` names and its kind, if emptying it can take many
/// steps: a container, or an Endpoint or Notification where a Thread waits. The callers
/// of an Endpoint count, but not the receiver of a Notification, which is in no queue
/// there.
fn dies_slowly(mem: &Window, cap: Cap) -> Option<(PhysAddr, Container)> {
    let (object, container) = match cap {
        Cap::Endpoint { object, .. } => (object, Container::Endpoint),
        Cap::Notification { object, .. } if message::has_receiver(mem, object) => return None,
        Cap::Notification { object, .. } => (object, Container::Notification),
        _ => return cap.container(),
    };
    let has_callers =
        container == Container::Endpoint && message::load_callers(mem, object).is_some();
    let is_waited_for = has_callers || message::load_waiting(mem, object).is_some();
    is_waited_for.then_some((object, container))
}

/// Removes the mapping of `cap`, which is in `slot`, if it has one.
pub(crate) fn unmap(mem: &mut Window, watched: &mut Watched, slot: SlotAddr, cap: Cap) {
    if let Some(mapping) = cap.mapping() {
        paging::disconnect(mem, slot, mapping.entry);
        watched.announce(mapping.reader);
    }
}

/// Unmaps everything that is mapped directly in the first `entries` entries of a
/// table.
pub(crate) fn empty_table(mem: &mut Window, watched: &mut Watched, table: PhysAddr, entries: u64) {
    if let Some(reader) = paging::empty_table(mem, table, entries) {
        watched.announce(reader);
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

/// Finishes an object that holds nothing more, after its last capability is gone,
/// and marks its RAM as dead. The Thread of a Reply and the receiver of a
/// Notification forget it first.
/// Returns `true` if it was a PageTable, AddressSpace or DeviceSpace. The RAM of an Untyped can
/// still hold live objects, and device memory is never touched, so those stay as
/// they are. A range of interrupts, ports, shares or devices is no object, so nothing ends with it.
fn finish_object(mem: &mut Window, watched: &mut Watched, cap: Cap) -> bool {
    match cap {
        Cap::Untyped { .. }
        | Cap::Page { device: true, .. }
        | Cap::Interrupts { .. }
        | Cap::Ports { .. }
        | Cap::Shares { .. }
        | Cap::Devices { .. } => false,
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
        Cap::DeviceSpace { object } => {
            // `delete` has announced it to the IOMMUs, which may be using this table.
            empty_table(mem, watched, object, ENTRIES);
            retire_table(mem, object);
            true
        }
        Cap::Empty
        | Cap::Root
        | Cap::Dying { .. }
        | Cap::CapTable { .. }
        | Cap::Thread { .. }
        | Cap::Endpoint { .. }
        | Cap::Notification { .. }
        | Cap::Reply { .. }
        | Cap::Page { .. } => {
            if let Cap::Reply { object } = cap {
                message::forget_reply(mem, &mut watched.threads, object);
            }
            if let Cap::Notification { object, .. } = cap {
                message::forget_receiver(mem, object);
            }
            if let Some((start, size)) = cap.object() {
                mem.retire(start, size.bytes());
            }
            false
        }
    }
}

/// Marks the RAM of a table as dead. Only the back links get the mark. The
/// processor or an IOMMU may still read the entries, where it would look like a mapping.
fn retire_table(mem: &mut Window, table: PhysAddr) {
    mem.retire(table.plus(LINKS), LINKS);
}

/// Lets the header of the object at `object` take the place of `slot`, which holds
/// the last capability for it, and adds it to the list. The caller clears `slot`.
///
/// A Thread stops here for good, and leaves the queue it is in, or whatever it
/// waits for. The values that the processor still holds for it are lost. So the
/// kernel remembers it nowhere, and its address can name another object later.
fn start_dying(
    mem: &mut Window,
    watched: &mut Watched,
    slot: SlotAddr,
    object: PhysAddr,
    container: Container,
) {
    let header = SlotAddr::in_container(object, 0);
    if container == Container::Endpoint {
        message::move_callers(mem, object);
    }
    let position = match container {
        Container::CapTable(_) | Container::Thread(_) => 1,
        // The first waiting Thread stays where it is, because this is the word that
        // changes when a Thread leaves the queue.
        Container::Endpoint | Container::Notification => {
            encode_address(message::load_waiting(mem, object))
        }
    };
    let header_was_zero = match container {
        Container::CapTable(_) | Container::Thread(_) => mem.is_zero(object, SlotAddr::SIZE),
        // A Notification where a Thread waits has no bits set, and the callers of the
        // Endpoint have left the same word.
        Container::Endpoint | Container::Notification => {
            mem.is_zero(object, message::WAITING) && message::load_bits(mem, object) == 0
        }
    };
    assert!(
        header_was_zero,
        "the header of the live object at {object:?} is not zero"
    );
    if matches!(container, Container::Thread(_)) {
        watched.threads.stop(mem, object);
        watched.forget_owner(object);
        watched.forget_last(object);
    }
    let cap = Cap::Dying {
        container,
        position,
        older: watched.dying.newest,
        newer: None,
    };
    store_cap(mem, header, cap);
    tree::replace(mem, slot, header);
    watched.dying.connect(mem, header);
}

/// What one step of emptying a dying object has done.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Emptied {
    /// Nothing was left, so the object is finished. Its slots, and everything that
    /// was in them, must not be used any more.
    pub object_finished: bool,
    /// The slot held the last capability for a PageTable, AddressSpace or DeviceSpace. See
    /// [`delete`].
    pub table_finished: bool,
}

/// Empties the next slot of the dying object with this header, or ends the wait of
/// its first Thread. If nothing is left then, finishes the object.
pub(crate) fn empty_one_step(mem: &mut Window, watched: &mut Watched, header: SlotAddr) -> Emptied {
    let cap = load_cap(mem, header);
    assert!(
        matches!(cap, Cap::Dying { .. }),
        "{header:?} is not the header of a dying object"
    );
    let Cap::Dying {
        container,
        position,
        ..
    } = cap
    else {
        return Emptied {
            object_finished: false,
            table_finished: false,
        };
    };
    let object = header.address();
    let (object_finished, table_finished) = match container {
        Container::CapTable(_) | Container::Thread(_) => {
            // Deleting the capability can change the links in this very header. So
            // the new position is stored before that, and the header is never
            // written back as a whole.
            store_position(mem, header, position.saturating_add(1));
            let slot = SlotAddr::in_container(object, position);
            let table_finished = delete(mem, watched, slot);
            (position >= container.last_slot(), table_finished)
        }
        Container::Endpoint | Container::Notification => {
            // All Threads may have left by themselves since the last step.
            if let Some(thread) = message::load_waiting(mem, object) {
                message::cancel(mem, &mut watched.threads, thread);
            }
            (message::load_waiting(mem, object).is_none(), false)
        }
    };
    if object_finished {
        tree::remove(mem, header);
        watched.dying.remove(mem, header);
        mem.retire(object, container.size().bytes());
    }
    Emptied {
        object_finished,
        table_finished,
    }
}
