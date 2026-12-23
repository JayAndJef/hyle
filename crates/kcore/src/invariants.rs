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

#[cfg(test)]
mod tests {
    //! Each test breaks one rule on purpose, because a checker that never
    //! complains would go unnoticed.

    use core::num::NonZeroU32;

    use super::*;
    use crate::mem::Window;
    use crate::mem::testing::{with_blocks, with_window};
    use crate::ops::{Budget, Count, Progress};
    use crate::slot::{Link, clear_slot, store_cap, store_link, store_used};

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
        let mut core = Core::new(mem, PhysAddr::new(START));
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
            let object = PhysAddr::new(START + 0x3000);
            store_cap(scene.core.mem_mut(), scene.first, Cap::PageTable { object });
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
            store_cap(scene.core.mem_mut(), scene.page, Cap::PageTable { object });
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
            container: Container::Thread,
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
}
