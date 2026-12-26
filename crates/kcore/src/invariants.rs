//! Checks the rules in `docs/spec/invariants.md`.
//!
//! `docs/design/capabilities.md` explains the method, and lists what these
//! checks cannot see. They follow links that may be wrong, so every loop has a
//! limit and every address is checked before it is used. The checks of Threads,
//! of who waits where, and of tables run last, and rely on the tree that the first
//! ones have checked.
//!
//! Rule 5 has no check of its own, because it follows from others.
//!
//! **What the checks of tables cannot see:**
//!
//! - A table that boot made has no capability. The checks find it only by going
//!   down from a live AddressSpace. Once the AddressSpace of the first program is
//!   finished, they see its lower tables only through the capabilities that are
//!   still mapped there.
//! - An entry made at boot does not say whether it leads to a Page. Above level 1
//!   it must have the format of one that leads to a PageTable.
//! - A PageTable without a way to it from an AddressSpace or DeviceSpace has no level. The
//!   checks only see that it does not hold both Pages and PageTables, that all its entries
//!   have the form for one reader, and that those for an IOMMU name one level.
//!
//! The checks see only what the core has told the kernel about the IOMMUs, and not what is in
//! their tables or what they remember (rule 31).
//!
//! What the processor has forgotten is not visible at all (rule 32). The checks see only that
//! the last Thread that ran is live. If a dead one stayed there, a new Thread at its address
//! would run without the forgetting that this rule asks for.

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::{Cap, Container, ObjectType, Reader, Rights, ThreadSize};
use crate::iommu::is_refused;
use crate::machine::target;
use crate::message;
use crate::ops::Core;
use crate::paging::{self, ENTRIES, LINKS, Level, MADE_AT_BOOT, PROGRAM_ENTRIES, Walk};
use crate::queue::{self, Group, Queues};
use crate::request::{self, MOST_SERVERS, RawRequest};
use crate::share::Number;
use crate::slot::{SlotAddr, encode_address, encode_link};
use crate::thread::{self, Priority, State};

/// A rule that does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The number of the rule in `docs/spec/invariants.md`.
    pub rule: u8,
    /// The slot or object where the problem shows.
    pub place: PhysAddr,
}

/// Checks every rule that a state can break, and returns the first broken one.
///
/// The time grows with the square of the number of sibling slots, so this is
/// meant for tests and small systems.
///
/// # Errors
/// Fails if a rule does not hold.
///
/// # Panics
/// Panics if a slot holds bytes that are not a valid capability.
pub fn check_all(core: &Core) -> Result<(), Violation> {
    let visited = check_tree(core)?;
    let contents = check_containers(core)?;
    let expected = contents
        .slots
        .saturating_add(contents.dying)
        .saturating_add(1);
    ensure(visited == expected, 9, core.root())?;
    check_dying_list(core, contents.dying)?;
    let threads = check_threads(core)?;
    check_vector_owner(core)?;
    check_last(core)?;
    check_shares(core)?;
    check_queues(core, threads.ready)?;
    check_waiting(core, threads)?;
    check_requests(core)?;
    check_tables(core)?;
    check_iommu_ram(core)?;
    check_device_memory(core)?;
    check_connections(core)?;
    check_connected_devices(core)?;
    check_told(core)
}

/// Checks what holds only while a program runs, or while the processor sleeps: the parts
/// of rules 27 and 28 about the current period and the current Thread. Call it after
/// [`Core::schedule`], and before any other method.
///
/// # Errors
/// Fails if one of them does not hold.
///
/// # Panics
/// As [`check_all`].
pub fn check_running(core: &Core) -> Result<(), Violation> {
    let threads = core.threads();
    let is_in_period = threads.shares().is_in_period(threads.now());
    ensure(is_in_period, 27, core.root())?;
    let current = threads.current();
    let mut place = first_position(core);
    while let Some(at) = place {
        if let Cap::Thread { object, .. } = core.cap(at.slot)
            && thread::load_state(core.mem(), object) == State::Ready
        {
            let is_better = match current {
                Some(current) => {
                    threads.rank(core.mem(), object) > threads.rank(core.mem(), current)
                }
                None => true,
            };
            ensure(!is_better, 28, SlotAddr::in_container(object, 0))?;
        }
        place = next_position(core, at)?;
    }
    Ok(())
}

/// Fails with `rule` at `slot` if `holds` is false.
const fn ensure(holds: bool, rule: u8, slot: SlotAddr) -> Result<(), Violation> {
    if holds {
        Ok(())
    } else {
        Err(Violation {
            rule,
            place: slot.address(),
        })
    }
}

/// The RAM or device memory that a capability covers.
#[derive(Clone, Copy)]
struct Extent {
    /// The first byte.
    start: u64,
    /// The size, a power of two.
    size: SizeBits,
    /// Whether it is device memory, for the kinds that record it.
    device: Option<bool>,
}

impl Extent {
    /// Returns the address after the last byte.
    const fn end(self) -> u64 {
        self.start.saturating_add(self.size.bytes())
    }
}

/// Returns what a capability or a dying header covers, or `None` for an empty
/// slot, the root, and a range of interrupts, ports or shares.
const fn extent(cap: Cap, slot: SlotAddr) -> Option<Extent> {
    let (start, size, device) = match cap {
        Cap::Empty
        | Cap::Root
        | Cap::Interrupts { .. }
        | Cap::Ports { .. }
        | Cap::Shares { .. }
        | Cap::Devices { .. } => return None,
        // The header is where the object itself starts.
        Cap::Dying { container, .. } => (slot.address(), container_size(container), None),
        Cap::Untyped {
            start,
            size,
            device,
            ..
        } => (start, size, Some(device)),
        Cap::CapTable { object, size } => (object, size, None),
        Cap::Thread { object, size } => (object, thread_size(size), None),
        Cap::Endpoint { object, .. } | Cap::Notification { object, .. } | Cap::Reply { object } => {
            (object, SizeBits::SMALL_OBJECT, None)
        }
        Cap::PageTable { object, .. }
        | Cap::AddressSpace { object }
        | Cap::DeviceSpace { object } => (object, SizeBits::TABLE, None),
        Cap::Page { object, device, .. } => (object, SizeBits::PAGE, Some(device)),
    };
    Some(Extent {
        start: start.raw(),
        size,
        device,
    })
}

/// Reports whether a capability is for interrupts, ports or shares, which are no
/// objects.
const fn is_range(cap: Cap) -> bool {
    cap.range().is_some()
}

/// Returns the size of a Thread in bytes.
const fn thread_size(size: ThreadSize) -> SizeBits {
    match size {
        ThreadSize::Small => SizeBits::THREAD,
        ThreadSize::Large => SizeBits::LARGE_THREAD,
    }
}

/// Reports whether a capability names the Thread that starts at `thread`, of either
/// size.
fn is_thread(cap: Option<Cap>, thread: PhysAddr) -> bool {
    matches!(cap, Some(Cap::Thread { object, .. }) if object == thread)
}

/// Returns the size of a container in bytes.
const fn container_size(container: Container) -> SizeBits {
    match container {
        Container::CapTable(size) => size,
        Container::Thread(size) => thread_size(size),
        Container::Endpoint | Container::Notification => SizeBits::SMALL_OBJECT,
    }
}

/// Returns how many slots a container has after its header.
const fn slot_count(container: Container) -> u64 {
    match container {
        Container::CapTable(size) => (size.bytes() / SlotAddr::SIZE).saturating_sub(1),
        Container::Thread(_) => 3,
        Container::Endpoint | Container::Notification => 0,
    }
}

/// Reports whether two capabilities may name the same object: equal kind and
/// address. An Untyped or a PageTable has only one capability, and a dying header
/// names none.
fn same_object(a: Cap, b: Cap) -> bool {
    match (a, b) {
        (Cap::CapTable { object: a, .. }, Cap::CapTable { object: b, .. })
        | (Cap::Thread { object: a, .. }, Cap::Thread { object: b, .. })
        | (Cap::Endpoint { object: a, .. }, Cap::Endpoint { object: b, .. })
        | (Cap::Notification { object: a, .. }, Cap::Notification { object: b, .. })
        | (Cap::Reply { object: a }, Cap::Reply { object: b })
        | (Cap::AddressSpace { object: a }, Cap::AddressSpace { object: b })
        | (Cap::DeviceSpace { object: a }, Cap::DeviceSpace { object: b })
        | (Cap::Page { object: a, .. }, Cap::Page { object: b, .. }) => a == b,
        _ => false,
    }
}

/// Returns the most slots the RAM can hold. A walk that visits more is in a
/// loop.
fn slot_limit(core: &Core) -> u64 {
    let mut limit: u64 = 0;
    let mut index = 0;
    while let Some((_, ram_len)) = core.mem().block_range(index) {
        limit = limit.saturating_add(ram_len / SlotAddr::SIZE);
        index = index.saturating_add(1);
    }
    limit
}

/// Reports whether `len` bytes from `start` on lie in one block of the RAM the
/// core manages.
fn in_ram(core: &Core, start: u64, len: u64) -> bool {
    let mut index = 0;
    while let Some((ram, ram_len)) = core.mem().block_range(index) {
        if let (Some(end), Some(ram_end)) = (start.checked_add(len), ram.raw().checked_add(ram_len))
            && start >= ram.raw()
            && end <= ram_end
        {
            return true;
        }
        index = index.saturating_add(1);
    }
    false
}

/// Fails with rule 8 at `from` unless the slot it links to can be read.
fn ensure_readable(core: &Core, slot: SlotAddr, from: SlotAddr) -> Result<(), Violation> {
    let address = slot.address();
    ensure(
        address.is_aligned(SizeBits::SMALL_OBJECT) && in_ram(core, address.raw(), SlotAddr::SIZE),
        8,
        from,
    )
}

/// Follows one link from a slot towards the root: to its next sibling, or from
/// a last child to the parent. Returns the slot and whether it is the parent.
fn step_up(core: &Core, slot: SlotAddr) -> Result<(SlotAddr, bool), Violation> {
    let Some(next) = core.links(slot).next else {
        return Err(Violation {
            rule: 8,
            place: slot.address(),
        });
    };
    ensure_readable(core, next, slot)?;
    let back = core.links(next);
    let is_parent = back.last_child == Some(slot);
    ensure(is_parent || back.prev == Some(slot), 8, slot)?;
    Ok((next, is_parent))
}

/// Returns the parent of a slot other than the root.
fn parent(core: &Core, slot: SlotAddr) -> Result<SlotAddr, Violation> {
    let mut current = slot;
    let mut left = slot_limit(core);
    while left > 0 {
        let (next, is_parent) = step_up(core, current)?;
        if is_parent {
            return Ok(next);
        }
        current = next;
        left = left.saturating_sub(1);
    }
    Err(Violation {
        rule: 8,
        place: slot.address(),
    })
}

/// Fails with rule 9 unless the links lead from `slot` up to the root.
///
/// Every link is checked in both directions. In a tree that has passed
/// [`check_tree`], a slot that gets there is therefore part of that tree.
fn ensure_reaches_root(core: &Core, slot: SlotAddr) -> Result<(), Violation> {
    let mut current = slot;
    let mut left = slot_limit(core);
    while current != core.root() {
        ensure(left > 0, 9, slot)?;
        left = left.saturating_sub(1);
        current = match step_up(core, current) {
            Ok((next, _)) => next,
            Err(_) => return ensure(false, 9, slot),
        };
    }
    Ok(())
}

/// A place in a walk through the tree.
#[derive(Clone, Copy)]
struct Position {
    /// The current slot.
    slot: SlotAddr,
    /// Its parent.
    parent: SlotAddr,
    /// The sibling before it.
    previous: Option<SlotAddr>,
}

/// Returns the first place in the tree below the root, or `None` if the tree
/// holds only the root.
fn first_position(core: &Core) -> Option<Position> {
    let root = core.root();
    let slot = core.links(root).first_child?;
    Some(Position {
        slot,
        parent: root,
        previous: None,
    })
}

/// Returns the place after `at`: children first, then siblings, then the
/// siblings of the nearest slot above that has any left.
fn next_position(core: &Core, at: Position) -> Result<Option<Position>, Violation> {
    if let Some(child) = core.links(at.slot).first_child {
        return Ok(Some(Position {
            slot: child,
            parent: at.slot,
            previous: None,
        }));
    }
    let mut done = at.slot;
    let mut above = at.parent;
    let mut left = slot_limit(core);
    while left > 0 {
        let (next, is_parent) = step_up(core, done)?;
        if !is_parent {
            return Ok(Some(Position {
                slot: next,
                parent: above,
                previous: Some(done),
            }));
        }
        ensure(next == above, 8, done)?;
        if next == core.root() {
            return Ok(None);
        }
        done = next;
        above = parent(core, next)?;
        left = left.saturating_sub(1);
    }
    Err(Violation {
        rule: 8,
        place: at.slot.address(),
    })
}

/// Walks the whole tree, checks each slot against its parent and the sibling
/// before it, and returns how many slots there are, with the root.
fn check_tree(core: &Core) -> Result<u64, Violation> {
    let root = core.root();
    ensure_readable(core, root, root)?;
    ensure(core.cap(root) == Cap::Root, 8, root)?;
    let links = core.links(root);
    ensure(links.prev.is_none() && links.next.is_none(), 8, root)?;
    ensure(
        links.first_child.is_some() == links.last_child.is_some(),
        8,
        root,
    )?;

    let mut visited: u64 = 1;
    let mut place = first_position(core);
    while let Some(at) = place {
        visited = visited.saturating_add(1);
        ensure(visited <= slot_limit(core), 8, at.slot)?;
        check_links(core, at)?;
        check_object(core, at.slot)?;
        check_below_parent(core, at)?;
        if let Some(previous) = at.previous {
            check_neighbours(core, previous, at.slot)?;
        }
        place = next_position(core, at)?;
    }
    Ok(visited)
}

/// Checks that the links of a slot agree with the way the walk reached it
/// (rule 8).
fn check_links(core: &Core, at: Position) -> Result<(), Violation> {
    let before = at.previous.unwrap_or(at.parent);
    ensure_readable(core, at.slot, before)?;
    let links = core.links(at.slot);
    ensure(links.prev == Some(before), 8, at.slot)?;
    ensure(
        links.first_child.is_some() == links.last_child.is_some(),
        8,
        at.slot,
    )
}

/// Checks what can be said about one capability alone (rules 3, 9 and 13).
fn check_object(core: &Core, slot: SlotAddr) -> Result<(), Violation> {
    let cap = core.cap(slot);
    match cap {
        Cap::Interrupts { first, count } => {
            return ensure(is_range_within(first, count, 0, 177), 13, slot);
        }
        Cap::Ports { first, count } => {
            return ensure(is_range_within(first, count, 0, 65_536), 13, slot);
        }
        Cap::Shares { first, count } => {
            return ensure(is_range_within(first, count, 0, 64), 13, slot);
        }
        Cap::Devices { first, count } => {
            return ensure(is_range_within(first, count, 0, 65_536), 13, slot);
        }
        _ => {}
    }
    // The tree has one root and no empty slots.
    let Some(object) = extent(cap, slot) else {
        return ensure(false, 9, slot);
    };
    ensure(
        PhysAddr::new(object.start).is_aligned(object.size),
        13,
        slot,
    )?;
    let fits = match object.device {
        Some(true) => object.start.checked_add(object.size.bytes()).is_some(),
        _ => in_ram(core, object.start, object.size.bytes()),
    };
    ensure(fits, 13, slot)?;

    match cap {
        Cap::CapTable { size, .. }
        | Cap::Dying {
            container: Container::CapTable(size),
            ..
        } => ensure(size.bits() >= ObjectType::MIN_CAP_TABLE_BITS, 13, slot),
        Cap::Untyped {
            size, used, device, ..
        } => {
            ensure(size.bits() >= ObjectType::MIN_UNTYPED_BITS, 13, slot)?;
            ensure(used <= size.bytes(), 13, slot)?;
            let free = PhysAddr::new(object.start.saturating_add(used));
            let free_len = size.bytes().saturating_sub(used);
            ensure(device || core.mem().is_zero(free, free_len), 3, slot)
        }
        _ => Ok(()),
    }
}

/// Reports whether a range has at least one number, and all its numbers are in the
/// one that starts at `outer` and has `outer_count` numbers.
fn is_range_within(first: u64, count: u64, outer: u64, outer_count: u64) -> bool {
    let (Some(end), Some(outer_end)) = (first.checked_add(count), outer.checked_add(outer_count))
    else {
        return false;
    };
    count > 0 && first >= outer && end <= outer_end
}

/// Checks a range of interrupts, ports or shares against its parent (rules 10 and 11).
fn check_range_below_parent(cap: Cap, parent: Cap, slot: SlotAddr) -> Result<(), Violation> {
    match (parent, cap) {
        // `check_neighbours` checks that it comes after all objects.
        (Cap::Root, _) => Ok(()),
        // Nothing makes a range from RAM. It would also stand between objects.
        (Cap::Untyped { .. }, _) => ensure(false, 11, slot),
        (
            Cap::Interrupts {
                first: outer,
                count: outer_count,
            },
            Cap::Interrupts { first, count },
        )
        | (
            Cap::Ports {
                first: outer,
                count: outer_count,
            },
            Cap::Ports { first, count },
        )
        | (
            Cap::Shares {
                first: outer,
                count: outer_count,
            },
            Cap::Shares { first, count },
        )
        | (
            Cap::Devices {
                first: outer,
                count: outer_count,
            },
            Cap::Devices { first, count },
        ) => ensure(is_range_within(first, count, outer, outer_count), 10, slot),
        _ => ensure(false, 10, slot),
    }
}

/// Checks a slot against its parent (rules 4, 7, 10, 11, 12 and 13).
fn check_below_parent(core: &Core, at: Position) -> Result<(), Violation> {
    let slot = at.slot;
    let child_cap = core.cap(slot);
    let parent_cap = core.cap(at.parent);
    if is_range(child_cap) {
        return check_range_below_parent(child_cap, parent_cap, slot);
    }
    let Some(child) = extent(child_cap, slot) else {
        return ensure(false, 9, slot);
    };
    match parent_cap {
        Cap::Root => Ok(()),
        Cap::Untyped {
            start,
            used,
            device,
            ..
        } => {
            let used_end = start.raw().saturating_add(used);
            ensure(
                child.start >= start.raw() && child.end() <= used_end,
                4,
                slot,
            )?;
            // A kind that does not record it lies in ordinary RAM.
            ensure(child.device.unwrap_or(false) == device, 7, slot)
        }
        _ => {
            ensure(same_object(parent_cap, child_cap), 10, slot)?;
            check_same_object(core, at.parent, slot)?;
            ensure(no_more_power(parent_cap, child_cap), 12, slot)
        }
    }
}

/// Checks a slot against the sibling before it (rules 1 and 11).
fn check_neighbours(core: &Core, previous: SlotAddr, slot: SlotAddr) -> Result<(), Violation> {
    let before_cap = core.cap(previous);
    let after_cap = core.cap(slot);
    if is_range(after_cap) {
        // Ranges have no order, and come after all objects.
        return Ok(());
    }
    ensure(!is_range(before_cap), 11, slot)?;
    if same_object(before_cap, after_cap) {
        return check_same_object(core, previous, slot);
    }
    let (Some(before), Some(after)) = (extent(before_cap, previous), extent(after_cap, slot))
    else {
        return ensure(false, 9, slot);
    };
    ensure(before.start <= after.start, 11, slot)?;
    let are_tables = matches!(
        (before_cap, after_cap),
        (Cap::PageTable { .. }, Cap::PageTable { .. })
    );
    // One table with two capabilities, not two objects in one place.
    ensure(!are_tables || before.start != after.start, 11, slot)?;
    ensure(before.end() <= after.start, 1, slot)
}

