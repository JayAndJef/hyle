//! Checks the rules in `docs/spec/invariants.md`.
//!
//! `docs/design/capabilities.md` explains the method, and lists what these
//! checks cannot see. They follow links that may be wrong, so every loop has a
//! limit and every address is checked before it is used.

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Container, ObjectType, Rights};
use crate::ops::Core;
use crate::slot::SlotAddr;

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
    check_dying_list(core, contents.dying)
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
/// slot and the root.
const fn extent(cap: Cap, slot: SlotAddr) -> Option<Extent> {
    let (start, size, device) = match cap {
        Cap::Empty | Cap::Root => return None,
        // The header is the first slot of the container itself.
        Cap::Dying { container, .. } => (slot.address(), container_size(container), None),
        Cap::Untyped {
            start,
            size,
            device,
            ..
        } => (start, size, Some(device)),
        Cap::CapTable { object, size } => (object, size, None),
        Cap::Thread { object } => (object, SizeBits::THREAD, None),
        Cap::Endpoint { object, .. } | Cap::Notification { object, .. } | Cap::Reply { object } => {
            (object, SizeBits::SMALL_OBJECT, None)
        }
        Cap::PageTable { object } => (object, SizeBits::PAGE, None),
        Cap::Page { object, device, .. } => (object, SizeBits::PAGE, Some(device)),
    };
    Some(Extent {
        start: start.raw(),
        size,
        device,
    })
}

/// Returns the size of a container in bytes.
const fn container_size(container: Container) -> SizeBits {
    match container {
        Container::CapTable(size) => size,
        Container::Thread => SizeBits::THREAD,
    }
}

/// Returns how many slots a container has after its header.
const fn slot_count(container: Container) -> u64 {
    match container {
        Container::CapTable(size) => (size.bytes() / SlotAddr::SIZE).saturating_sub(1),
        Container::Thread => 3,
    }
}

/// Reports whether two capabilities name the same object: equal kind and
/// address. An Untyped never names the same object as another capability, and a
/// dying header names none.
fn same_object(a: Cap, b: Cap) -> bool {
    match (a, b) {
        (Cap::CapTable { object: a, .. }, Cap::CapTable { object: b, .. })
        | (Cap::Thread { object: a }, Cap::Thread { object: b })
        | (Cap::Endpoint { object: a, .. }, Cap::Endpoint { object: b, .. })
        | (Cap::Notification { object: a, .. }, Cap::Notification { object: b, .. })
        | (Cap::Reply { object: a }, Cap::Reply { object: b })
        | (Cap::PageTable { object: a }, Cap::PageTable { object: b })
        | (Cap::Page { object: a, .. }, Cap::Page { object: b, .. }) => a == b,
        _ => false,
    }
}

/// Returns the most slots the RAM can hold. A walk that visits more is in a
/// loop.
const fn slot_limit(core: &Core) -> u64 {
    core.mem().range().1 / SlotAddr::SIZE
}

/// Reports whether `len` bytes from `start` on lie in the RAM the core manages.
const fn in_ram(core: &Core, start: u64, len: u64) -> bool {
    let (ram, ram_len) = core.mem().range();
    match (start.checked_add(len), ram.raw().checked_add(ram_len)) {
        (Some(end), Some(ram_end)) => start >= ram.raw() && end <= ram_end,
        _ => false,
    }
}

/// Fails with rule 8 at `from` unless the slot it links to can be read.
const fn ensure_readable(core: &Core, slot: SlotAddr, from: SlotAddr) -> Result<(), Violation> {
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

/// Checks a slot against its parent (rules 4, 7, 10, 12 and 13).
fn check_below_parent(core: &Core, at: Position) -> Result<(), Violation> {
    let slot = at.slot;
    let child_cap = core.cap(slot);
    let parent_cap = core.cap(at.parent);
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
    if same_object(before_cap, after_cap) {
        return check_same_object(core, previous, slot);
    }
    let (Some(before), Some(after)) = (extent(before_cap, previous), extent(after_cap, slot))
    else {
        return ensure(false, 9, slot);
    };
    ensure(before.start <= after.start, 11, slot)?;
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
        _ => (Rights::NONE, 0),
    }
}

/// What the containers in the tree hold.
struct Contents {
    /// Non-empty slots, in live and dying containers.
    slots: u64,
    /// Dying containers.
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
        Cap::Thread { object } => Some((object, Container::Thread)),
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

/// Checks that the list of dying containers holds the `expected` dying headers
/// of the tree, each once (rule 14).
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