/// Checks that two capabilities for one object agree on its size (rule 13) and
/// on whether it is device memory (rule 7).
fn check_same_object(core: &Core, first: SlotAddr, second: SlotAddr) -> Result<(), Violation> {
    let (Some(a), Some(b)) = (
        extent(core.cap(first), first),
        extent(core.cap(second), second),
    ) else {
        return ensure(false, 9, second);
    };
    ensure(a.size == b.size, 13, second)?;
    ensure(a.device == b.device, 7, second)
}

/// Reports whether a copy has no right that its source lacks, and kept the
/// source's badge if there is one.
const fn no_more_power(source: Cap, copy: Cap) -> bool {
    let (source_rights, source_badge) = power(source);
    let (copy_rights, copy_badge) = power(copy);
    let rights_kept = (source_rights.read || !copy_rights.read)
        && (source_rights.write || !copy_rights.write)
        && (source_rights.extra || !copy_rights.extra);
    rights_kept && (source_badge == 0 || source_badge == copy_badge)
}

/// Returns the rights and the badge of a capability. Kinds without them count
/// as having no rights and no badge.
const fn power(cap: Cap) -> (Rights, u64) {
    match cap {
        Cap::Endpoint { rights, badge, .. } | Cap::Notification { rights, badge, .. } => {
            (rights, badge)
        }
        Cap::Page { rights, .. } => (rights, 0),
        Cap::Empty
        | Cap::Root
        | Cap::Dying { .. }
        | Cap::Untyped { .. }
        | Cap::CapTable { .. }
        | Cap::Thread { .. }
        | Cap::Reply { .. }
        | Cap::PageTable { .. }
        | Cap::AddressSpace { .. }
        | Cap::DeviceSpace { .. }
        | Cap::Interrupts { .. }
        | Cap::Ports { .. }
        | Cap::Shares { .. }
        | Cap::Devices { .. } => (Rights::NONE, 0),
    }
}

/// What the containers in the tree hold.
struct Contents {
    /// Non-empty slots, in live and dying containers.
    slots: u64,
    /// Dying objects, also Endpoints and Notifications, which have no slots.
    dying: u64,
}

/// Looks into every container once, and checks its slots (rules 9 and 15).
fn check_containers(core: &Core) -> Result<Contents, Violation> {
    let mut contents = Contents { slots: 0, dying: 0 };
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        if let Cap::Dying { container, .. } = cap {
            contents.dying = contents.dying.saturating_add(1);
            let filled = count_filled(core, at.slot.address(), container)?;
            contents.slots = contents.slots.saturating_add(filled);
        } else if let Some((object, container)) = live_container(cap)
            && is_first_for_object(core, at, cap)
        {
            let header = SlotAddr::in_container(object, 0);
            ensure(core.mem().is_zero(object, SlotAddr::SIZE), 15, header)?;
            let filled = count_filled(core, object, container)?;
            contents.slots = contents.slots.saturating_add(filled);
        }
        place = next_position(core, at)?;
    }
    Ok(contents)
}

/// Returns the container a capability names, and where it is.
const fn live_container(cap: Cap) -> Option<(PhysAddr, Container)> {
    match cap {
        Cap::CapTable { object, size } => Some((object, Container::CapTable(size))),
        Cap::Thread { object, size } => Some((object, Container::Thread(size))),
        _ => None,
    }
}

/// Reports whether neither the parent nor the sibling before it names the same
/// object. Of all capabilities for one object, this holds for exactly one.
fn is_first_for_object(core: &Core, at: Position, cap: Cap) -> bool {
    if same_object(core.cap(at.parent), cap) {
        return false;
    }
    match at.previous {
        Some(previous) => !same_object(core.cap(previous), cap),
        None => true,
    }
}

/// Counts the non-empty slots of a container. Each must be in the tree (rule 9),
/// and the others must be zero (rule 15).
fn count_filled(core: &Core, object: PhysAddr, container: Container) -> Result<u64, Violation> {
    let mut filled: u64 = 0;
    let mut index: u64 = 1;
    while index <= slot_count(container) {
        let slot = SlotAddr::in_container(object, index);
        match core.cap(slot) {
            Cap::Empty => {
                ensure(core.mem().is_zero(slot.address(), SlotAddr::SIZE), 15, slot)?;
            }
            // These two never lie in an ordinary slot.
            Cap::Root | Cap::Dying { .. } => ensure(false, 13, slot)?,
            _ => {
                ensure_reaches_root(core, slot)?;
                filled = filled.saturating_add(1);
            }
        }
        index = index.saturating_add(1);
    }
    Ok(filled)
}

/// Checks that the list of dying objects holds the `expected` dying headers of the
/// tree, each once (rule 14). An Endpoint or Notification stays there until the
/// next step finishes it, even if its last Thread has left by itself.
fn check_dying_list(core: &Core, expected: u64) -> Result<(), Violation> {
    let mut found: u64 = 0;
    let mut previous: Option<SlotAddr> = None;
    let mut entry = core.oldest_dying();
    while let Some(slot) = entry {
        ensure(found < expected, 14, slot)?;
        found = found.saturating_add(1);
        ensure(ensure_readable(core, slot, slot).is_ok(), 14, slot)?;
        let Cap::Dying { older, newer, .. } = core.cap(slot) else {
            return ensure(false, 14, slot);
        };
        // The list starts at an entry without an older one, and every link is
        // checked in both directions, so no entry can appear twice.
        ensure(older == previous, 14, slot)?;
        ensure(ensure_reaches_root(core, slot).is_ok(), 14, slot)?;
        previous = Some(slot);
        entry = newer;
    }
    ensure(found == expected, 14, core.root())
}

/// How many Threads say that they are somewhere. The queues, Replies and
/// Notifications must hold as many.
#[derive(Clone, Copy)]
struct Threads {
    /// Those that are Ready.
    ready: u64,
    /// Those that wait at an Endpoint or Notification, or for the answer to a message
    /// that came through an Endpoint.
    waiting: u64,
    /// Those that name a Reply.
    connected: u64,
    /// Those that wait to receive and name a Notification too.
    receivers: u64,
}

/// Checks every Thread by itself (rules 13, 16 to 18 and 28), and counts them.
fn check_threads(core: &Core) -> Result<Threads, Violation> {
    let mut threads = Threads {
        ready: 0,
        waiting: 0,
        connected: 0,
        receivers: 0,
    };
    let mut running: u64 = 0;
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        let state = match cap {
            Cap::Thread { object, size } if is_first_for_object(core, at, cap) => {
                check_size(core, object, size)?;
                check_mark(core, object)?;
                let state = check_thread(core, object)?;
                check_wait(core, object, state, &mut threads)?;
                check_ticket(core, object, state)?;
                state
            }
            Cap::Dying {
                container: Container::Thread(size),
                ..
            } => {
                let thread = at.slot.address();
                check_size(core, thread, size)?;
                check_mark(core, thread)?;
                let state = check_thread(core, thread)?;
                ensure(state == State::Stopped, 16, at.slot)?;
                check_wait(core, thread, state, &mut threads)?;
                check_ticket(core, thread, state)?;
                state
            }
            _ => State::Stopped,
        };
        let is_waiting = is_at_object(state);
        threads.waiting = threads.waiting.saturating_add(u64::from(is_waiting));
        threads.ready = threads
            .ready
            .saturating_add(u64::from(state == State::Ready));
        running = running.saturating_add(u64::from(state == State::Running));
        place = next_position(core, at)?;
    }
    // Each Running Thread is the current one. So if none is, the kernel
    // remembers a Thread that does not run or does not exist.
    let expected = u64::from(core.current().is_some());
    ensure(running == expected, 16, core.root())?;
    Ok(threads)
}

/// Checks that a live or dying Thread itself says the same size as its capability or
/// its header (rule 13).
fn check_size(core: &Core, thread: PhysAddr, size: ThreadSize) -> Result<(), Violation> {
    let expected = match size {
        ThreadSize::Small => 0,
        ThreadSize::Large => 1,
    };
    let stored = thread::load_raw_size(core.mem(), thread);
    ensure(stored == expected, 13, SlotAddr::in_container(thread, 0))
}

/// Checks that a live or dying Thread has a mark only if the kernel can protect others from
/// it, and that the mark is 0 or 1 (rule 33).
fn check_mark(core: &Core, thread: PhysAddr) -> Result<(), Violation> {
    let most = u64::from(core.machine().can_protect);
    let stored = thread::load_raw_mark(core.mem(), thread);
    ensure(stored <= most, 33, SlotAddr::in_container(thread, 0))
}

/// Checks that the last Thread that ran is live, if the core remembers one (rule 32).
fn check_last(core: &Core) -> Result<(), Violation> {
    let Some(last) = core.watched().last else {
        return Ok(());
    };
    let is_live = is_thread(covering(core, last.raw()), last);
    ensure(is_live, 32, SlotAddr::in_container(last, 0))
}

/// Checks that the Thread whose vector registers the processor holds is live
/// (rule 26). The kernel reads its size from the Thread, where [`check_size`] has
/// checked it.
fn check_vector_owner(core: &Core) -> Result<(), Violation> {
    let Some(owner) = core.vector_owner() else {
        return Ok(());
    };
    let is_live = is_thread(covering(core, owner.raw()), owner);
    ensure(is_live, 26, SlotAddr::in_container(owner, 0))
}

/// Checks the fields of one live or dying Thread that rule 16 is about, and
/// returns its state.
fn check_thread(core: &Core, thread: PhysAddr) -> Result<State, Violation> {
    let header = SlotAddr::in_container(thread, 0);
    let place = thread::load_raw_place(core.mem(), thread);
    ensure(place.state <= 9, 16, header)?;
    let state = thread::load_state(core.mem(), thread);
    ensure(place.priority <= Priority::HIGHEST.get(), 16, header)?;
    let is_linked = place.next != 0 || place.previous != 0;
    let is_queued = state == State::Ready || is_at_object(state);
    ensure(is_queued || !is_linked, 16, header)?;
    let is_current = core.current() == Some(thread);
    ensure((state == State::Running) == is_current, 16, header)?;
    ensure(place.rest <= core.machine().turn, 16, header)?;
    ensure(state != State::Ready || place.rest >= 1, 16, header)?;
    Ok(state)
}

/// Checks that only a Ready Thread has a place in a queue (rule 28). What that is,
/// [`check_group`] checks.
fn check_ticket(core: &Core, thread: PhysAddr, state: State) -> Result<(), Violation> {
    let stored = queue::load_raw_ticket(core.mem(), thread);
    let is_clear = stored.ticket == 0 && stored.group == 0;
    let header = SlotAddr::in_container(thread, 0);
    ensure(is_clear || state == State::Ready, 28, header)
}

/// Checks the request of every Thread and the server of every Reply (rule 29). The other
/// links of these objects have been checked already.
fn check_requests(core: &Core) -> Result<(), Violation> {
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        match cap {
            Cap::Thread { object, .. } => check_request(core, object)?,
            Cap::Dying {
                container: Container::Thread(_),
                ..
            } => check_request(core, at.slot.address())?,
            Cap::Reply { object } => check_server(core, object)?,
            _ => {}
        }
        place = next_position(core, at)?;
    }
    Ok(())
}

/// Checks the request that a live or dying Thread works on, or that it has none
/// (rule 29).
fn check_request(core: &Core, thread: PhysAddr) -> Result<(), Violation> {
    let header = SlotAddr::in_container(thread, 0);
    let request = request::load_raw_request(core.mem(), thread);
    if request == RawRequest::NONE {
        return Ok(());
    }
    let state = thread::load_state(core.mem(), thread);
    // This also refuses a dying Thread, because that is Stopped.
    let can_work = state != State::Stopped && state != State::Receiving;
    ensure(can_work, 29, header)?;
    let is_place = 1 <= request.place && request.place <= MOST_SERVERS;
    ensure(is_place && request.pays_itself <= 1, 29, header)?;
    let Some(reply) = linked(request.reply) else {
        return ensure(false, 29, header);
    };
    let is_live =
        matches!(covering(core, reply.raw()), Some(Cap::Reply { object }) if object == reply);
    ensure(is_live, 29, header)?;
    let server = request::load_raw_server(core.mem(), reply);
    ensure(server == encode_address(Some(thread)), 29, header)?;
    // `check_server` sees whether that is a Thread that waits for the answer.
    let Some(caller) = linked(message::load_raw_waiting(core.mem(), reply)) else {
        return ensure(false, 29, header);
    };
    if request.place > 1 {
        let is_live = is_thread(covering(core, caller.raw()), caller);
        ensure(is_live, 29, header)?;
        let above = request::load_raw_request(core.mem(), caller);
        let is_next = above.place.saturating_add(1) == request.place;
        ensure(is_next && above.client == request.client, 29, header)?;
    }
    Ok(())
}

/// Checks that the server that a live Reply names, if any, works on this request, and that
/// somebody waits for the answer (rule 29).
fn check_server(core: &Core, reply: PhysAddr) -> Result<(), Violation> {
    let place = SlotAddr::new(reply);
    let stored = request::load_raw_server(core.mem(), reply);
    if stored == 0 {
        return Ok(());
    }
    let names_back = match linked(stored) {
        Some(server) => {
            is_thread(covering(core, server.raw()), server)
                && request::load_raw_request(core.mem(), server).reply
                    == encode_address(Some(reply))
        }
        None => false,
    };
    ensure(names_back, 29, place)?;
    // `check_reply` has seen that this Thread is live, if there is one.
    let has_caller = match linked(message::load_raw_waiting(core.mem(), reply)) {
        Some(caller) => is_caller(thread::load_state(core.mem(), caller)),
        None => false,
    };
    ensure(has_caller, 29, place)
}

/// Checks that the fields about waiting are those that belong to the state
/// (rules 17 and 18), and counts the Thread if it names a Reply or a Notification.
fn check_wait(
    core: &Core,
    thread: PhysAddr,
    state: State,
    threads: &mut Threads,
) -> Result<(), Violation> {
    let header = SlotAddr::in_container(thread, 0);
    let wait = message::load_raw_wait(core.mem(), thread);
    ensure((wait.place != 0) == is_at_object(state), 17, header)?;
    ensure(wait.badge == 0 || is_sender(state), 17, header)?;
    let has_words = wait.words != [0; 4];
    ensure(!has_words || state == State::Faulting, 17, header)?;
    let has_reply = wait.reply != 0;
    let is_right = match state {
        State::AwaitingAnswer | State::AwaitingFaultAnswer => has_reply,
        State::Receiving => true,
        _ => !has_reply,
    };
    ensure(is_right, 18, header)?;
    let is_receiver = wait.notification != 0;
    ensure(!is_receiver || state == State::Receiving, 18, header)?;
    threads.connected = threads.connected.saturating_add(u64::from(has_reply));
    threads.receivers = threads.receivers.saturating_add(u64::from(is_receiver));
    Ok(())
}

/// Reports whether a Thread in this state waits until its message is received.
const fn is_sender(state: State) -> bool {
    matches!(state, State::Sending | State::Calling | State::Faulting)
}

/// Reports whether a Thread in this state waits for an answer.
const fn is_caller(state: State) -> bool {
    matches!(state, State::AwaitingAnswer | State::AwaitingFaultAnswer)
}

/// Reports whether a Thread in this state is in the queue of an Endpoint or
/// Notification, or in the list of callers of an Endpoint.
const fn is_at_object(state: State) -> bool {
    is_sender(state)
        || is_caller(state)
        || matches!(state, State::Receiving | State::AwaitingSignal)
}

/// Checks the limits and the marks of each share (rule 27), and that the RAM for the
/// queues of shares is apart from every object (rule 21).
fn check_shares(core: &Core) -> Result<(), Violation> {
    let shares = core.threads().shares();
    let mut raw = 0;
    while let Some(number) = Number::new(raw) {
        let left = shares.left(number);
        let amount = shares.amount(number).get();
        ensure(amount <= 1000, 27, core.root())?;
        // Rule 28 says this.
        let is_unfinished = shares.is_unfinished(number);
        ensure(amount == 0 || !is_unfinished, 28, core.root())?;
        ensure(left <= shares.most(number), 27, core.root())?;
        ensure(shares.covers(number) == (left > 0), 27, core.root())?;
        let is_awaited = shares.is_awaited(number);
        ensure(is_awaited == (amount > 0), 27, core.root())?;
        raw = raw.saturating_add(1);
    }
    if let Some(ram) = core.threads().queues().ram() {
        let is_whole = in_ram(core, ram.raw(), Queues::RAM.bytes());
        let is_apart = is_apart(core, ram.raw(), Queues::RAM);
        ensure(is_whole && is_apart, 21, SlotAddr::new(ram))?;
    }
    Ok(())
}

/// Checks that the queues hold the `expected` Ready Threads, each once and in the
/// queue of its priority (rule 16).
fn check_queues(core: &Core, expected: u64) -> Result<(), Violation> {
    let mut found: u64 = 0;
    let mut raw = 0;
    while let Ok(priority) = Priority::new(raw) {
        found = check_queue(core, priority, found, expected)?;
        raw = raw.saturating_add(1);
    }
    ensure(found == expected, 16, core.root())
}

/// Checks the queue of one priority: a ring for each group (rules 16 and 28). `found`
/// Threads were in the queues before, and the result includes those of this one.
fn check_queue(
    core: &Core,
    priority: Priority,
    mut found: u64,
    expected: u64,
) -> Result<u64, Violation> {
    let queues = core.threads().queues();
    let mut is_empty = true;
    let mut next = Some(Group::FIRST);
    while let Some(group) = next {
        let first = queues.first(core.mem(), priority, group);
        let is_marked = queues.filled(priority).contains(group);
        ensure(is_marked == first.is_some(), 28, core.root())?;
        if let Some(first) = first {
            is_empty = false;
            found = check_group(core, priority, group, first, found, expected)?;
        }
        next = group.next();
    }
    ensure(queues.is_marked(priority) != is_empty, 16, core.root())?;
    Ok(found)
}

/// Reports whether the ring of a group can have Threads that belong to another one: a
/// `set_share` is unfinished, or servers still have to be moved. If the share of a client
/// is used up, only a mark tells the kernel that there are servers to move. `first` is the
/// first Thread of the ring.
fn can_have_others(core: &Core, group: Group, first: PhysAddr) -> Result<bool, Violation> {
    let shares = core.threads().shares();
    match group.share() {
        None => Ok(false),
        Some((share, false)) => Ok(shares.is_unfinished(share)),
        Some((share, true)) => {
            let is_to_move = shares.is_to_move(share);
            let is_right = shares.covers(share) || is_to_move;
            ensure(is_right, 28, SlotAddr::in_container(first, 0))?;
            Ok(is_to_move)
        }
    }
}

/// Checks the ring of one group in a queue. `found` counts as in [`check_queue`].
fn check_group(
    core: &Core,
    priority: Priority,
    group: Group,
    first: PhysAddr,
    mut found: u64,
    expected: u64,
) -> Result<u64, Violation> {
    let (lowest, end) = core.threads().queues().tickets();
    let has_others = can_have_others(core, group, first)?;
    let mut previous: Option<PhysAddr> = None;
    let mut last_ticket: Option<u64> = None;
    let mut thread = first;
    loop {
        let header = SlotAddr::in_container(thread, 0);
        // Every link is checked in both directions, so the walk can only come back to
        // where it started. No Thread can appear twice before that.
        ensure(found < expected, 16, header)?;
        found = found.saturating_add(1);
        let cap = covering(core, thread.raw());
        ensure(is_thread(cap, thread), 16, header)?;
        let place = thread::load_raw_place(core.mem(), thread);
        ensure(place.state == 1, 16, header)?;
        ensure(place.priority == priority.get(), 16, header)?;
        if previous.is_some() {
            ensure(place.previous == encode_address(previous), 16, header)?;
        }
        let stored = queue::load_raw_ticket(core.mem(), thread);
        ensure(stored.group == group.stored(), 28, header)?;
        let belongs_here = core.threads().group_of(core.mem(), thread) == group;
        ensure(belongs_here || has_others, 28, header)?;
        ensure(lowest <= stored.ticket && stored.ticket < end, 28, header)?;
        // `None` is less than any ticket.
        ensure(last_ticket < Some(stored.ticket), 28, header)?;
        last_ticket = Some(stored.ticket);
        previous = Some(thread);
        ensure(place.next != 0, 16, header)?;
        let next = linked(place.next).unwrap_or(first);
        if next == first {
            break;
        }
        thread = next;
    }
    let last = thread::load_raw_place(core.mem(), first).previous;
    let header = SlotAddr::in_container(first, 0);
    ensure(last == encode_address(previous), 16, header)?;
    Ok(found)
}

/// Checks every Endpoint, Notification and Reply, and that together they hold the
/// Threads that wait there or use them, each once (rules 15, 17 and 18).
fn check_waiting(core: &Core, expected: Threads) -> Result<(), Violation> {
    let mut waiting: u64 = 0;
    let mut connected: u64 = 0;
    let mut receivers: u64 = 0;
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        match cap {
            Cap::Endpoint { object, .. } if is_first_for_object(core, at, cap) => {
                ensure_unused(core, object)?;
                for ring in [Ring::Endpoint, Ring::Callers] {
                    waiting = check_ring(core, object, ring, waiting, expected.waiting)?;
                }
            }
            Cap::Notification { object, .. } if is_first_for_object(core, at, cap) => {
                ensure_unused(core, object)?;
                let is_empty = message::load_raw_waiting(core.mem(), object) == 0;
                let has_bits = message::load_bits(core.mem(), object) != 0;
                ensure(is_empty || !has_bits, 17, SlotAddr::new(object))?;
                if let Some(names) = receiver_names(core, object) {
                    let place = SlotAddr::new(object);
                    ensure(names == encode_address(Some(object)), 18, place)?;
                    receivers = receivers.saturating_add(1);
                } else {
                    let ring = Ring::Notification;
                    waiting = check_ring(core, object, ring, waiting, expected.waiting)?;
                }
            }
            Cap::Dying { container, .. }
                if matches!(container, Container::Endpoint | Container::Notification) =>
            {
                let is_notification = container == Container::Notification;
                let object = at.slot.address();
                // A Notification with a receiver is finished at once.
                let has_receiver = is_notification && receiver_names(core, object).is_some();
                ensure(!has_receiver, 18, at.slot)?;
                let ring = if is_notification {
                    Ring::Notification
                } else {
                    Ring::DyingEndpoint
                };
                waiting = check_ring(core, object, ring, waiting, expected.waiting)?;
            }
            Cap::Reply { object } if is_first_for_object(core, at, cap) => {
                ensure_unused(core, object)?;
                let is_connected = check_reply(core, object)?;
                connected = connected.saturating_add(u64::from(is_connected));
            }
            _ => {}
        }
        place = next_position(core, at)?;
    }
    // Every Thread that was found names the object where it was found. So if the
    // numbers are equal, no Thread names an object that does not hold it.
    ensure(waiting == expected.waiting, 17, core.root())?;
    ensure(connected == expected.connected, 18, core.root())?;
    ensure(receivers == expected.receivers, 18, core.root())
}

/// Returns which Notification the first Thread at a Notification names as its
/// receiver, as it is stored. `None` if that is no live Thread that waits to receive,
/// or if it names none. Then the word must lead to a queue.
fn receiver_names(core: &Core, notification: PhysAddr) -> Option<u64> {
    let thread = linked(message::load_raw_waiting(core.mem(), notification))?;
    if !is_thread(covering(core, thread.raw()), thread)
        || thread::load_state(core.mem(), thread) != State::Receiving
    {
        return None;
    }
    let names = message::load_raw_wait(core.mem(), thread).notification;
    (names != 0).then_some(names)
}

/// Checks that the bytes that a live Endpoint, Notification or Reply does not use
/// are zero (rule 15). All of them use the last two words.
fn ensure_unused(core: &Core, object: PhysAddr) -> Result<(), Violation> {
    ensure(core.mem().is_zero(object, 48), 15, SlotAddr::new(object))
}

/// Reads the last word of an Endpoint, Notification or Reply, as it is stored.
fn last_word(core: &Core, object: PhysAddr) -> u64 {
    message::load_bits(core.mem(), object)
}

/// The rings of Threads that rule 17 is about. They differ in who can be there.
#[derive(Clone, Copy)]
enum Ring {
    /// The queue of a live Endpoint: only senders or only receivers.
    Endpoint,
    /// The list of callers of a live Endpoint: Threads that wait for an answer.
    Callers,
    /// The queue of a dying Endpoint: as [`Ring::Endpoint`], and then the callers.
    DyingEndpoint,
    /// The queue of a Notification, live or dying.
    Notification,
}

/// Checks a queue or list of callers of an Endpoint or Notification (rule 17).
/// `found` Threads were in such rings before, and the result includes those of
/// this one. No more than `expected` can be.
fn check_ring(
    core: &Core,
    object: PhysAddr,
    ring: Ring,
    mut found: u64,
    expected: u64,
) -> Result<u64, Violation> {
    let place = SlotAddr::new(object);
    let start = match ring {
        Ring::Callers => last_word(core, object),
        Ring::Endpoint | Ring::DyingEndpoint | Ring::Notification => {
            message::load_raw_waiting(core.mem(), object)
        }
    };
    let Some(first) = linked(start) else {
        return Ok(found);
    };
    let mut previous: Option<PhysAddr> = None;
    let mut thread = first;
    loop {
        // Every link is checked in both directions, so the walk can only come back
        // to where it started. No Thread can appear twice before that.
        ensure(found < expected, 17, place)?;
        found = found.saturating_add(1);
        let cap = covering(core, thread.raw());
        ensure(is_thread(cap, thread), 17, place)?;
        let header = SlotAddr::in_container(thread, 0);
        let names = message::load_raw_wait(core.mem(), thread).place;
        ensure(names == encode_address(Some(object)), 17, header)?;
        let fits = fits_in_ring(core, ring, first, previous, thread);
        ensure(fits, 17, header)?;
        let links = thread::load_raw_place(core.mem(), thread);
        if previous.is_some() {
            ensure(links.previous == encode_address(previous), 17, header)?;
        }
        previous = Some(thread);
        ensure(links.next != 0, 17, header)?;
        let next = linked(links.next).unwrap_or(first);
        if next == first {
            break;
        }
        thread = next;
    }
    let last = thread::load_raw_place(core.mem(), first).previous;
    ensure(last == encode_address(previous), 17, place)?;
    Ok(found)
}

/// Reports whether a Thread waits for what the ring is there for: a signal at a
/// Notification, an answer in a list of callers, and in the queue of an Endpoint the
/// same as the `first` Thread there, either to send or to receive. `previous` is the
/// Thread before it, unless it is the first one.
fn fits_in_ring(
    core: &Core,
    ring: Ring,
    first: PhysAddr,
    previous: Option<PhysAddr>,
    thread: PhysAddr,
) -> bool {
    let state = thread::load_state(core.mem(), thread);
    let first = thread::load_state(core.mem(), first);
    let is_like_first = state != State::AwaitingSignal && is_sender(state) == is_sender(first);
    let is_behind_caller = match previous {
        Some(previous) => is_caller(thread::load_state(core.mem(), previous)),
        None => false,
    };
    match ring {
        Ring::Notification => state == State::AwaitingSignal,
        Ring::Callers => is_caller(state),
        Ring::Endpoint => !is_caller(state) && is_like_first,
        // Behind the first caller, there are only callers.
        Ring::DyingEndpoint => is_caller(state) || (!is_behind_caller && is_like_first),
    }
}

/// Checks that the Thread that a Reply names, if any, is live and names it back
/// (rule 18). Returns whether there is one.
fn check_reply(core: &Core, reply: PhysAddr) -> Result<bool, Violation> {
    let place = SlotAddr::new(reply);
    let Some(thread) = linked(message::load_raw_waiting(core.mem(), reply)) else {
        return Ok(false);
    };
    let cap = covering(core, thread.raw());
    ensure(is_thread(cap, thread), 18, place)?;
    let names = message::load_raw_wait(core.mem(), thread).reply;
    ensure(names == encode_address(Some(reply)), 18, place)?;
    Ok(true)
}

/// Returns the address in a link as it is stored, whether or not anything can be
/// there.
fn linked(stored: u64) -> Option<PhysAddr> {
    Some(PhysAddr::new(stored.checked_sub(1)?))
}

/// Returns the capability for the smallest object that contains an address, or
/// the header if the object is dying. `None` if no object in the tree does.
///
/// In a tree that has passed [`check_tree`], each step leads to a later slot of
/// the walk through that tree, so the loop ends.
fn covering(core: &Core, address: u64) -> Option<Cap> {
    let mut found = None;
    let mut next = core.first_child(core.root());
    while let Some(slot) = next {
        let cap = core.cap(slot);
        let is_inside = match extent(cap, slot) {
            Some(object) => object.start <= address && address < object.end(),
            None => false,
        };
        if is_inside {
            found = Some(cap);
            // Only an Untyped has smaller objects inside. The children of any
            // other capability are copies of it.
            next = match cap {
                Cap::Untyped { .. } => core.first_child(slot),
                _ => None,
            };
        } else {
            next = core.next_sibling(slot);
        }
    }
    found
}

/// Checks the tables of all address spaces, also those of devices, and every capability
/// that is mapped (rules 6, 19, 20, 21 and 30).
fn check_tables(core: &Core) -> Result<(), Violation> {
    // First what each capability says by itself. Going down from the top tables
    // then finds what depends on the way there.
    check_mapped_objects(core)?;
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        if let Cap::AddressSpace { object } = cap
            && is_first_for_object(core, at, cap)
        {
            check_kernel_half(core, object)?;
            check_below(core, object, Reader::Processor)?;
        }
        if let Cap::DeviceSpace { object } = cap
            && is_first_for_object(core, at, cap)
        {
            check_end_of_device_space(core, object)?;
            check_below(core, object, Reader::Iommu)?;
        }
        place = next_position(core, at)?;
    }
    Ok(())
}

/// Checks each PageTable, each AddressSpace, each DeviceSpace and each mapping without
/// looking at where the entries lead (rules 6, 19 and 30).
fn check_mapped_objects(core: &Core) -> Result<(), Violation> {
    let mut place = first_position(core);
    while let Some(at) = place {
        let cap = core.cap(at.slot);
        match cap {
            Cap::PageTable { object, .. } => {
                check_no_boot_entry(core, object, ENTRIES)?;
                check_page_table(core, at.slot, object)?;
            }
            // Boot makes its AddressSpace outside every Untyped.
            Cap::AddressSpace { object } if matches!(core.cap(at.parent), Cap::Untyped { .. }) => {
                check_no_boot_entry(core, object, PROGRAM_ENTRIES)?;
            }
            // Boot makes no tables for devices.
            Cap::DeviceSpace { object } => check_no_boot_entry(core, object, ENTRIES)?,
            _ => {}
        }
        if let Some(entry) = cap.mapped() {
            check_mapping(core, at.slot, entry)?;
        }
        place = next_position(core, at)?;
    }
    Ok(())
}

/// What an entry of a table leads to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Nothing: the entry is empty.
    Nothing,
    /// Something that boot made without a capability.
    MadeAtBoot,
    /// The Page of a capability, for this reader.
    Page(Reader),
    /// The PageTable of a capability, for the processor.
    PageTable,
    /// The same for an IOMMU. The entry says that it is in a table of this level.
    DevicePageTable(Level),
}

impl Target {
    /// Returns who reads an entry that leads here. `None` if it does not say.
    const fn reader(self) -> Option<Reader> {
        match self {
            Self::Nothing => None,
            Self::MadeAtBoot | Self::PageTable => Some(Reader::Processor),
            Self::Page(reader) => Some(reader),
            Self::DevicePageTable(_) => Some(Reader::Iommu),
        }
    }
}

/// Checks an entry for programs or devices, its back link and the capability that it
/// belongs to against each other (rule 6). One for devices also has the right form (rule
/// 19), and maps only RAM (rule 30). Returns what it leads to.
fn check_entry(core: &Core, entry: PhysAddr) -> Result<Target, Violation> {
    let format = &core.machine().tables;
    let value = core.mem().read_entry(entry);
    let link = paging::load_back_link(core.mem(), entry);
    let place = SlotAddr::new(entry);
    let Some(slot) = link.checked_sub(1) else {
        // The processor can still set its bits in an entry that was cleared a
        // moment ago. They mean nothing there.
        ensure(format.same_entry(value, 0), 6, place)?;
        return Ok(Target::Nothing);
    };
    if link == MADE_AT_BOOT {
        ensure(!format.same_entry(value, 0), 6, place)?;
        return Ok(Target::MadeAtBoot);
    }
    let slot = SlotAddr::new(PhysAddr::new(slot));
    ensure(ensure_readable(core, slot, place).is_ok(), 6, place)?;
    ensure(ensure_reaches_root(core, slot).is_ok(), 6, place)?;
    let cap = core.cap(slot);
    ensure(cap.mapped() == Some(entry), 6, place)?;
    if let Some(mapping) = cap.mapping()
        && mapping.reader == Reader::Iommu
    {
        return check_device_entry(core, entry, value, cap);
    }
    match cap {
        Cap::Page {
            object,
            rights,
            device,
            ..
        } => {
            ensure(maps_page(core, value, object, rights, device), 6, place)?;
            Ok(Target::Page(Reader::Processor))
        }
        Cap::PageTable { object, .. } => {
            let expected = format.table_entry(object);
            ensure(format.same_entry(value, expected), 6, place)?;
            Ok(Target::PageTable)
        }
        _ => Err(Violation {
            rule: 6,
            place: entry,
        }),
    }
}

/// Checks an entry for an IOMMU that belongs to `cap` (rules 6, 19 and 30). Returns what it
/// leads to. An IOMMU changes no entry, so every bit counts.
fn check_device_entry(
    core: &Core,
    entry: PhysAddr,
    value: u64,
    cap: Cap,
) -> Result<Target, Violation> {
    let format = &core.machine().device_tables;
    let place = SlotAddr::new(entry);
    match cap {
        Cap::Page {
            object,
            rights,
            device,
            ..
        } => {
            ensure(!device, 30, place)?;
            ensure(target(value) == object, 6, place)?;
            let bits = value ^ object.raw();
            let has_form = bits | format.read | format.write
                == format.page | format.read | format.write
                && bits & format.read != 0;
            ensure(has_form, 19, place)?;
            let is_allowed = rights.read && (rights.write || bits & format.write == 0);
            ensure(is_allowed, 6, place)?;
            Ok(Target::Page(Reader::Iommu))
        }
        Cap::PageTable { object, .. } => {
            ensure(target(value) == object, 6, place)?;
            for (level, bits) in [Level::Two, Level::Three, Level::Four]
                .into_iter()
                .zip(format.tables)
            {
                if value == object.raw() | bits {
                    return Ok(Target::DevicePageTable(level));
                }
            }
            Err(Violation {
                rule: 19,
                place: entry,
            })
        }
        _ => Err(Violation {
            rule: 6,
            place: entry,
        }),
    }
}

/// Reports whether an entry maps the Page at `page` in a way for its kind of
/// memory, and allows no more than `rights`. Device memory has two ways, and RAM one.
fn maps_page(core: &Core, value: u64, page: PhysAddr, rights: Rights, device: bool) -> bool {
    let format = &core.machine().tables;
    let mut found = false;
    for (write, extra) in [(false, false), (true, false), (false, true), (true, true)] {
        let read = true;
        let access = Rights { read, write, extra };
        let is_allowed = (rights.read || !access.read)
            && (rights.write || !access.write)
            && (rights.extra || !access.extra);
        let entry = format.page_entry(page, access, false);
        let fits = if device {
            format.same_entry(value, entry | format.device)
                || format.same_entry(value, entry | format.combine)
        } else {
            format.same_entry(value, entry)
        };
        found |= is_allowed && fits;
    }
    found
}

/// Checks all entries of a PageTable that has a capability (rule 6), and that they
/// lead only to Pages or only to PageTables, for one reader and from one level (rule 19).
fn check_page_table(core: &Core, slot: SlotAddr, table: PhysAddr) -> Result<(), Violation> {
    let mut first = Target::Nothing;
    let mut index = 0;
    while index < ENTRIES {
        let found = check_entry(core, paging::entry_at(table, index))?;
        // `Target` says all that must be the same. Entries made at boot are only in tables
        // without a capability, which `check_no_boot_entry` checks.
        if first == Target::Nothing {
            first = found;
        }
        ensure(found == Target::Nothing || found == first, 19, slot)?;
        index = index.saturating_add(1);
    }
    Ok(())
}

/// Checks that nothing is mapped in a DeviceSpace from 512 GiB on (rule 30). That is
/// everything after its first entry.
fn check_end_of_device_space(core: &Core, top: PhysAddr) -> Result<(), Violation> {
    let mut index = 1;
    while index < ENTRIES {
        let entry = paging::entry_at(top, index);
        let is_empty =
            core.mem().read_entry(entry) == 0 && paging::load_back_link(core.mem(), entry) == 0;
        ensure(is_empty, 30, SlotAddr::new(entry))?;
        index = index.saturating_add(1);
    }
    Ok(())
}

/// Fails with rule 6 if one of the first `entries` entries of a table that boot
/// did not make is marked as made at boot.
fn check_no_boot_entry(core: &Core, table: PhysAddr, entries: u64) -> Result<(), Violation> {
    let mut index = 0;
    while index < entries {
        let entry = paging::entry_at(table, index);
        let is_boots = paging::load_back_link(core.mem(), entry) == MADE_AT_BOOT;
        ensure(!is_boots, 6, SlotAddr::new(entry))?;
        index = index.saturating_add(1);
    }
    Ok(())
}

/// Checks the entries for the kernel in an AddressSpace (rule 20).
fn check_kernel_half(core: &Core, top: PhysAddr) -> Result<(), Violation> {
    let format = &core.machine().tables;
    for (index, position) in (PROGRAM_ENTRIES..ENTRIES).zip(256..) {
        let entry = paging::entry_at(top, index);
        let value = core.mem().read_entry(entry);
        let expected = format.kernel_entry(position);
        let is_equal = format.same_entry(value, expected);
        let is_right = is_equal && paging::load_back_link(core.mem(), entry) == 0;
        ensure(is_right, 20, SlotAddr::new(entry))?;
    }
    Ok(())
}

/// Goes down from an AddressSpace or DeviceSpace through every table, also those that boot
/// made, and checks what each entry leads to, and that it has the form for `reader` (rules
/// 6, 19 and 21). For a device, also checks the address of each Page (rule 30).
fn check_below(core: &Core, top: PhysAddr, reader: Reader) -> Result<(), Violation> {
    let mut tables = Walk::new(top);
    while let Some((entry, level)) = tables.entry() {
        let value = core.mem().read_entry(entry);
        let place = SlotAddr::new(entry);
        let is_last = level == Level::One;
        let found = check_entry(core, entry)?;
        if found == Target::Nothing {
            tables.skip();
            continue;
        }
        ensure(found.reader() == Some(reader), 19, place)?;
        match found {
            Target::Nothing => {}
            Target::MadeAtBoot => check_boot_target(core, entry, value, is_last)?,
            Target::Page(_) => ensure(is_last, 19, place)?,
            Target::PageTable => ensure(!is_last, 19, place)?,
            Target::DevicePageTable(named) => ensure(named == level, 19, place)?,
        }
        if reader == Reader::Iommu && is_last {
            let can_be_used = match ProgramAddr::new(tables.address()) {
                Ok(address) => !is_refused(address),
                Err(_) => false,
            };
            ensure(can_be_used, 30, place)?;
        }
        if is_last {
            tables.skip();
        } else {
            tables.enter(target(value));
        }
    }
    Ok(())
}

/// Checks the Page or PageTable that boot made and that an entry leads to. A
/// PageTable must have the format of one (rule 19). Neither may overlap anything
/// in the tree (rule 21).
fn check_boot_target(
    core: &Core,
    entry: PhysAddr,
    value: u64,
    is_page: bool,
) -> Result<(), Violation> {
    let place = SlotAddr::new(entry);
    let object = target(value);
    let size = if is_page {
        SizeBits::PAGE
    } else {
        let format = &core.machine().tables;
        ensure(
            format.same_entry(value, format.table_entry(object)),
            19,
            place,
        )?;
        // The walk is about to read it.
        let is_whole = object.is_aligned(SizeBits::TABLE)
            && in_ram(core, object.raw(), SizeBits::TABLE.bytes());
        ensure(is_whole, 21, place)?;
        SizeBits::TABLE
    };
    ensure(is_apart(core, object.raw(), size), 21, place)
}

/// Reports whether no object in the tree shares a byte with this RAM. Everything
/// lies inside a child of the root or is one, so those are enough.
fn is_apart(core: &Core, start: u64, size: SizeBits) -> bool {
    let end = start.saturating_add(size.bytes());
    let mut next = core.first_child(core.root());
    while let Some(slot) = next {
        if let Some(object) = extent(core.cap(slot), slot)
            && object.start < end
            && start < object.end()
        {
            return false;
        }
        next = core.next_sibling(slot);
    }
    true
}

/// Checks a capability that records the mapping `entry`: that this is an entry for
/// programs in a table that is live or that boot made, and that it belongs to
/// this capability (rule 6).
fn check_mapping(core: &Core, slot: SlotAddr, entry: PhysAddr) -> Result<(), Violation> {
    let table = entry.align_down(SizeBits::TABLE);
    let offset = entry.raw().saturating_sub(table.raw());
    ensure(offset < LINKS, 6, slot)?;
    ensure(in_ram(core, table.raw(), SizeBits::TABLE.bytes()), 6, slot)?;
    let is_in_table = match covering(core, table.raw()) {
        Some(Cap::PageTable { object, .. }) => object == table,
        Some(Cap::AddressSpace { object }) => {
            object == table && offset < PROGRAM_ENTRIES.saturating_mul(8)
        }
        Some(Cap::DeviceSpace { object }) => object == table,
        Some(_) => false,
        // By rule 21, what boot made is apart from everything in the tree.
        None => true,
    };
    ensure(is_in_table, 6, slot)?;
    let link = paging::load_back_link(core.mem(), entry);
    ensure(link == encode_link(Some(slot)), 6, slot)?;
    let _target = check_entry(core, entry)?;
    Ok(())
}

/// Checks that the RAM which the kernel has taken for the IOMMUs belongs to no object (rule
/// 21).
fn check_iommu_ram(core: &Core) -> Result<(), Violation> {
    let Some(iommu) = &core.machine().iommu else {
        return Ok(());
    };
    for piece in iommu.ram.iter().flatten() {
        let end = piece.start.raw().saturating_add(piece.len);
        let mut next = core.first_child(core.root());
        while let Some(slot) = next {
            if let Some(object) = extent(core.cap(slot), slot) {
                let is_apart = end <= object.start || object.end() <= piece.start.raw();
                ensure(is_apart, 21, slot)?;
            }
            next = core.next_sibling(slot);
        }
    }
    Ok(())
}

/// Checks that no device memory overlaps RAM that the kernel can reach (rule 24).
fn check_device_memory(core: &Core) -> Result<(), Violation> {
    let mut place = first_position(core);
    while let Some(at) = place {
        if let Some(object) = extent(core.cap(at.slot), at.slot)
            && object.device == Some(true)
        {
            let mut index = 0;
            while let Some((ram, ram_len)) = core.mem().block_range(index) {
                let ram_end = ram.raw().saturating_add(ram_len);
                let is_apart = object.end() <= ram.raw() || ram_end <= object.start;
                ensure(is_apart, 24, at.slot)?;
                index = index.saturating_add(1);
            }
        }
        place = next_position(core, at)?;
    }
    Ok(())
}

/// Checks the kernel's table for the connections of interrupts, if boot has made
/// one (rule 25).
fn check_connections(core: &Core) -> Result<(), Violation> {
    let Some(table) = core.devices().table() else {
        return Ok(());
    };
    let own = SlotAddr::in_container(table, 1);
    let expected = Cap::CapTable {
        object: table,
        size: SizeBits::CONNECTIONS,
    };
    let is_whole = in_ram(core, table.raw(), SizeBits::CONNECTIONS.bytes());
    ensure(is_whole && core.cap(own) == expected, 25, own)?;
    let mut place = first_position(core);
    while let Some(at) = place {
        let names_table = same_object(core.cap(at.slot), expected);
        ensure(!names_table || at.slot == own, 25, at.slot)?;
        place = next_position(core, at)?;
    }
    let mut index = 2;
    while index <= slot_count(Container::CapTable(SizeBits::CONNECTIONS)) {
        let slot = SlotAddr::in_container(table, index);
        let can_signal = match core.cap(slot) {
            Cap::Empty => true,
            Cap::Notification { rights, .. } => rights.write,
            _ => false,
        };
        ensure(can_signal, 25, slot)?;
        index = index.saturating_add(1);
    }
    Ok(())
}

/// Checks the kernel's list of connected devices (rule 30).
fn check_connected_devices(core: &Core) -> Result<(), Violation> {
    let list = core.connections();
    let Some(table) = list.table() else {
        let is_empty = list.places.iter().all(Option::is_none);
        let is_unused = list.owners.iter().all(Option::is_none);
        let is_right = is_empty && is_unused && core.machine().iommu.is_none();
        return ensure(is_right, 30, core.root());
    };
    let own = SlotAddr::in_container(table, 1);
    let expected = Cap::CapTable {
        object: table,
        size: SizeBits::CONNECTED_DEVICES,
    };
    let is_whole = in_ram(core, table.raw(), SizeBits::CONNECTED_DEVICES.bytes());
    ensure(is_whole && core.cap(own) == expected, 30, own)?;
    let mut place = first_position(core);
    while let Some(at) = place {
        let names_table = same_object(core.cap(at.slot), expected);
        ensure(!names_table || at.slot == own, 30, at.slot)?;
        place = next_position(core, at)?;
    }
    let iommu = core.machine().iommu;
    let mut rest = list.places.as_slice();
    let mut connection = 0;
    while let Some((place, others)) = rest.split_first() {
        let slot = list.slot(connection).unwrap_or(own);
        let is_right = match core.cap(slot) {
            // `revoke` may have emptied it a moment ago.
            Cap::Empty => place.is_none() || core.has_iommu_work(),
            Cap::DeviceSpace { .. } => place.is_some(),
            _ => false,
        };
        let is_refused = place.is_some_and(|place| iommu.is_some_and(|iommu| iommu.refuses(place)));
        let is_double = place.is_some() && others.contains(place);
        ensure(is_right && !is_refused && !is_double, 30, slot)?;
        rest = others;
        connection = connection.saturating_add(1);
    }
    // The table has more slots than there can be connections.
    let mut index = u64::from(connection).saturating_add(2);
    while index <= slot_count(Container::CapTable(SizeBits::CONNECTED_DEVICES)) {
        let slot = SlotAddr::in_container(table, index);
        ensure(core.cap(slot) == Cap::Empty, 30, slot)?;
        index = index.saturating_add(1);
    }
    for owner in list.owners.iter().flatten() {
        let place = list.places.get(usize::from(*owner));
        ensure(place.is_some_and(Option::is_some), 30, own)?;
    }
    Ok(())
}

/// Checks that the IOMMUs were told everything about connections, or that the flag says that
/// something is left to tell (rule 22).
fn check_told(core: &Core) -> Result<(), Violation> {
    let list = core.connections();
    let knows_all = list.told == core.connected_devices()
        && list.told_owners == list.owners
        && list.block.is_none();
    ensure(knows_all || core.has_iommu_work(), 22, core.root())
}

#[cfg(test)]
mod tests {
    //! Each test breaks one rule on purpose, because a checker that never
    //! complains would go unnoticed.

    use core::num::NonZeroU32;

    use super::*;
    use crate::boot::Block;
    use crate::calls::handle;
    use crate::cap::Mapping;
    use crate::iommu::connections::Connections;
    use crate::machine::Machine;
    use crate::mem::Window;
    use crate::mem::testing::{with_blocks, with_window};
    use crate::message::{Wait, start_wait};
    use crate::ops::{Budget, Count, Progress};
    use crate::share::Amount;
    use crate::slot::{Link, clear_slot, store_cap, store_link, store_used};
    use crate::testing::{
        BOOT_TABLES, DEVICES, INTERRUPTS, IOMMU, MACHINE, PORTS, Program, RAM, REFUSED, SHARES,
        steps, with_iommu, with_program, with_program_on,
    };

    const START: u64 = 0x10_0000;

    /// Two Endpoints, a copy of the second one, two CapTables and a Page, all
    /// made from one Untyped.
    struct Scene {
        core: Core,
        table: SlotAddr,
        untyped: SlotAddr,
        first: SlotAddr,
        second: SlotAddr,
        copy: SlotAddr,
        tables: [SlotAddr; 2],
        page: SlotAddr,
        empty: SlotAddr,
    }

    impl Scene {
        fn rule(&self) -> Option<u8> {
            check_all(&self.core).err().map(|violation| violation.rule)
        }
    }

    fn retype(core: &mut Core, table: SlotAddr, kind: ObjectType, first: u64, count: u64) {
        let source = core.slot(table, 2).unwrap();
        let target = core
            .slots(table, first, Count::new(count).unwrap())
            .unwrap();
        let mut budget = Budget::new(NonZeroU32::MAX);
        while core.retype(source, kind, target, &mut budget) != Ok(Progress::Done) {}
    }

    /// Runs `test` on a scene that breaks no rule.
    fn with_scene(test: impl FnOnce(Scene)) {
        with_window(START, 8, |mem| with_scene_in(mem, test));
    }

    /// Runs `test` on a scene whose Untyped lies in another block of RAM than the
    /// table. Between them are a hole of 4 KiB and two blocks that touch.
    fn with_scattered_scene(test: impl FnOnce(Scene)) {
        let layout = [
            (START, 1),
            (START + 0x4000, 4),
            (START + 0x2000, 1),
            (START + 0x3000, 1),
        ];
        with_blocks(&layout, |mem| with_scene_in(mem, test));
    }

    /// Runs `test` on a scene in `mem`, which covers the first 4 KiB from `START`
    /// on and the 16 KiB from `START + 0x4000` on.
    fn with_scene_in(mem: Window, test: impl FnOnce(Scene)) {
        let mut core = Core::new(mem, PhysAddr::new(START), MACHINE);
        let table = core.boot_table(PhysAddr::new(START + 0x400), SizeBits::new(10).unwrap());
        let untyped = core.slot(table, 2).unwrap();
        let size = SizeBits::new(14).unwrap();
        core.boot_untyped(untyped, PhysAddr::new(START + 0x4000), size, false);
        let small = SizeBits::new(8).unwrap();
        retype(&mut core, table, ObjectType::Endpoint, 3, 2);
        retype(&mut core, table, ObjectType::CapTable(small), 6, 2);
        retype(&mut core, table, ObjectType::Page, 8, 1);
        let at = |index| core.slot(table, index).unwrap();
        let (second, copy) = (at(4), at(5));
        let scene = Scene {
            table,
            untyped,
            first: at(3),
            second,
            copy,
            tables: [at(6), at(7)],
            page: at(8),
            empty: at(9),
            core,
        };
        let mut scene = scene;
        let read_only = Rights {
            read: true,
            ..Rights::NONE
        };
        scene.core.copy(second, copy, read_only, 0).unwrap();
        assert_eq!(scene.rule(), None);
        test(scene);
    }

    fn endpoint(object: PhysAddr, rights: Rights, badge: u64) -> Cap {
        Cap::Endpoint {
            object,
            rights,
            badge,
        }
    }

    fn object(scene: &Scene, slot: SlotAddr) -> PhysAddr {
        scene.core.cap(slot).object().unwrap().0
    }

    #[test]
    fn rule_1_two_objects_in_one_place() {
        with_scene(|mut scene| {
            let object = object(&scene, scene.first);
            store_cap(scene.core.mem_mut(), scene.second, Cap::Reply { object });
            // The copy still names the old object, so remove it first.
            let copy = scene.copy;
            scene.core.delete(copy);
            assert_eq!(scene.rule(), Some(1));
        });
    }

    #[test]
    fn rule_3_free_ram_is_not_clear() {
        with_scene(|mut scene| {
            let last = PhysAddr::new(START + 0x7fff);
            scene.core.mem_mut().write_byte(last, 1);
            assert_eq!(scene.rule(), Some(3));
        });
    }

    #[test]
    fn rule_4_used_ends_before_a_child() {
        with_scene(|mut scene| {
            let untyped = scene.untyped;
            store_used(scene.core.mem_mut(), untyped, 64);
            assert_eq!(scene.rule(), Some(4));
        });
    }

    #[test]
    fn rule_4_a_child_starts_before_its_parent() {
        with_scene(|mut scene| {
            // The RAM before the Untyped belongs to the window too.
            let object = PhysAddr::new(START + 0x2000);
            let cap = Cap::PageTable {
                object,
                mapped: None,
            };
            store_cap(scene.core.mem_mut(), scene.first, cap);
            assert_eq!(scene.rule(), Some(4));
        });
    }

    #[test]
    fn rule_7_a_kernel_object_in_device_memory() {
        with_scene(|mut scene| {
            let Cap::Untyped {
                start, size, used, ..
            } = scene.core.cap(scene.untyped)
            else {
                panic!("the scene has an Untyped here");
            };
            let cap = Cap::Untyped {
                start,
                size,
                used,
                device: true,
            };
            store_cap(scene.core.mem_mut(), scene.untyped, cap);
            assert_eq!(scene.rule(), Some(7));
        });
    }

    #[test]
    fn rule_7_a_copy_changes_its_kind_of_memory() {
        with_scene(|mut scene| {
            let (page, empty) = (scene.page, scene.empty);
            scene.core.copy(page, empty, Rights::ALL, 0).unwrap();
            let cap = Cap::Page {
                object: object(&scene, page),
                rights: Rights::ALL,
                device: true,
                mapped: None,
            };
            store_cap(scene.core.mem_mut(), empty, cap);
            assert_eq!(scene.rule(), Some(7));
        });
    }

    #[test]
    fn rule_7_a_page_changes_its_kind_of_memory() {
        with_scene(|mut scene| {
            let cap = Cap::Page {
                object: object(&scene, scene.page),
                rights: Rights::ALL,
                device: true,
                mapped: None,
            };
            store_cap(scene.core.mem_mut(), scene.page, cap);
            assert_eq!(scene.rule(), Some(7));
        });
    }

    #[test]
    fn rule_8_any_single_wrong_link() {
        for link in [Link::Prev, Link::Next, Link::FirstChild, Link::LastChild] {
            for wrong in [0, 1, 2] {
                with_scene(|mut scene| {
                    let to = [None, Some(scene.first), Some(scene.page)][wrong];
                    let slot = scene.second;
                    if crate::slot::load_link(scene.core.mem(), slot, link) != to {
                        store_link(scene.core.mem_mut(), slot, link, to);
                        assert_eq!(scene.rule(), Some(8), "{link:?} {to:?}");
                    }
                });
            }
        }
    }

    #[test]
    fn rule_8_the_root_is_changed() {
        with_scene(|mut scene| {
            let (root, first) = (scene.core.root(), scene.first);
            store_link(scene.core.mem_mut(), root, Link::Next, Some(first));
            assert_eq!(scene.rule(), Some(8));
            store_link(scene.core.mem_mut(), root, Link::Next, None);
            assert_eq!(scene.rule(), None);
            let object = PhysAddr::new(START);
            store_cap(scene.core.mem_mut(), root, Cap::Reply { object });
            assert_eq!(scene.rule(), Some(8));
        });
    }

    #[test]
    fn rule_8_a_link_out_of_the_ram() {
        with_scene(|mut scene| {
            let outside = SlotAddr::new(PhysAddr::new(0x40));
            store_link(
                scene.core.mem_mut(),
                scene.copy,
                Link::FirstChild,
                Some(outside),
            );
            store_link(
                scene.core.mem_mut(),
                scene.copy,
                Link::LastChild,
                Some(outside),
            );
            assert_eq!(scene.rule(), Some(8));
        });
    }

    #[test]
    fn rule_9_a_capability_outside_the_tree() {
        with_scene(|mut scene| {
            let cap = scene.core.cap(scene.first);
            store_cap(scene.core.mem_mut(), scene.empty, cap);
            assert_eq!(scene.rule(), Some(9));
        });
    }

    #[test]
    fn rule_9_a_slot_in_the_tree_that_no_container_holds() {
        with_scene(|mut scene| {
            // The Page becomes a place for a slot, which replaces a real one.
            let rogue = SlotAddr::new(object(&scene, scene.page));
            let cap = scene.core.cap(scene.first);
            let first = scene.first;
            let mem = scene.core.mem_mut();
            store_cap(mem, rogue, cap);
            crate::tree::replace(mem, first, rogue);
            clear_slot(mem, first);
            assert_eq!(scene.rule(), Some(9));
        });
    }

    #[test]
    fn rule_10_a_copy_names_another_object() {
        with_scene(|mut scene| {
            let other = endpoint(object(&scene, scene.first), Rights::NONE, 0);
            store_cap(scene.core.mem_mut(), scene.copy, other);
            assert_eq!(scene.rule(), Some(10));
        });
    }

    #[test]
    fn rule_11_children_out_of_order() {
        with_scene(|mut scene| {
            let copy = scene.copy;
            scene.core.delete(copy);
            let first = scene.core.cap(scene.first);
            let second = scene.core.cap(scene.second);
            store_cap(scene.core.mem_mut(), scene.first, second);
            store_cap(scene.core.mem_mut(), scene.second, first);
            assert_eq!(scene.rule(), Some(11));
        });
    }

    #[test]
    fn rule_12_a_copy_gains_a_right_or_changes_a_badge() {
        with_scene(|mut scene| {
            let object = object(&scene, scene.second);
            let source = endpoint(object, Rights::NONE, 7);
            store_cap(scene.core.mem_mut(), scene.second, source);
            store_cap(scene.core.mem_mut(), scene.copy, source);
            assert_eq!(scene.rule(), None);

            let write = Rights {
                write: true,
                ..Rights::NONE
            };
            store_cap(scene.core.mem_mut(), scene.copy, endpoint(object, write, 7));
            assert_eq!(scene.rule(), Some(12));

            let other_badge = endpoint(object, Rights::NONE, 8);
            store_cap(scene.core.mem_mut(), scene.copy, other_badge);
            assert_eq!(scene.rule(), Some(12));
        });
    }

    #[test]
    fn rule_12_each_right_counts_for_each_kind() {
        let none = Rights::NONE;
        let single = [
            Rights { read: true, ..none },
            Rights {
                write: true,
                ..none
            },
            Rights {
                extra: true,
                ..none
            },
        ];
        for gained in single {
            let object = PhysAddr::new(0);
            let kinds: [fn(PhysAddr, Rights) -> Cap; 3] = [
                |object, rights| endpoint(object, rights, 0),
                |object, rights| Cap::Notification {
                    object,
                    rights,
                    badge: 0,
                },
                |object, rights| Cap::Page {
                    object,
                    rights,
                    device: false,
                    mapped: None,
                },
            ];
            for cap in kinds {
                assert!(!no_more_power(cap(object, none), cap(object, gained)));
                assert!(no_more_power(cap(object, gained), cap(object, none)));
                assert!(no_more_power(cap(object, gained), cap(object, gained)));
            }
        }
    }

    #[test]
    fn rule_13_an_object_outside_the_ram() {
        with_scene(|mut scene| {
            let object = PhysAddr::new(START + 0x8000);
            let cap = Cap::PageTable {
                object,
                mapped: None,
            };
            store_cap(scene.core.mem_mut(), scene.page, cap);
            assert_eq!(scene.rule(), Some(13));
        });
    }

    #[test]
    fn rule_13_an_object_in_a_hole_or_in_two_blocks() {
        // In the hole, half in the hole, and in the two blocks that touch.
        for (offset, bits) in [(0x1000, 12), (0, 13), (0x2000, 13)] {
            with_scattered_scene(|mut scene| {
                let cap = Cap::CapTable {
                    object: PhysAddr::new(START + offset),
                    size: SizeBits::new(bits).unwrap(),
                };
                store_cap(scene.core.mem_mut(), scene.page, cap);
                assert_eq!(scene.rule(), Some(13));
            });
        }
    }

    #[test]
    fn rule_8_a_link_into_a_hole() {
        with_scattered_scene(|mut scene| {
            let hole = Some(SlotAddr::new(PhysAddr::new(START + 0x1000)));
            store_link(scene.core.mem_mut(), scene.copy, Link::FirstChild, hole);
            store_link(scene.core.mem_mut(), scene.copy, Link::LastChild, hole);
            assert_eq!(scene.rule(), Some(8));
        });
    }

    #[test]
    fn rule_13_an_object_at_an_impossible_address() {
        with_scene(|mut scene| {
            let object = PhysAddr::new(object(&scene, scene.page).raw() + 64);
            let cap = Cap::Page {
                object,
                rights: Rights::ALL,
                device: false,
                mapped: None,
            };
            store_cap(scene.core.mem_mut(), scene.page, cap);
            assert_eq!(scene.rule(), Some(13));
        });
    }

    #[test]
    fn rule_13_more_ram_used_than_there_is() {
        with_scene(|mut scene| {
            let untyped = scene.untyped;
            store_used(scene.core.mem_mut(), untyped, 0x4040);
            assert_eq!(scene.rule(), Some(13));
        });
    }

    #[test]
    fn rule_13_an_untyped_that_is_too_small() {
        with_scene(|mut scene| {
            let cap = Cap::Untyped {
                start: object(&scene, scene.first),
                size: SizeBits::new(5).unwrap(),
                used: 0,
                device: false,
            };
            store_cap(scene.core.mem_mut(), scene.first, cap);
            assert_eq!(scene.rule(), Some(13));
        });
    }

    #[test]
    fn rule_13_two_sizes_for_one_table() {
        with_scene(|mut scene| {
            let source = scene.tables[0];
            let empty = scene.empty;
            scene.core.copy(source, empty, Rights::ALL, 0).unwrap();
            assert_eq!(scene.rule(), None);
            let cap = Cap::CapTable {
                object: object(&scene, source),
                size: SizeBits::new(7).unwrap(),
            };
            store_cap(scene.core.mem_mut(), empty, cap);
            assert_eq!(scene.rule(), Some(13));
        });
    }

    #[test]
    fn rule_13_a_root_or_a_dying_header_in_an_ordinary_slot() {
        let dying = Cap::Dying {
            container: Container::Thread(ThreadSize::Small),
            position: 1,
            older: None,
            newer: None,
        };
        for wrong in [Cap::Root, dying] {
            with_scene(|mut scene| {
                store_cap(scene.core.mem_mut(), scene.empty, wrong);
                assert_eq!(scene.rule(), Some(13));
            });
        }
    }

    #[test]
    fn rule_14_a_dying_container_missing_from_the_list() {
        with_scene(|mut scene| {
            let headers = scene.tables.map(|slot| SlotAddr::new(object(&scene, slot)));
            for slot in scene.tables {
                scene.core.delete(slot);
            }
            assert_eq!(scene.rule(), None);
            store_link(scene.core.mem_mut(), headers[0], Link::Newer, None);
            assert_eq!(scene.rule(), Some(14));
            // The second entry is there again, but does not point back.
            let mem = scene.core.mem_mut();
            store_link(mem, headers[0], Link::Newer, Some(headers[1]));
            store_link(mem, headers[1], Link::Older, None);
            assert_eq!(scene.rule(), Some(14));
        });
    }

    #[test]
    fn rule_14_a_list_that_runs_in_a_circle() {
        with_scene(|mut scene| {
            let header = SlotAddr::new(object(&scene, scene.tables[0]));
            let slot = scene.tables[0];
            scene.core.delete(slot);
            store_link(scene.core.mem_mut(), header, Link::Newer, Some(header));
            assert_eq!(scene.rule(), Some(14));
        });
    }

    #[test]
    fn rule_15_an_empty_slot_or_a_live_header_is_not_clear() {
        with_scene(|mut scene| {
            let (empty, table) = (scene.empty, scene.table);
            store_link(scene.core.mem_mut(), empty, Link::Next, Some(table));
            assert_eq!(scene.rule(), Some(15));
            store_link(scene.core.mem_mut(), empty, Link::Next, None);
            assert_eq!(scene.rule(), None);

            let header = object(&scene, table);
            scene.core.mem_mut().write_byte(header, 1);
            assert_eq!(scene.rule(), Some(15));
        });
    }

    /// A program with two Threads that wait with priority 7 (slots 10 and 11), a
    /// PageTable of each level at 1 TiB (slots 12 to 14), a Page that is mapped
    /// there (slot 15), and one that is not (slot 16).
    fn with_mappings(test: impl FnOnce(Program)) {
        with_program(|mut program| {
            for index in [10, 11] {
                program.make_thread(index, 7);
                program.core.start(program.slot(index)).unwrap();
            }
            program.map_three_tables(1 << 40, 12);
            program.retype(ObjectType::Page, 2, 15);
            let page = program.slot(15);
            let access = Rights {
                extra: false,
                ..Rights::ALL
            };
            program.map_page(page, 1 << 40, access).unwrap();
            program.check_rules();
            test(program);
        });
    }

    fn mapped(program: &Program, index: u64) -> PhysAddr {
        program.core.cap(program.slot(index)).mapped().unwrap()
    }

    /// Changes one word of RAM, checks that this breaks `rule`, and undoes it.
    fn breaks(program: &mut Program, at: PhysAddr, value: u64, rule: u8) {
        let mem = program.core.mem_mut();
        let old = mem.read_word(at);
        assert_ne!(old, value, "the test would change nothing");
        mem.write_word(at, value);
        assert_eq!(program.broken_rule(), Some(rule), "{value:#x} at {at:?}");
        program.core.mem_mut().write_word(at, old);
        assert_eq!(program.broken_rule(), None);
    }

    /// Changes one word of RAM and checks that `rule` is broken then.
    fn breaks_anyway(program: &mut Program, at: PhysAddr, value: u64, rule: u8) {
        program.core.mem_mut().write_word(at, value);
        assert_eq!(program.broken_rule(), Some(rule), "{value:#x} at {at:?}");
    }

    /// Changes one word of RAM, checks that no rule is broken, and undoes it.
    fn changes_nothing(program: &mut Program, at: PhysAddr, value: u64) {
        let mem = program.core.mem_mut();
        let old = mem.read_word(at);
        assert_ne!(old, value, "the test would change nothing");
        mem.write_word(at, value);
        assert_eq!(program.broken_rule(), None, "{value:#x} at {at:?}");
        program.core.mem_mut().write_word(at, old);
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_an_entry_does_not_match_its_capability() {
        with_mappings(|mut program| {
            let entry = mapped(&program, 15);
            let format = MACHINE.tables;
            let (page, other) = (program.object(15), program.object(16));
            let entry_for = |page| format.page_entry(page, Rights::ALL, false);
            // Another Page, a wrong format, and nothing.
            breaks(&mut program, entry, entry_for(other), 6);
            breaks(&mut program, entry, page.raw() | 1, 6);
            breaks(&mut program, entry, 0, 6);
            // A PageTable that is not where the entry leads.
            let table = mapped(&program, 13);
            breaks(&mut program, table, format.table_entry(other), 6);
            // The bits that the processor sets mean nothing in an empty entry. Any
            // other bit does.
            let used = MACHINE.tables.set_by_processor;
            changes_nothing(&mut program, entry.plus(8), used);
            breaks(&mut program, entry.plus(8), used | 1, 6);
            // An entry without a back link in both kinds of table.
            breaks(&mut program, entry.plus(8), entry_for(page), 6);
            let top = program.object(3);
            breaks(&mut program, top.plus(8 * 9), format.table_entry(page), 6);
        });
    }

    #[test]
    fn rule_6_an_entry_allows_more_than_the_capability() {
        with_mappings(|mut program| {
            let page = program.slot(15);
            let write = 3;
            // The byte of the slot that holds the right to write.
            let at = page.address().plus(write);
            program.core.mem_mut().write_byte(at, 0);
            assert_eq!(program.broken_rule(), Some(6));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_a_back_link_names_the_wrong_slot() {
        with_mappings(|mut program| {
            let link = mapped(&program, 15).plus(LINKS);
            let slots = [16, 14, 10, 50].map(|index| program.slot(index));
            for slot in slots {
                breaks(&mut program, link, encode_link(Some(slot)), 6);
            }
            breaks(&mut program, link, 0, 6);
            // Outside the RAM, and in RAM that is no slot.
            breaks(&mut program, link, 0x40 + 1, 6);
            // Boot made no table that has a capability.
            breaks(&mut program, link, MADE_AT_BOOT, 6);
            // An empty entry in a table of boot.
            let empty = PhysAddr::new(BOOT_TABLES[3] + 80).plus(LINKS);
            breaks(&mut program, empty, MADE_AT_BOOT, 6);
            let unused = program.object(12).plus(LINKS + 80);
            breaks(&mut program, unused, MADE_AT_BOOT, 6);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_a_capability_records_the_wrong_entry() {
        with_mappings(|mut program| {
            let entry = mapped(&program, 15);
            let mapping = program.slot(16).address().plus(56);
            let object = program.object(16);
            let top = program.object(3);
            for wrong in [
                entry,
                entry.plus(8),
                // The back link, the Page itself, a table of boot, the kernel's
                // half, and outside the RAM.
                entry.plus(LINKS),
                object,
                PhysAddr::new(BOOT_TABLES[3] + 80),
                top.plus(300 * 8),
                PhysAddr::new(0x8000),
            ] {
                breaks(&mut program, mapping, encode_address(Some(wrong)), 6);
            }
            let mapping = program.slot(15).address().plus(56);
            breaks(&mut program, mapping, 0, 6);
        });
    }

    #[test]
    fn rule_6_a_page_stays_mapped_in_a_table_that_is_gone() {
        with_mappings(|mut program| {
            // The last table is finished, but the Page keeps its mapping.
            let mapping = encode_address(Some(mapped(&program, 15)));
            program.core.delete(program.slot(14));
            assert_eq!(program.broken_rule(), None);
            let at = program.slot(15).address().plus(56);
            program.core.mem_mut().write_word(at, mapping);
            assert_eq!(program.broken_rule(), Some(6));
        });
    }

    #[test]
    fn rule_10_a_page_table_has_a_copy() {
        with_mappings(|mut program| {
            program.retype(ObjectType::PageTable, 1, 20);
            let (table, copy) = (program.slot(20), program.slot(21));
            let cap = program.core.cap(table);
            store_cap(program.core.mem_mut(), copy, cap);
            crate::tree::insert(program.core.mem_mut(), table, None, copy);
            assert_eq!(program.broken_rule(), Some(10));
        });
    }

    #[test]
    fn rule_11_a_page_table_has_two_capabilities() {
        with_mappings(|mut program| {
            program.retype(ObjectType::PageTable, 1, 20);
            let (untyped, table, twin) = (program.slot(4), program.slot(20), program.slot(21));
            let cap = program.core.cap(table);
            store_cap(program.core.mem_mut(), twin, cap);
            crate::tree::insert(program.core.mem_mut(), untyped, Some(table), twin);
            assert_eq!(program.broken_rule(), Some(11));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_16_a_thread_with_impossible_fields() {
        with_mappings(|mut program| {
            let [first, second] = [10, 11].map(|index| program.object(index));
            let current = program.core.current().unwrap();
            let (state, priority, next, previous) = (256, 264, 272, 280);
            for (thread, field, value) in [
                (first, state, 10),
                (first, state, 0),
                (first, state, 2),
                (current, state, 0),
                (current, state, 1),
                (current, next, link(first)),
                (current, previous, link(first)),
                (current, priority, 64),
                (first, priority, 8),
                // A Ready Thread without a turn, and turns that are too long.
                (first, REST, 0),
                (first, REST, MACHINE.turn + 1),
                (current, REST, MACHINE.turn + 1),
                (first, next, 0),
                (first, next, link(first)),
                (first, next, link(current)),
                (first, next, 0x40 + 1),
                (first, previous, 0),
                (first, previous, link(first)),
                (second, previous, 0),
                (second, previous, link(second)),
                (second, next, 0),
                (second, next, link(second)),
            ] {
                breaks(&mut program, thread.plus(field), value, 16);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_13_a_thread_says_another_size_than_its_capability() {
        with_mappings(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Large), 2, 20);
            let [small, large, dying] = [10, 20, 21].map(|index| program.object(index));
            let source = program.slot(20);
            let copy = program.slot(22);
            program.core.copy(source, copy, Rights::ALL, 0).unwrap();
            program.core.delete(program.slot(21));
            assert_eq!(program.broken_rule(), None);
            for (thread, wrong) in [(small, 1), (large, 0), (dying, 0)] {
                for value in [wrong, 2, 1 << 32, u64::MAX] {
                    breaks(&mut program, thread.plus(552), value, 13);
                }
            }
            // Two capabilities for one Thread that say different sizes.
            let size = ThreadSize::Small;
            let cap = Cap::Thread {
                object: large,
                size,
            };
            breaks_with(&mut program, copy, cap, 13);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_26_the_owner_of_the_vector_registers_is_no_live_thread() {
        with_mappings(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Large), 2, 20);
            let [first, large, dying] = [2, 20, 21].map(|index| program.object(index));
            program.core.delete(program.slot(21));
            let page = program.object(16);
            for (owner, broken) in [
                (first, None),
                (large, None),
                (dying, Some(26)),
                (large.plus(2048), Some(26)),
                (page, Some(26)),
                // Nothing the program knows of is here.
                (PhysAddr::new(crate::testing::CONNECTIONS), Some(26)),
                (PhysAddr::new(1 << 40), Some(26)),
            ] {
                program.core.parts().1.owner = Some(owner);
                assert_eq!(program.broken_rule(), broken, "{owner:?}");
            }
            // A finished Thread is as wrong as a dying one.
            program.core.parts().1.owner = None;
            assert_eq!(program.core.sweep(&mut steps(10)), Progress::Done);
            assert_eq!(program.broken_rule(), None);
            program.core.parts().1.owner = Some(dying);
            assert_eq!(program.broken_rule(), Some(26));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_32_the_last_thread_that_ran_is_no_live_thread() {
        with_mappings(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 20);
            let [live, dying] = [10, 20].map(|index| program.object(index));
            program.core.delete(program.slot(20));
            let page = program.object(16);
            for (last, broken) in [(live, None), (dying, Some(32)), (page, Some(32))] {
                program.core.parts().1.last = Some(last);
                assert_eq!(program.broken_rule(), broken, "{last:?}");
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_33_a_mark_means_protection() {
        /// Where a Thread has its mark.
        const MARK: u64 = 616;

        for can_protect in [true, false] {
            let machine = Machine {
                can_protect,
                ..MACHINE
            };
            with_program_on(machine, |mut program| {
                program.retype(ObjectType::Thread(ThreadSize::Small), 1, 20);
                program.retype(ObjectType::Thread(ThreadSize::Large), 1, 21);
                let threads = [2, 20, 21].map(|index| program.object(index));
                // The last one is dying from now on.
                program.core.delete(program.slot(21));
                for thread in threads {
                    let mark = thread.plus(MARK);
                    if can_protect {
                        changes_nothing(&mut program, mark, 1);
                    } else {
                        breaks(&mut program, mark, 1, 33);
                    }
                    for value in [2, 1 << 32, u64::MAX] {
                        breaks(&mut program, mark, value, 33);
                    }
                }
            });
        }
    }

    /// Where a Thread has the rest of its turn, the object where it waits, its Reply,
    /// the badge of its message, the words about its fault, and the Notification whose
    /// receiver it is.
    const REST: u64 = 480;
    const PLACE: u64 = 488;
    const REPLY: u64 = 496;
    const BADGE: u64 = 504;
    const WORDS: u64 = 512;
    const RECEIVES_FROM: u64 = 544;
    /// Where an Endpoint, Notification or Reply names a Thread, where a Notification
    /// has its bits, and where an Endpoint names its first caller.
    const WAITING: u64 = 48;
    const BITS: u64 = 56;
    const CALLERS: u64 = 56;

    /// A program with these Threads and objects. The first program's Thread is
    /// current, and two other Threads are Ready.
    ///
    /// | Slot | Holds |
    /// |---|---|
    /// | 10, 11 | Threads that wait in `send` at the Endpoint in slot 20 |
    /// | 12 | One that waits to receive at the Endpoint in slot 21, with the Reply in slot 24 |
    /// | 13 | One that waits for the answer of the Reply in slot 25, and has called through the Endpoint in slot 20 |
    /// | 14 | One that waits for a signal of the Notification in slot 22 |
    /// | 15 | One that caused a fault, at the Endpoint in slot 20 |
    /// | 23, 26 | A Notification and a Reply that nobody uses |
    fn with_waiting(test: impl FnOnce(Program)) {
        with_program(|mut program| {
            for index in 10..16 {
                program.make_thread(index, 50);
            }
            program.retype(ObjectType::Endpoint, 2, 20);
            program.retype(ObjectType::Notification, 2, 22);
            program.retype(ObjectType::Reply, 3, 24);
            let at = |program: &Program, index| program.slot(index);
            // The caller whose message the first program receives.
            let handler = at(&program, 20);
            let faulting = at(&program, 15);
            program.core.attach(faulting, 3, handler).unwrap();
            run(&mut program, 13);
            program.core.call(handler, None).unwrap();
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            receive(&mut program, 20, 25);
            for index in [10, 11] {
                run(&mut program, index);
                program.core.send(handler, None).unwrap();
            }
            run(&mut program, 15);
            assert!(program.core.fault([14, 0, 0, 0]));
            run(&mut program, 12);
            receive(&mut program, 21, 24);
            run(&mut program, 14);
            program.core.wait(at(&program, 22)).unwrap();
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    /// Starts a Thread of a higher priority, and makes it the current one. Its
    /// registers name no slots.
    fn run(program: &mut Program, index: u64) {
        program.core.start(program.slot(index)).unwrap();
        assert_eq!(program.core.schedule(), Some(program.object(index)));
        program.core.save_registers(&[0; crate::machine::REGISTERS]);
    }

    /// Lets the current Thread receive at the Endpoint in slot `endpoint`, with the
    /// Reply in slot `reply`.
    fn receive(program: &mut Program, endpoint: u64, reply: u64) {
        let format = MACHINE.registers;
        let mut registers = [0; crate::machine::REGISTERS];
        registers[format.number] = abi::number::RECV;
        registers[format.arguments[0]] = endpoint;
        registers[format.reply] = reply;
        let receiver = program.core.current().unwrap();
        program.core.save_registers(&registers);
        assert_eq!(handle(&mut program.core, &mut steps(1)), None);
        let result = thread::load_register(program.core.mem(), receiver, format.number);
        assert_eq!(result, 0, "the call failed");
    }

    /// The same as [`with_waiting`], and these besides:
    ///
    /// | Slot | Holds |
    /// |---|---|
    /// | 16 | A Thread that waits to receive at the Endpoint in slot 27, and is the receiver of the Notification in slot 28 |
    /// | 29 | A Notification that nobody uses |
    fn with_receiver(test: impl FnOnce(Program)) {
        with_waiting(|mut program| {
            let receiver = program.make_thread(16, 50);
            program.retype(ObjectType::Endpoint, 1, 27);
            program.retype(ObjectType::Notification, 2, 28);
            run(&mut program, 16);
            let wait = Wait {
                state: State::Receiving,
                place: Some(program.object(27)),
                notification: Some(program.object(28)),
                ..Wait::NONE
            };
            let (mem, watched) = program.core.parts();
            start_wait(mem, &mut watched.threads, receiver, wait);
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    /// The same as [`with_waiting`], and these besides:
    ///
    /// | Slot | Holds |
    /// |---|---|
    /// | 16 | A Thread that waits for the answer of the Reply in slot 27 |
    /// | 17 | One that waits for the answer to its fault, of the Reply in slot 28 |
    ///
    /// So the Endpoint in slot 20 has three callers, in the slots 13, 16 and 17.
    fn with_callers(test: impl FnOnce(Program)) {
        with_waiting(|mut program| {
            program.retype(ObjectType::Reply, 2, 27);
            for (index, state) in [
                (16, State::AwaitingAnswer),
                (17, State::AwaitingFaultAnswer),
            ] {
                let caller = program.make_thread(index, 50);
                run(&mut program, index);
                let wait = Wait {
                    state,
                    place: Some(program.object(20)),
                    reply: Some(program.object(index + 11)),
                    ..Wait::NONE
                };
                let (mem, watched) = program.core.parts();
                start_wait(mem, &mut watched.threads, caller, wait);
                assert_eq!(program.core.schedule(), Some(program.object(2)));
            }
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    fn link(to: PhysAddr) -> u64 {
        encode_address(Some(to))
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_15_a_small_object_is_not_clear() {
        with_waiting(|mut program| {
            for index in 20..27 {
                let object = program.object(index);
                for offset in [0, 40] {
                    breaks(&mut program, object.plus(offset), 1, 15);
                }
            }
            // The last word of a Reply names a server.
            for index in [24, 25, 26] {
                let last = program.object(index).plus(BITS);
                breaks(&mut program, last, 1, 29);
            }
            let bits = program.object(23).plus(BITS);
            changes_nothing(&mut program, bits, 5);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_29_a_request_and_its_caller_disagree() {
        with_waiting(|mut program| {
            // The Thread in slot 13 calls the first program. That asks the one in slot 12
            // on, with a share, so there is a chain.
            program.add_shares();
            let shares = program.slot(SHARES);
            program.core.use_share(program.slot(13), shares, 5).unwrap();
            let words = [0; crate::machine::REGISTERS];
            program.core.save_registers(&words);
            // This lets the first program work on a request whose client uses a share.
            let [endpoint, reply] = [20, 25].map(|index| program.slot(index));
            program.core.stop(program.slot(13)).unwrap();
            for index in [10, 11, 15] {
                program.core.stop(program.slot(index)).unwrap();
            }
            run(&mut program, 13);
            program.core.call(endpoint, None).unwrap();
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            program.core.recv(endpoint, Some(reply), None).unwrap();
            program.core.call(program.slot(21), None).unwrap();
            assert_eq!(program.core.schedule(), Some(program.object(12)));
            assert_eq!(program.broken_rule(), None);

            let [client, first, second] = [13, 2, 12].map(|index| program.object(index));
            let [share, request, place, pays_itself] = [568, 576, 584, 592];
            let [free, other] = [26, 24].map(|index| program.object(index));
            for (thread, field, value) in [
                // Its client's share, its Reply, its place, and who pays.
                (second, share, 0),
                (second, share, 6 + 64),
                (first, share, 0),
                (second, request, 0),
                (second, request, link(free)),
                (second, request, link(program.object(25))),
                (second, request, link(program.object(20))),
                (second, request, 1),
                (second, place, 0),
                (second, place, 3),
                (second, place, 9),
                (first, place, 0),
                (first, place, 2),
                (first, place, 9),
                (second, pays_itself, 2),
                // This one works on nothing.
                (client, share, 5 + 64),
                (client, request, link(other)),
                (client, place, 1),
                (client, pays_itself, 1),
            ] {
                breaks(&mut program, thread.plus(field), value, 29);
            }
            for (reply, value) in [
                (free, link(first)),
                (free, link(second)),
                (other, 0),
                (other, link(first)),
                (other, link(client)),
                (other, link(free)),
            ] {
                breaks(&mut program, reply.plus(BITS), value, 29);
            }
        });
    }

    /// "A Stopped or dying Thread, and one that waits to receive, works on no request."
    #[test]
    fn rule_29_a_thread_that_cannot_work_has_a_request() {
        with_waiting(|mut program| {
            // The Thread in slot 13 awaits the answer of the first program. Another one takes
            // that request over: it is Stopped, dying, or waits to receive.
            let reply = program.object(25);
            let first = program.object(2);
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 17);
            let stopped = program.object(17);
            let receiver = program.object(12);
            for thread in [stopped, receiver] {
                let mem = program.core.mem_mut();
                for (field, value) in [(576, link(reply)), (584, 1), (592, 1)] {
                    mem.write_word(thread.plus(field), value);
                    mem.write_word(first.plus(field), 0);
                }
                mem.write_word(reply.plus(BITS), link(thread));
                assert_eq!(program.broken_rule(), Some(29));
                let mem = program.core.mem_mut();
                for field in [576, 584, 592] {
                    mem.write_word(thread.plus(field), 0);
                }
                mem.write_word(reply.plus(BITS), 0);
                assert_eq!(
                    program.broken_rule(),
                    None,
                    "a server can forget its request"
                );
            }
            program.core.delete(program.slot(17));
            for (field, value) in [(576, link(reply)), (584, 1), (592, 1)] {
                program
                    .core
                    .mem_mut()
                    .write_word(stopped.plus(field), value);
            }
            assert_eq!(program.broken_rule(), Some(29));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_17_a_field_does_not_belong_to_the_state() {
        with_waiting(|mut program| {
            let [sender, receiver, caller, waiter, faulting, runs] =
                [10, 12, 13, 14, 15, 2].map(|index| program.object(index));
            let endpoint = link(program.object(20));
            for (thread, field, value) in [
                (sender, PLACE, 0),
                (caller, PLACE, 0),
                (runs, PLACE, endpoint),
                (receiver, BADGE, 1),
                (caller, BADGE, 1),
                (waiter, BADGE, 1),
                (runs, BADGE, 1),
                (sender, WORDS, 1),
                (caller, WORDS + 8, 1),
                (runs, WORDS + 24, 1),
            ] {
                breaks(&mut program, thread.plus(field), value, 17);
            }
            changes_nothing(&mut program, sender.plus(BADGE), 1);
            changes_nothing(&mut program, faulting.plus(BADGE), 1);
            changes_nothing(&mut program, faulting.plus(WORDS + 24), 1);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_17_a_thread_is_not_where_it_says() {
        with_waiting(|mut program| {
            let [first, second, receiver, waiter, last, runs] =
                [10, 11, 12, 14, 15, 2].map(|index| program.object(index));
            let [senders, receivers, signals, unused] =
                [20, 21, 22, 23].map(|index| program.object(index));
            let (state, next, previous) = (256, 272, 280);
            for (at, value) in [
                // Threads that name another object of the right or the wrong kind.
                (first.plus(PLACE), link(receivers)),
                (first.plus(PLACE), link(signals)),
                (receiver.plus(PLACE), link(senders)),
                (waiter.plus(PLACE), link(unused)),
                // Objects that name no Thread, another one, or none at all.
                (senders.plus(WAITING), 0),
                (senders.plus(WAITING), link(receiver)),
                (senders.plus(WAITING), link(runs)),
                (senders.plus(WAITING), link(first.plus(64))),
                (senders.plus(WAITING), 0x40 + 1),
                (unused.plus(WAITING), link(waiter)),
                // Rings that are open, too short, or run in a smaller circle.
                (first.plus(next), 0),
                (first.plus(next), link(first)),
                (first.plus(next), link(last)),
                (last.plus(next), link(second)),
                (last.plus(next), link(last)),
                (last.plus(next), link(receiver)),
                (first.plus(previous), 0),
                (first.plus(previous), link(second)),
                (second.plus(previous), 0),
                (second.plus(previous), link(last)),
                (waiter.plus(previous), 0),
                // A receiver between senders, and Threads that wait for something
                // that this kind of object does not have.
                (second.plus(state), 6),
                (second.plus(state), 9),
                (waiter.plus(state), 3),
                (waiter.plus(state), 6),
                // Bits that somebody waits for.
                (signals.plus(BITS), 1),
            ] {
                breaks(&mut program, at, value, 17);
            }
            // Which Thread is the first one says only who is next.
            changes_nothing(&mut program, senders.plus(WAITING), link(second));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_17_a_caller_is_not_where_it_says() {
        with_callers(|mut program| {
            let [sender, receiver, waiter, runs] =
                [10, 12, 14, 2].map(|index| program.object(index));
            let [first, second, last] = [13, 16, 17].map(|index| program.object(index));
            let [called, other, signals, reply] =
                [20, 21, 22, 25].map(|index| program.object(index));
            let (next, previous) = (272, 280);
            for (at, value) in [
                // Callers that name another object.
                (first.plus(PLACE), link(other)),
                (second.plus(PLACE), link(signals)),
                (last.plus(PLACE), link(reply)),
                (last.plus(PLACE), 0),
                // Endpoints whose list starts nowhere, or at the wrong Thread.
                (called.plus(CALLERS), 0),
                (called.plus(CALLERS), link(sender)),
                (called.plus(CALLERS), link(receiver)),
                (called.plus(CALLERS), link(waiter)),
                (called.plus(CALLERS), link(runs)),
                (called.plus(CALLERS), link(first.plus(64))),
                (called.plus(CALLERS), 1),
                (called.plus(CALLERS), u64::MAX),
                (other.plus(CALLERS), link(first)),
                (other.plus(CALLERS), link(receiver)),
                // Callers in the queue of a live Endpoint.
                (called.plus(WAITING), link(first)),
                (other.plus(WAITING), link(first)),
                // Lists that are open, too short, or run in a smaller circle.
                (first.plus(next), 0),
                (first.plus(next), link(first)),
                (first.plus(next), link(last)),
                (last.plus(next), link(second)),
                (last.plus(next), link(sender)),
                (first.plus(previous), 0),
                (first.plus(previous), link(second)),
                (second.plus(previous), 0),
                (second.plus(previous), link(last)),
            ] {
                breaks(&mut program, at, value, 17);
            }
            // Which one is the first says only who is woken next.
            changes_nothing(&mut program, called.plus(CALLERS), link(second));
        });
    }

    /// "In a dying Endpoint, the callers are at the end of the queue instead, behind all
    /// others."
    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_17_callers_are_the_last_ones_at_a_dying_endpoint() {
        with_callers(|mut program| {
            let [sender, first, second, last] = [11, 13, 16, 17].map(|index| program.object(index));
            let endpoint = program.object(20);
            let faulting = program.core.thread_slot(program.slot(15), 3).unwrap();
            program.core.delete(faulting);
            program.core.delete(program.slot(20));
            assert_eq!(program.core.oldest_dying(), Some(SlotAddr::new(endpoint)));
            assert_eq!(program.broken_rule(), None);
            // Then a sender is behind a caller.
            for start in [sender, first, second, last] {
                breaks(&mut program, endpoint.plus(WAITING), link(start), 17);
            }
            breaks(&mut program, endpoint.plus(WAITING), 0, 17);
            breaks(&mut program, second.plus(PLACE), 0, 17);
            breaks(&mut program, second.plus(272), link(first), 17);
            // Once all others are gone, any caller can be the first one.
            for _ in 0..3 {
                assert_eq!(program.core.sweep(&mut steps(1)), Progress::Unfinished);
                assert_eq!(program.broken_rule(), None);
            }
            changes_nothing(&mut program, endpoint.plus(WAITING), link(second));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_17_holds_for_dying_objects_too() {
        with_waiting(|mut program| {
            let (first, second) = (program.object(10), program.object(11));
            let endpoint = program.object(20);
            let faulting = program.core.thread_slot(program.slot(15), 3).unwrap();
            program.core.delete(faulting);
            program.core.delete(program.slot(20));
            assert!(program.core.oldest_dying().is_some());
            assert_eq!(program.broken_rule(), None);
            breaks(&mut program, endpoint.plus(WAITING), 0, 17);
            breaks(&mut program, second.plus(PLACE), link(first), 17);
            breaks(&mut program, first.plus(272), link(first), 17);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_18_a_reply_and_its_thread_disagree() {
        with_waiting(|mut program| {
            let [sender, receiver, caller, runs] =
                [10, 12, 13, 2].map(|index| program.object(index));
            let [to_receive, to_answer, unused] = [24, 25, 26].map(|index| program.object(index));
            for (at, value) in [
                (caller.plus(REPLY), 0),
                (caller.plus(REPLY), link(unused)),
                (caller.plus(REPLY), link(to_receive)),
                (receiver.plus(REPLY), 0),
                (receiver.plus(REPLY), link(unused)),
                (sender.plus(REPLY), link(unused)),
                (runs.plus(REPLY), link(unused)),
                (to_answer.plus(WAITING), 0),
                (to_answer.plus(WAITING), link(receiver)),
                (to_receive.plus(WAITING), 0),
                (unused.plus(WAITING), link(caller)),
                (unused.plus(WAITING), link(runs)),
                (unused.plus(WAITING), link(to_answer)),
                (unused.plus(WAITING), 0x40 + 1),
            ] {
                breaks(&mut program, at, value, 18);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_18_a_notification_and_its_receiver_disagree() {
        with_receiver(|mut program| {
            let [sender, with_reply, caller, waiter, faulting, receiver, runs] =
                [10, 12, 13, 14, 15, 16, 2].map(|index| program.object(index));
            let [signals, used, unused] = [22, 28, 29].map(|index| program.object(index));
            let elsewhere = program.object(27);
            for (at, value) in [
                // Threads in every other state, which have no such Notification.
                (sender.plus(RECEIVES_FROM), link(unused)),
                (caller.plus(RECEIVES_FROM), link(unused)),
                (waiter.plus(RECEIVES_FROM), link(unused)),
                (waiter.plus(RECEIVES_FROM), link(signals)),
                (faulting.plus(RECEIVES_FROM), link(unused)),
                (runs.plus(RECEIVES_FROM), link(unused)),
                (runs.plus(RECEIVES_FROM), 1),
                // A Notification that does not name the Thread: it names nobody,
                // another receiver, or a queue. And things that are none.
                (with_reply.plus(RECEIVES_FROM), link(unused)),
                (with_reply.plus(RECEIVES_FROM), link(used)),
                (with_reply.plus(RECEIVES_FROM), link(signals)),
                (receiver.plus(RECEIVES_FROM), link(unused)),
                (receiver.plus(RECEIVES_FROM), link(signals)),
                (receiver.plus(RECEIVES_FROM), link(elsewhere)),
                (receiver.plus(RECEIVES_FROM), 7),
                (receiver.plus(RECEIVES_FROM), u64::MAX),
                (used.plus(WAITING), 0),
                // Two Notifications with one receiver.
                (unused.plus(WAITING), link(receiver)),
            ] {
                breaks(&mut program, at, value, 18);
            }
            // The Notification names a Thread that is not its receiver, or says so
            // itself. That can only be the start of a queue, and there is none.
            for (at, value) in [
                (receiver.plus(RECEIVES_FROM), 0),
                (used.plus(WAITING), link(with_reply)),
                (used.plus(WAITING), link(sender)),
                (used.plus(WAITING), link(waiter)),
                (used.plus(WAITING), link(runs)),
                (used.plus(WAITING), link(receiver.plus(64))),
                (used.plus(WAITING), 0x40 + 1),
                (used.plus(WAITING), u64::MAX),
                // The bits belong to the receiver.
                (used.plus(BITS), 1),
                (used.plus(BITS), 1 << 63),
            ] {
                breaks(&mut program, at, value, 17);
            }
        });
    }

    /// "A Notification that a receiver uses […] has no queue and is live."
    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_18_a_dying_notification_has_a_receiver() {
        with_receiver(|mut program| {
            let [waiter, receiver] = [14, 16].map(|index| program.object(index));
            let [signals, used] = [22, 28].map(|index| program.object(index));
            program.core.delete(program.slot(22));
            assert_eq!(program.core.oldest_dying(), Some(SlotAddr::new(signals)));
            assert_eq!(program.broken_rule(), None);
            // The receiver of a live one waits at a dying one, and both agree.
            let mem = program.core.mem_mut();
            mem.write_word(used.plus(WAITING), 0);
            mem.write_word(receiver.plus(RECEIVES_FROM), link(signals));
            breaks_anyway(&mut program, signals.plus(WAITING), link(receiver), 18);
            // Everything else is right: with the old links, no rule is broken.
            let mem = program.core.mem_mut();
            mem.write_word(used.plus(WAITING), link(receiver));
            mem.write_word(receiver.plus(RECEIVES_FROM), link(used));
            mem.write_word(signals.plus(WAITING), link(waiter));
            assert_eq!(program.broken_rule(), None);
        });
    }

    /// Two receivers cannot share a Notification, even if each names it.
    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_18_holds_while_everything_agrees() {
        with_receiver(|mut program| {
            let [with_reply, receiver] = [12, 16].map(|index| program.object(index));
            let [used, unused] = [28, 29].map(|index| program.object(index));
            // A second receiver with a Notification of its own is right.
            let mem = program.core.mem_mut();
            mem.write_word(unused.plus(WAITING), link(with_reply));
            mem.write_word(with_reply.plus(RECEIVES_FROM), link(unused));
            assert_eq!(program.broken_rule(), None);
            for (thread, other) in [(with_reply, used), (receiver, unused)] {
                breaks(&mut program, thread.plus(RECEIVES_FROM), link(other), 18);
            }
            // The queue of its Endpoint can be dying.
            program.core.delete(program.slot(27));
            assert!(program.core.oldest_dying().is_some());
            assert_eq!(program.broken_rule(), None);
            breaks(&mut program, used.plus(WAITING), 0, 18);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_14_a_dying_endpoint_is_not_in_the_list() {
        with_waiting(|mut program| {
            // A Thread joins the list behind the Notification.
            let notification = program.object(22);
            program.core.delete(program.slot(22));
            program.core.delete(program.slot(10));
            assert_eq!(program.broken_rule(), None);
            breaks(&mut program, notification.plus(56), 0, 14);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_16_a_dying_thread_is_not_stopped() {
        with_mappings(|mut program| {
            let thread = program.object(10);
            program.core.delete(program.slot(10));
            breaks(&mut program, thread.plus(256), 1, 16);
            breaks(&mut program, thread.plus(272), 1, 16);
            breaks(&mut program, thread.plus(256), 6, 16);
            breaks(&mut program, thread.plus(PLACE), 1, 17);
            breaks(&mut program, thread.plus(RECEIVES_FROM), 1, 18);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_16_a_ready_thread_in_no_queue() {
        with_mappings(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 20);
            let thread = program.object(20);
            breaks(&mut program, thread.plus(256), 1, 16);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_16_the_kernel_remembers_the_wrong_end_of_a_queue() {
        with_mappings(|mut program| {
            let [first, second] = [10, 11].map(|index| program.object(index));
            let running = program.object(2);
            let priority = thread::load_priority(program.core.mem(), first);
            for (thread, rule) in [
                (None, 28),
                (Some(second), 28),
                (Some(running), 16),
                (Some(PhysAddr::new(1 << 40)), 16),
            ] {
                let queues = program.core.threads_mut().queues_mut();
                queues.break_first(priority, thread);
                assert_eq!(program.broken_rule(), Some(rule), "{thread:?}");
            }
            let queues = program.core.threads_mut().queues_mut();
            queues.break_first(priority, Some(first));
            assert_eq!(program.broken_rule(), None);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_28_a_mark_of_a_queue_is_wrong() {
        with_mappings(|mut program| {
            let filled = thread::load_priority(program.core.mem(), program.object(10));
            for raw in 0..64 {
                let priority = Priority::new(raw).unwrap();
                program
                    .core
                    .threads_mut()
                    .queues_mut()
                    .break_ready(priority);
                assert_eq!(program.broken_rule(), Some(16), "{raw}");
                let queues = program.core.threads_mut().queues_mut();
                queues.break_ready(priority);
                let has_threads = priority == filled;
                queues.break_marks(priority, Group::NOBODY, !has_threads);
                assert_eq!(program.broken_rule(), Some(28), "{raw}");
                let queues = program.core.threads_mut().queues_mut();
                queues.break_marks(priority, Group::NOBODY, has_threads);
            }
            assert_eq!(program.broken_rule(), None);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_28_a_ticket_or_a_group_is_wrong() {
        with_mappings(|mut program| {
            let [first, second] = [10, 11].map(|index| program.object(index));
            let current = program.core.current().unwrap();
            let (lowest, end) = program.core.threads().queues().tickets();
            let [one, two] =
                [first, second].map(|at| queue::load_raw_ticket(program.core.mem(), at).ticket);
            assert!(lowest <= one && one < two && two < end);
            for (thread, field, value) in [
                (first, 600, two),
                (first, 600, lowest - 1),
                (first, 600, 0),
                (second, 600, one),
                (second, 600, end),
                (second, 600, u64::MAX),
                (first, 608, 0),
                (first, 608, 1),
                (first, 608, 130),
                (current, 600, one),
                (current, 608, 129),
            ] {
                breaks(&mut program, thread.plus(field), value, 28);
            }
        });
    }

    /// Lets two Threads with priority 7 use share 5, which has an amount.
    fn with_shares(test: impl FnOnce(Program)) {
        with_mappings(|mut program| {
            program.add_shares();
            let shares = program.slot(SHARES);
            let amount = Amount::new(200).unwrap();
            let run = program.core.set_share(shares, 5, amount, &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            for index in [10, 11] {
                let thread = program.slot(index);
                program.core.use_share(thread, shares, 5).unwrap();
            }
            program.check_rules();
            test(program);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_27_a_share_breaks_its_limits() {
        with_shares(|mut program| {
            let most = MACHINE.ticks_per_second / 50;
            let [used, new] = [5, 6].map(|number| Number::new(number).unwrap());
            for (number, left, amount, expected) in [
                (used, 1, 200, None),
                (used, most + 1, 200, Some(27)),
                (used, u64::MAX, 200, Some(27)),
                // Its mark is wrong then.
                (used, 0, 200, Some(27)),
                (used, most, 1000, None),
                (used, most, 1001, Some(27)),
                (used, most, 199, Some(27)),
                (new, 1, 0, Some(27)),
                (new, 0, 1, Some(27)),
            ] {
                let shares = program.core.threads_mut().shares_mut();
                let old = (shares.left(number), shares.amount(number).get());
                shares.break_left(number, left);
                shares.break_amount(number, amount);
                assert_eq!(program.broken_rule(), expected, "{left} of {amount}");
                let shares = program.core.threads_mut().shares_mut();
                shares.break_left(number, old.0);
                shares.break_amount(number, old.1);
                program.check_rules();
            }
            for bit in 0..64 {
                for marks in [[1 << bit, 0, 0], [0, 1 << bit, 0]] {
                    program.core.threads_mut().shares_mut().break_marks(marks);
                    assert_eq!(program.broken_rule(), Some(27), "{bit}");
                    program.core.threads_mut().shares_mut().break_marks(marks);
                }
            }
        });
    }

    #[test]
    fn rule_27_the_period_is_not_the_current_one() {
        with_shares(|mut program| {
            let period = MACHINE.ticks_per_second / 10;
            program.core.advance(3 * period + 5);
            let _ = program.core.schedule();
            assert_eq!(check_running(&program.core), Ok(()));
            for (end, is_right) in [
                (4 * period, true),
                (3 * period + 6, true),
                (3 * period + 5, false),
                (4 * period + 5, true),
                (4 * period + 6, false),
            ] {
                program.core.threads_mut().shares_mut().break_period(end);
                let broken = check_running(&program.core).err();
                let expected = (!is_right).then_some(27);
                assert_eq!(broken.map(|violation| violation.rule), expected, "{end}");
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_28_a_thread_is_in_the_ring_of_another_share() {
        with_shares(|mut program| {
            let [first, second] = [10, 11].map(|index| program.object(index));
            for value in [0, 5, 6 + 64, 5 + 64, 5 + 3 * 64] {
                // The Thread names another share or none, but stays where it is.
                breaks(&mut program, second.plus(560), value, 28);
            }
            breaks(&mut program, first.plus(608), 7, 28);
            breaks(&mut program, first.plus(608), 6 + 64, 28);
            // While `set_share` is unfinished, others can be there.
            let (shares, number) = (program.slot(SHARES), 5);
            let amount = Amount::new(0).unwrap();
            for expected in [Progress::Unfinished, Progress::Done] {
                let budget = &mut steps(1);
                let run = program.core.set_share(shares, number, amount, budget);
                assert_eq!(run, Ok(expected));
                program.check_rules();
                if expected == Progress::Unfinished {
                    breaks(&mut program, second.plus(608), 7, 28);
                }
            }
        });
    }

    #[test]
    fn rule_28_a_better_thread_waits() {
        with_shares(|mut program| {
            // The first Thread still runs, although two others are covered.
            let running = |program: &Program| {
                check_running(&program.core)
                    .err()
                    .map(|violation| violation.rule)
            };
            assert_eq!(running(&program), Some(28));
            assert_eq!(program.core.schedule(), Some(program.object(10)));
            assert_eq!(running(&program), None);
            // Without any time left, the priority decides.
            let number = Number::new(5).unwrap();
            let left = program.core.threads().shares().left(number);
            program.core.advance(left);
            assert_eq!(running(&program), Some(28));
            assert_eq!(program.core.schedule(), Some(program.object(2)));
            assert_eq!(running(&program), None);
            program.core.stop(program.slot(2)).unwrap();
            assert_eq!(running(&program), Some(28), "nobody runs");
        });
    }

    #[test]
    fn rule_21_an_object_overlaps_the_queues() {
        with_program(|mut program| {
            // This is where an Untyped starts.
            let slot = program.slot(SHARES);
            program.core.boot_shares(slot, PhysAddr::new(RAM));
            assert_eq!(program.broken_rule(), Some(21));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_a_table_with_a_capability_has_an_entry_made_at_boot() {
        with_mappings(|mut program| {
            // This table is mapped nowhere, so only its capability leads to it.
            program.retype(ObjectType::PageTable, 1, 20);
            let entry = program.object(20).plus(8 * 5);
            let value = MACHINE
                .tables
                .page_entry(program.object(16), Rights::ALL, false);
            program.core.mem_mut().write_word(entry, value);
            breaks_anyway(&mut program, entry.plus(LINKS), MADE_AT_BOOT, 6);
        });
    }

    #[test]
    fn rule_16_the_current_thread_is_gone() {
        with_mappings(|mut program| {
            // Its RAM looks like that of a Stopped Thread, and nothing in the tree
            // says that it is one.
            let slot = program.slot(2);
            crate::tree::remove(program.core.mem_mut(), slot);
            clear_slot(program.core.mem_mut(), slot);
            let thread = program.core.current().unwrap();
            for index in 1..=3 {
                let own = SlotAddr::in_container(thread, index);
                program.core.delete(own);
            }
            assert_eq!(program.broken_rule(), Some(16));
        });
    }

    /// Returns a mapping at an entry that the processor reads.
    fn for_program(entry: PhysAddr) -> Mapping {
        let reader = Reader::Processor;
        Mapping { entry, reader }
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_19_a_page_and_a_table_in_the_wrong_level() {
        with_mappings(|mut program| {
            program.retype(ObjectType::PageTable, 1, 20);
            let format = MACHINE.tables;
            let (page, table) = (program.slot(16), program.slot(20));
            let page_entry = format.page_entry(program.object(16), Rights::ALL, false);
            let table_entry = format.table_entry(program.object(20));
            // An empty entry in each table: the top one, one of level 2, and one
            // of level 1.
            let top = program.object(3).plus(8 * 5);
            let two = program.object(13).plus(8 * 5);
            let one = program.object(14).plus(8 * 5);
            for (slot, entry, value) in [
                (page, top, page_entry),
                (page, two, page_entry),
                (table, one, table_entry),
            ] {
                let mem = program.core.mem_mut();
                paging::connect(mem, slot, for_program(entry), value);
                assert_eq!(program.broken_rule(), Some(19));
                paging::disconnect(program.core.mem_mut(), slot, entry);
                assert_eq!(program.broken_rule(), None);
            }
        });
    }

    #[test]
    fn rule_19_a_table_outside_every_address_space_mixes_kinds() {
        with_mappings(|mut program| {
            program.retype(ObjectType::PageTable, 1, 20);
            // The table of level 1 is not mapped any more, but keeps its Page.
            program.core.unmap(program.slot(13)).unwrap();
            assert_eq!(program.broken_rule(), None);
            let entry = program.object(14).plus(8 * 5);
            let value = MACHINE.tables.table_entry(program.object(20));
            let table = program.slot(20);
            paging::connect(program.core.mem_mut(), table, for_program(entry), value);
            assert_eq!(program.broken_rule(), Some(19));
        });
    }

    /// An address that a device can use. All those before it that the same table of level 1
    /// covers are refused.
    const FOR_DEVICE: u64 = 0xfef0_0000;

    /// Adds a DeviceSpace (slot 20), a PageTable of each level for [`FOR_DEVICE`] (slots 21
    /// to 23), and a Page that is mapped there (slot 24). The Pages in the slots 25 and 26
    /// are not mapped, and neither is the PageTable in slot 27.
    fn with_device_space(test: impl FnOnce(Program)) {
        with_mappings(|mut program| {
            program.retype(ObjectType::DeviceSpace, 1, 20);
            program.map_three_tables_in(20, FOR_DEVICE, 21);
            program.retype(ObjectType::Page, 3, 24);
            program.retype(ObjectType::PageTable, 1, 27);
            let address = ProgramAddr::new(FOR_DEVICE).unwrap();
            let (page, space) = (program.slot(24), program.slot(20));
            let read_only = Rights {
                read: true,
                ..Rights::NONE
            };
            let mapped = program
                .core
                .map_page(page, space, address, read_only, false);
            assert_eq!(mapped, Ok(()));
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    /// Returns a mapping at an entry that an IOMMU reads.
    fn for_device(entry: PhysAddr) -> Mapping {
        let reader = Reader::Iommu;
        Mapping { entry, reader }
    }

    /// Maps the capability in slot `index` by hand, checks that this breaks `rule`, and
    /// undoes it.
    fn breaks_mapped(program: &mut Program, index: u64, mapping: Mapping, value: u64, rule: u8) {
        let slot = program.slot(index);
        paging::connect(program.core.mem_mut(), slot, mapping, value);
        assert_eq!(program.broken_rule(), Some(rule), "{value:#x}");
        paging::disconnect(program.core.mem_mut(), slot, mapping.entry);
        assert_eq!(program.broken_rule(), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_an_entry_for_a_device_does_not_match_its_capability() {
        with_device_space(|mut program| {
            let format = MACHINE.device_tables;
            let (page, other) = (program.object(24), program.object(25));
            let entry = mapped(&program, 24);
            breaks(
                &mut program,
                entry,
                format.page_entry(other, Rights::ALL),
                6,
            );
            breaks(&mut program, entry, 0, 6);
            // An IOMMU sets no bits by itself.
            let used = MACHINE.tables.set_by_processor;
            breaks(
                &mut program,
                entry,
                format.page_entry(page, Rights::ALL) | used,
                19,
            );
            let table = mapped(&program, 22);
            breaks(
                &mut program,
                table,
                format.table_entry(page, Level::Three),
                6,
            );
            // More than the capability allows.
            let slot = program.slot(24);
            let at = slot.address().plus(3);
            program.core.mem_mut().write_byte(at, 0);
            assert_eq!(program.broken_rule(), None, "it is only read");
            let entry_for_all = format.page_entry(page, Rights::ALL);
            breaks_anyway(&mut program, entry, entry_for_all, 6);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_6_boot_makes_no_entry_for_a_device() {
        with_device_space(|mut program| {
            let entry = program.object(20).plus(8 * 5);
            let value = MACHINE.tables.table_entry(program.object(27));
            program.core.mem_mut().write_word(entry, value);
            breaks_anyway(&mut program, entry.plus(LINKS), MADE_AT_BOOT, 6);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_19_an_entry_for_a_device_has_another_form_or_level() {
        with_device_space(|mut program| {
            let (processor, iommu) = (MACHINE.tables, MACHINE.device_tables);
            let (page, table) = (program.object(24), program.object(22));
            let entry = mapped(&program, 24);
            let as_program = processor.page_entry(page, Rights::ALL, false);
            breaks(&mut program, entry, as_program, 19);
            let above = mapped(&program, 22);
            breaks(&mut program, above, processor.table_entry(table), 19);
            for wrong in [Level::One, Level::Two, Level::Four] {
                breaks(&mut program, above, iommu.table_entry(table, wrong), 19);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_19_a_mapping_for_one_reader_in_a_table_for_the_other() {
        with_device_space(|mut program| {
            let (processor, iommu) = (MACHINE.tables, MACHINE.device_tables);
            let (page, table) = (program.object(25), program.object(27));
            // Slot 14 is a PageTable of level 1 for the program, and slot 23 one for the
            // device. The slots 13 and 22 are those above.
            let [two, one, device_two, device_one] =
                [13, 14, 22, 23].map(|index| program.object(index).plus(8 * 5));
            let value = iommu.page_entry(page, Rights::ALL);
            breaks_mapped(&mut program, 25, for_device(one), value, 19);
            let value = iommu.table_entry(table, Level::Two);
            breaks_mapped(&mut program, 27, for_device(two), value, 19);
            let value = processor.page_entry(page, Rights::ALL, false);
            breaks_mapped(&mut program, 25, for_program(device_one), value, 19);
            let value = processor.table_entry(table);
            breaks_mapped(&mut program, 27, for_program(device_two), value, 19);
            // The top tables have only one entry each, so only the way down shows it.
            let top = program.object(3).plus(8 * 5);
            let value = iommu.table_entry(table, Level::Four);
            breaks_mapped(&mut program, 27, for_device(top), value, 19);
            let space = program.slot(20);
            program.core.unmap(program.slot(21)).unwrap();
            assert_ne!(program.core.cap(space), Cap::Empty);
            let first = program.object(20);
            let value = processor.table_entry(table);
            breaks_mapped(&mut program, 27, for_program(first), value, 19);
            // A Page directly in the top table.
            let value = iommu.page_entry(page, Rights::ALL);
            breaks_mapped(&mut program, 25, for_device(first), value, 19);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_19_a_table_without_a_place_mixes_readers_or_levels() {
        with_device_space(|mut program| {
            let (processor, iommu) = (MACHINE.tables, MACHINE.device_tables);
            let (page, table) = (program.object(25), program.object(27));
            // The tables of level 2 and 1 for the device lose their places, but keep what
            // is in them: nothing in the first, and the Page in the second.
            let (three, two) = (program.slot(21), program.slot(22));
            let place = mapped(&program, 23);
            program.core.unmap(two).unwrap();
            assert_eq!(program.broken_rule(), None);
            let beside = mapped(&program, 24).plus(8);
            let value = processor.page_entry(page, Rights::ALL, false);
            breaks_mapped(&mut program, 25, for_program(beside), value, 19);
            // Now two tables in one that has no place itself.
            let one = program.slot(23);
            let value = iommu.table_entry(program.object(23), Level::Two);
            paging::connect(program.core.mem_mut(), one, for_device(place), value);
            assert_eq!(program.broken_rule(), None);
            let value = iommu.table_entry(table, Level::Three);
            breaks_mapped(&mut program, 27, for_device(place.plus(8)), value, 19);
            assert_ne!(program.core.cap(three).mapped(), None);
        });
    }

    #[test]
    fn rule_21_an_object_overlaps_the_ram_for_the_iommus() {
        let piece = |start, len| {
            let mut iommu = crate::testing::IOMMU;
            let start = PhysAddr::new(start);
            iommu.ram[3] = Some(Block { start, len });
            let iommu = Some(iommu);
            Machine { iommu, ..MACHINE }
        };
        for (start, len, rule) in [
            // Before the Untyped, its first bytes, its last ones, and after it.
            (RAM - 0x1000, 0x1000, None),
            (RAM - 0x1000, 0x1001, Some(21)),
            (RAM + 0x3_f000, 0x2000, Some(21)),
            (RAM + 0x4_0000, 0x20_0000, None),
        ] {
            with_program_on(piece(start, len), |program| {
                assert_eq!(program.broken_rule(), rule, "{start:#x}");
            });
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_30_a_device_reaches_what_it_never_may() {
        with_device_space(|mut program| {
            let format = MACHINE.device_tables;
            let (page, table) = (program.object(25), program.object(27));
            // Addresses for interrupts.
            let one = program.object(23);
            assert_eq!(mapped(&program, 24), one.plus(8 * 256));
            let value = format.page_entry(page, Rights::ALL);
            for index in [0, 5, 255] {
                let entry = one.plus(8 * index);
                breaks_mapped(&mut program, 25, for_device(entry), value, 30);
            }
            let slot = program.slot(25);
            let allowed = for_device(one.plus(8 * 257));
            paging::connect(program.core.mem_mut(), slot, allowed, value);
            assert_eq!(program.broken_rule(), None);
            // Device memory.
            let start = PhysAddr::new(1 << 40);
            let untyped = program.slot(30);
            let size = SizeBits::PAGE;
            program.core.boot_untyped(untyped, start, size, true);
            let target = program
                .core
                .slots(program.table, 31, Count::new(1).unwrap());
            let kind = ObjectType::Page;
            let run = program
                .core
                .retype(untyped, kind, target.unwrap(), &mut steps(1));
            assert_eq!(run, Ok(Progress::Done));
            let value = format.page_entry(start, Rights::ALL);
            let entry = for_device(one.plus(8 * 258));
            breaks_mapped(&mut program, 31, entry, value, 30);
            // From 512 GiB on.
            let value = format.table_entry(table, Level::Four);
            for index in [1, 255, 256, 511] {
                let entry = program.object(20).plus(8 * index);
                breaks_mapped(&mut program, 27, for_device(entry), value, 30);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_19_a_large_page_made_at_boot() {
        with_mappings(|mut program| {
            // Bit 7 makes an entry of level 2 map 2 MiB on x86-64.
            let entry = PhysAddr::new(BOOT_TABLES[2]);
            let value = program.core.mem().read_entry(entry);
            breaks(&mut program, entry, value | 1 << 7, 19);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_20_the_kernels_half_differs() {
        with_mappings(|mut program| {
            program.retype(ObjectType::AddressSpace, 1, 20);
            for index in [3, 20] {
                let top = program.object(index);
                for (position, value) in [(256, 0), (256, 0x7000_1003), (257, 1), (511, 0)] {
                    breaks(&mut program, top.plus(8 * position), value, 20);
                }
                changes_nothing(&mut program, top.plus(8 * 257), 0x20);
                breaks(&mut program, top.plus(LINKS + 8 * 256), MADE_AT_BOOT, 20);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_21_boots_ram_is_also_an_object() {
        with_mappings(|mut program| {
            let format = MACHINE.tables;
            let one = PhysAddr::new(BOOT_TABLES[3]);
            // A Page in use as a Thread, as a Page with a capability, in free RAM,
            // and in the CapTable.
            for object in [
                program.object(10).align_down(SizeBits::PAGE),
                program.object(16),
                PhysAddr::new(RAM + 0x3_0000),
                program.object(1),
            ] {
                let value = format.page_entry(object, Rights::ALL, false);
                breaks(&mut program, one.plus(8), value, 21);
            }
            // A table with a capability, one that is not aligned, and one outside
            // the RAM.
            let three = PhysAddr::new(BOOT_TABLES[1]);
            for table in [
                program.object(13),
                PhysAddr::new(BOOT_TABLES[2] + 0x1000),
                PhysAddr::new(0x8000),
            ] {
                breaks(&mut program, three, format.table_entry(table), 21);
            }
        });
    }

    /// A program with all interrupts and ports. Slots 10 to 12 hold interrupts 8 to
    /// 17, 10 to 11 and a copy of the latter, and slot 13 the ports 0x60 to 0x64. Slot 15
    /// holds the shares 4 and 5.
    /// Interrupt 1 is connected with the Notification in slot 14.
    fn with_ranges(test: impl FnOnce(Program)) {
        with_program(|mut program| {
            program.add_devices();
            program.add_shares();
            for (source, target, first, count) in [
                (INTERRUPTS, 10, 8, 10),
                (10, 11, 10, 2),
                (11, 12, 10, 2),
                (PORTS, 13, 0x60, 5),
                (SHARES, 15, 4, 2),
            ] {
                let (source, target) = (program.slot(source), program.slot(target));
                program.core.narrow(source, target, first, count).unwrap();
            }
            program.retype(ObjectType::Notification, 1, 14);
            let (interrupts, notification) = (program.slot(INTERRUPTS), program.slot(14));
            let bound = program.core.bind(interrupts, 1, Some(notification));
            assert!(bound.is_ok());
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    /// Replaces a capability, checks that this breaks `rule`, and undoes it.
    fn breaks_with(program: &mut Program, slot: SlotAddr, cap: Cap, rule: u8) {
        let old = program.core.cap(slot);
        store_cap(program.core.mem_mut(), slot, cap);
        assert_eq!(program.broken_rule(), Some(rule), "{cap:?} in {slot:?}");
        store_cap(program.core.mem_mut(), slot, old);
        assert_eq!(program.broken_rule(), None);
    }

    /// Puts a capability into an empty slot, as a child of `parent` after `after`.
    /// Checks that this breaks `rule`, and undoes it.
    fn breaks_as_child(
        program: &mut Program,
        cap: Cap,
        parent: SlotAddr,
        after: Option<SlotAddr>,
        rule: u8,
    ) {
        let slot = program.slot(50);
        let mem = program.core.mem_mut();
        store_cap(mem, slot, cap);
        crate::tree::insert(mem, parent, after, slot);
        assert_eq!(
            program.broken_rule(),
            Some(rule),
            "{cap:?} below {parent:?}"
        );
        let mem = program.core.mem_mut();
        crate::tree::remove(mem, slot);
        clear_slot(mem, slot);
        assert_eq!(program.broken_rule(), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_10_a_range_leaves_the_one_above() {
        with_ranges(|mut program| {
            let [below, ports] = [11, 13].map(|index| program.slot(index));
            for (first, count) in [(7, 2), (17, 2), (8, 11), (18, 1), (0, 177)] {
                let cap = Cap::Interrupts { first, count };
                breaks_with(&mut program, below, cap, 10);
            }
            let other_kind = Cap::Ports {
                first: 10,
                count: 2,
            };
            breaks_with(&mut program, below, other_kind, 10);
            let other_kind = Cap::Interrupts {
                first: 0x60,
                count: 5,
            };
            breaks_with(&mut program, ports, other_kind, 10);
            let shares = program.slot(15);
            for cap in [
                Cap::Ports { first: 4, count: 2 },
                Cap::Interrupts { first: 4, count: 2 },
            ] {
                breaks_with(&mut program, shares, cap, 10);
            }
            // Not even all shares may leave a smaller range.
            let some = Cap::Shares { first: 4, count: 2 };
            for (first, count) in [(3, 1), (3, 3), (5, 2), (6, 1), (0, 64)] {
                let cap = Cap::Shares { first, count };
                breaks_as_child(&mut program, cap, shares, None, 10);
            }
            assert_eq!(program.core.cap(shares), some);
            // The places of devices, which are no ports either.
            let devices = program.slot(DEVICES);
            let part = program.slot(51);
            program.core.narrow(devices, part, 24, 8).unwrap();
            for (first, count) in [(23, 1), (24, 9), (32, 1), (0, 65_536)] {
                let cap = Cap::Devices { first, count };
                breaks_as_child(&mut program, cap, part, None, 10);
            }
            let ports_there = Cap::Ports {
                first: 24,
                count: 8,
            };
            breaks_as_child(&mut program, ports_there, part, None, 10);
            // An object below a range, and a range below an object.
            let endpoint = Cap::Endpoint {
                object: PhysAddr::new(RAM),
                rights: Rights::ALL,
                badge: 0,
            };
            breaks_as_child(&mut program, endpoint, ports, None, 10);
            let cap = program.core.cap(below);
            let notification = program.slot(14);
            breaks_as_child(&mut program, cap, notification, None, 10);
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_11_a_range_between_objects() {
        with_ranges(|mut program| {
            let cap = Cap::Ports { first: 5, count: 1 };
            let (root, first) = (program.core.root(), program.slot(1));
            breaks_as_child(&mut program, cap, root, None, 11);
            breaks_as_child(&mut program, cap, root, Some(first), 11);
            let untyped = program.slot(4);
            breaks_as_child(&mut program, cap, untyped, None, 11);
            // An object behind the ranges.
            let object = Cap::Untyped {
                start: PhysAddr::new(1 << 40),
                size: SizeBits::PAGE,
                used: 0,
                device: true,
            };
            for last in [PORTS, DEVICES] {
                let last = program.slot(last);
                breaks_as_child(&mut program, object, root, Some(last), 11);
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_13_a_range_that_is_empty_or_too_long() {
        with_ranges(|mut program| {
            let (interrupts, ports) = (program.slot(12), program.slot(PORTS));
            for (first, count) in [(10, 0), (176, 2), (177, 1), (1, u64::MAX), (u64::MAX, 1)] {
                let cap = Cap::Interrupts { first, count };
                breaks_with(&mut program, interrupts, cap, 13);
            }
            for (first, count) in [(0, 0), (0, 65_537), (65_536, 1), (u64::MAX, u64::MAX)] {
                let cap = Cap::Ports { first, count };
                breaks_with(&mut program, ports, cap, 13);
            }
            let shares = program.slot(SHARES);
            for (first, count) in [(0, 0), (0, 65), (63, 2), (64, 1), (u64::MAX, 1)] {
                let cap = Cap::Shares { first, count };
                breaks_with(&mut program, shares, cap, 13);
            }
            let devices = program.slot(DEVICES);
            for (first, count) in [(0, 0), (0, 65_537), (65_536, 1), (u64::MAX, u64::MAX)] {
                let cap = Cap::Devices { first, count };
                breaks_with(&mut program, devices, cap, 13);
            }
        });
    }

    #[test]
    fn rule_6_device_memory_is_mapped_like_ram() {
        with_program(|mut program| {
            let (untyped, page) = (program.slot(10), program.slot(11));
            let start = PhysAddr::new(1 << 40);
            program
                .core
                .boot_untyped(untyped, start, SizeBits::PAGE, true);
            let one = Count::new(1).unwrap();
            let target = program.core.slots(program.table, 11, one).unwrap();
            let mut budget = Budget::new(NonZeroU32::MIN);
            let run = program
                .core
                .retype(untyped, ObjectType::Page, target, &mut budget);
            assert_eq!(run, Ok(Progress::Done));
            program.map_page(page, 0x5000, Rights::ALL).unwrap();
            assert_eq!(program.broken_rule(), None);
            let entry = mapped(&program, 11);
            let as_ram = MACHINE.tables.page_entry(start, Rights::ALL, false);
            breaks_anyway(&mut program, entry, as_ram, 6);
            // Collecting writes is fine.
            let combining = as_ram | MACHINE.tables.combine;
            program.core.mem_mut().write_entry(entry, combining);
            assert_eq!(program.broken_rule(), None);
        });
    }

    #[test]
    fn rule_6_ram_is_mapped_like_a_device() {
        with_program(|mut program| {
            program.retype(ObjectType::Page, 1, 10);
            let page = program.slot(10);
            program.map_page(page, 0x5000, Rights::ALL).unwrap();
            let entry = mapped(&program, 10);
            let as_ram = program.core.mem().read_entry(entry);
            for caching in [MACHINE.tables.device, MACHINE.tables.combine] {
                breaks_anyway(&mut program, entry, as_ram | caching, 6);
            }
        });
    }

    #[test]
    fn rule_24_device_memory_overlaps_the_ram() {
        with_program(|mut program| {
            // The kernel can reach this RAM, but nothing uses it.
            let unused = crate::testing::CONNECTIONS;
            let untyped = program.slot(10);
            let start = PhysAddr::new(1 << 40);
            program
                .core
                .boot_untyped(untyped, start, SizeBits::PAGE, true);
            assert_eq!(program.broken_rule(), None);
            let mem = program.core.mem_mut();
            crate::tree::remove(mem, untyped);
            clear_slot(mem, untyped);
            let cap = Cap::Untyped {
                start: PhysAddr::new(unused),
                size: SizeBits::PAGE,
                used: 0,
                device: true,
            };
            store_cap(mem, untyped, cap);
            let (root, before) = (program.core.root(), program.slot(3));
            crate::tree::insert(program.core.mem_mut(), root, Some(before), untyped);
            assert_eq!(program.broken_rule(), Some(24));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_25_a_connection_that_is_no_signal() {
        with_ranges(|mut program| {
            let connection = |number: u64| {
                let table = PhysAddr::new(crate::testing::CONNECTIONS);
                SlotAddr::in_container(table, 2 + number)
            };
            let notification = program.slot(14);
            let read_only = Rights {
                read: true,
                ..Rights::NONE
            };
            let object = program.object(14);
            let cap = Cap::Notification {
                object,
                rights: read_only,
                badge: 0,
            };
            breaks_with(&mut program, connection(1), cap, 25);
            // A slot that no interrupt uses counts too.
            for number in [2, 253] {
                let source = program.slot(13);
                let mem = program.core.mem_mut();
                let cap = Cap::Ports {
                    first: 0x60,
                    count: 5,
                };
                store_cap(mem, connection(number), cap);
                crate::tree::insert(mem, source, None, connection(number));
                assert_eq!(program.broken_rule(), Some(25));
                program.core.delete(connection(number));
                assert_eq!(program.broken_rule(), None);
            }
            // A program that can name the table.
            let table = SlotAddr::in_container(PhysAddr::new(crate::testing::CONNECTIONS), 1);
            let copy = program.slot(51);
            program.core.copy(table, copy, Rights::ALL, 0).unwrap();
            assert_eq!(program.broken_rule(), Some(25));
            program.core.delete(copy);
            assert_eq!(program.broken_rule(), None);
            // Slot 1 names another table.
            program.core.delete(connection(1));
            program.core.move_cap(table, copy).unwrap();
            assert_eq!(program.broken_rule(), Some(25));
            program.core.move_cap(copy, table).unwrap();
            assert_eq!(program.broken_rule(), None);
            assert_ne!(program.core.cap(notification), Cap::Empty);
        });
    }

    /// Runs `test` with two devices, at the places 24 and 25. They have the connections 0 and
    /// 1, with the DeviceSpaces in the slots 10 and 11. The first one has the number 130. The
    /// IOMMUs know all that.
    fn with_connections(test: impl FnOnce(Program)) {
        with_iommu(|mut program| {
            program.add_devices();
            program.retype(ObjectType::DeviceSpace, 2, 10);
            let [interrupts, devices] = [INTERRUPTS, DEVICES].map(|index| program.slot(index));
            for (place, space) in [(24, 10), (25, 11)] {
                let space = Some(program.slot(space));
                program.core.connect_device(devices, place, space).unwrap();
            }
            let given = program.core.message_of(interrupts, 130, devices, 24);
            assert_eq!(given, Ok((0xfee0_0000, 2)));
            assert_eq!(program.broken_rule(), None);
            assert!(program.core.take_iommu_work().is_some());
            assert_eq!(program.broken_rule(), None);
            test(program);
        });
    }

    /// Returns a slot of the kernel's list, by its index.
    fn in_list(index: u64) -> SlotAddr {
        SlotAddr::in_container(IOMMU.table, index)
    }

    /// Changes the list by hand, checks that this breaks `rule`, and undoes it.
    fn breaks_list(program: &mut Program, rule: u8, change: impl FnOnce(&mut Connections)) {
        let old = *program.core.connections();
        change(program.core.connections_mut());
        assert_eq!(program.broken_rule(), Some(rule));
        *program.core.connections_mut() = old;
        assert_eq!(program.broken_rule(), None);
    }

    /// The same while the flag says that there is something to tell the IOMMUs, so that rule 22
    /// allows more.
    fn breaks_flagged_list(program: &mut Program, change: impl FnOnce(&mut Connections)) {
        program.core.parts().1.flush_devices = true;
        assert_eq!(program.broken_rule(), None);
        breaks_list(program, 30, change);
        program.core.parts().1.flush_devices = false;
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_30_the_list_of_devices_names_wrong_places() {
        with_connections(|mut program| {
            // Twice the same, one that is refused, and a connection without a place.
            breaks_flagged_list(&mut program, |list| list.places[1] = Some(24));
            breaks_flagged_list(&mut program, |list| list.places[1] = Some(REFUSED));
            breaks_flagged_list(&mut program, |list| list.places[1] = None);
            // A number of a connection that does not exist, or that cannot.
            breaks_flagged_list(&mut program, |list| list.owners[2] = Some(2));
            breaks_flagged_list(&mut program, |list| list.owners[47] = Some(64));
            // A place without a DeviceSpace, although the flag is not set.
            breaks_list(&mut program, 30, |list| list.places[63] = Some(26));
            // With the flag, `revoke` may have emptied the slot.
            program.core.parts().1.flush_devices = true;
            program.core.connections_mut().places[63] = Some(26);
            assert_eq!(program.broken_rule(), None);
        });
    }

    /// Behind an IOMMU of Intel, whole ranges of places can be refused.
    #[test]
    fn rule_30_a_device_goes_past_the_caches() {
        let iommu = Some(crate::testing::INTEL);
        with_program_on(Machine { iommu, ..MACHINE }, |mut program| {
            program.add_devices();
            program.retype(ObjectType::DeviceSpace, 1, 10);
            let [devices, space] = [DEVICES, 10].map(|index| program.slot(index));
            let connected = program.core.connect_device(devices, 0xff, Some(space));
            assert_eq!(connected, Ok(()));
            for place in [0x100, 0x1ff, REFUSED] {
                breaks_flagged_list(&mut program, |list| list.places[0] = Some(place));
            }
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_30_the_table_for_devices_holds_something_else() {
        with_connections(|mut program| {
            // Another kind, in the slot of a connection, in one that is free, and in one that
            // no connection can have. For the last one, a DeviceSpace is wrong too.
            let ports = program.slot(PORTS);
            let space = program.slot(10);
            for (source, index) in [(ports, 4), (ports, 66), (space, 66), (space, 127)] {
                let target = in_list(index);
                program.core.copy(source, target, Rights::ALL, 0).unwrap();
                assert_eq!(program.broken_rule(), Some(30), "{index}");
                program.core.delete(target);
                program.core.parts().1.flush_devices = false;
                assert_eq!(program.broken_rule(), None);
            }
            // A program that can name the table.
            let (own, copy) = (in_list(1), program.slot(51));
            program.core.copy(own, copy, Rights::ALL, 0).unwrap();
            assert_eq!(program.broken_rule(), Some(30));
            program.core.delete(copy);
            assert_eq!(program.broken_rule(), None);
            // Slot 1 is empty, because the capability is somewhere else.
            program.core.move_cap(own, copy).unwrap();
            assert_eq!(program.broken_rule(), Some(30));
            program.core.move_cap(copy, own).unwrap();
            assert_eq!(program.broken_rule(), None);
        });
    }

    #[test]
    fn rule_30_a_list_without_an_iommu() {
        with_program(|mut program| {
            breaks_list(&mut program, 30, |list| list.places[0] = Some(24));
            breaks_list(&mut program, 30, |list| list.owners[0] = Some(0));
        });
    }

    #[test]
    #[cfg_attr(miri, ignore = "checks all rules many times, and Miri is slow")]
    fn rule_22_the_iommus_do_not_know_everything() {
        with_connections(|mut program| {
            let top = program.object(11);
            // A device, its DeviceSpace, its place, a number, and a place to block.
            breaks_list(&mut program, 22, |list| list.told[1] = None);
            breaks_list(&mut program, 22, |list| list.told[0] = Some((24, top)));
            breaks_list(&mut program, 22, |list| list.told[1] = Some((26, top)));
            breaks_list(&mut program, 22, |list| list.told[2] = Some((26, top)));
            breaks_list(&mut program, 22, |list| list.told_owners[2] = None);
            breaks_list(&mut program, 22, |list| list.told_owners[2] = Some(1));
            breaks_list(&mut program, 22, |list| list.block = Some(26));
            // A connection ends, and nobody says so.
            program.core.delete(in_list(3));
            assert_eq!(program.broken_rule(), None);
            program.core.parts().1.flush_devices = false;
            assert_ne!(program.broken_rule(), None);
            program.core.parts().1.flush_devices = true;
            assert!(program.core.take_iommu_work().is_some());
            assert_eq!(program.broken_rule(), None);
        });
    }
}
