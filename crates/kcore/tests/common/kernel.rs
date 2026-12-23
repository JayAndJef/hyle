//! The two things the tests can run against: the real `Core`, and a stand-in
//! made from the model.
//!
//! The stand-in checks the tests themselves. An honest one must pass every test,
//! and one with a planted [`Bug`] must fail the random sequences.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use abi::Error;
use kcore::addr::{PhysAddr, SizeBits};
use kcore::cap::{Cap, Container, ObjectType, Rights};
use kcore::invariants::check_all;
use kcore::ops::{Budget, Core, Count, Progress};
use kcore::slot::SlotAddr;

use super::mem::Ram;
use super::model::{Capability, Found, Held, Kind, Model, Picture, Place, SLOT, Step, Tree};

/// The calls that the tests make. Slots are given by address, and the caller has
/// found them with `find` first.
pub trait Kernel {
    fn boot_table(&mut self, object: u64, bits: u8) -> u64;
    fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool);
    fn find(&self, place: Place) -> Result<u64, Error>;
    /// Looks for `count` neighbouring slots. `Slots` does not tell which ones it
    /// holds, so only the error can be checked here.
    fn find_run(&self, table: u64, first: u64, count: u64) -> Result<(), Error>;
    fn copy(&mut self, source: u64, target: u64, rights: Rights, badge: u64) -> Result<(), Error>;
    fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error>;
    fn delete(&mut self, slot: u64);
    /// Runs a long call once. Also returns how many steps are left.
    fn run(&mut self, call: &Found, steps: u32) -> (Result<Progress, Error>, u32);
    fn read_page(&self, page: u64, offset: u64, bytes: &mut [u8]) -> Result<(), Error>;
    fn write_page(&mut self, page: u64, offset: u64, bytes: &[u8]) -> Result<(), Error>;
    /// Returns the header of the container that has been dying the longest.
    fn oldest_dying(&self) -> Option<u64>;
    /// Returns what a slot of a live or dying container holds.
    fn held(&mut self, slot: u64) -> Held;
    /// Returns the tree, as in [`Picture::tree`].
    fn tree(&mut self) -> Tree;
    fn picture(&mut self) -> Picture;
    /// Checks the invariants.
    fn check(&self) -> Result<(), String>;
}

/// The code under test.
pub struct Real {
    core: Core,
    /// Every slot address the core has given out. `Core` takes a `SlotAddr`,
    /// which a test cannot make from a number. An entry can be stale, and the
    /// tests use one only while the model says that the slot exists.
    known: RefCell<BTreeMap<u64, SlotAddr>>,
    /// The slot that names the first table, once there is one.
    first: Option<SlotAddr>,
    /// The address and size of every container whose slots are in `known`.
    learned: BTreeSet<(u64, u8)>,
    /// The buffer behind the window in `core`, which is declared, and so
    /// dropped, before it.
    _ram: Ram,
}

/// Stops a walk that would never end because the links form a loop.
const MOST_SLOTS: usize = 100_000;

impl Real {
    /// Starts the core with dirty RAM.
    pub fn new(start: u64, blocks: usize, root: u64) -> Self {
        let (ram, window) = Ram::new(blocks, start);
        let core = Core::new(window, PhysAddr::new(root));
        let known = BTreeMap::from([(core.root().address().raw(), core.root())]);
        Self {
            core,
            known: RefCell::new(known),
            first: None,
            learned: BTreeSet::new(),
            _ram: ram,
        }
    }

    fn slot(&self, address: u64) -> SlotAddr {
        if let Some(slot) = self.known.borrow().get(&address) {
            return *slot;
        }
        // The tests name the slots of the first table without finding them.
        let first = self.first.unwrap();
        let index = (address - first.address().raw()) / SLOT + 1;
        let slot = self.core.slot(first, index).unwrap();
        assert_eq!(self.learn(slot), address);
        slot
    }

    fn learn(&self, slot: SlotAddr) -> u64 {
        let address = slot.address().raw();
        self.known.borrow_mut().insert(address, slot);
        address
    }

    /// Asks the core for a slot of the container that `via` names.
    fn look_up(&self, via: SlotAddr, container: Kind, index: u64) -> Result<SlotAddr, Error> {
        match container {
            Kind::Thread => self.core.thread_slot(via, index),
            _ => self.core.slot(via, index),
        }
    }

    /// Walks the whole tree. Learns the slots of the containers on the way, if
    /// `learn` is set.
    fn walk(&mut self, learn: bool) -> Tree {
        let mut tree = Vec::new();
        let mut ahead = vec![(0, self.core.root())];
        while let Some((depth, slot)) = ahead.pop() {
            assert!(tree.len() < MOST_SLOTS, "the tree has a loop");
            let held = held(self.core.cap(slot));
            tree.push((depth, slot.address().raw(), held));
            if learn
                && let Held::Cap(cap) = held
                && cap.kind.slots(cap.bits) > 0
                && self.learned.insert((cap.address, cap.bits))
            {
                for index in 1..=cap.kind.slots(cap.bits) {
                    let address = cap.address + index * SLOT;
                    let found = self.look_up(slot, cap.kind, index).unwrap();
                    assert_eq!(self.learn(found), address, "slot {index} of {cap:?}");
                }
            }
            if depth > 0 {
                ahead.extend(self.core.next_sibling(slot).map(|next| (depth, next)));
            }
            ahead.extend(self.core.first_child(slot).map(|child| (depth + 1, child)));
        }
        tree
    }
}

/// Translates a capability of the core into the terms of the model.
fn held(cap: Cap) -> Held {
    let new = |kind: Kind, object: PhysAddr| {
        let bits = kind.fixed_bits().unwrap_or(0);
        let mut cap = Capability::first(kind, object.raw(), bits, false);
        cap.rights = None;
        cap
    };
    Held::Cap(match cap {
        Cap::Empty => return Held::Empty,
        Cap::Root => return Held::Root,
        Cap::Dying { container, .. } => {
            let (kind, bits) = match container {
                Container::CapTable(size) => (Kind::CapTable, size.bits()),
                Container::Thread => (Kind::Thread, 11),
            };
            return Held::Dying { kind, bits };
        }
        Cap::Untyped {
            start,
            size,
            used,
            device,
        } => Capability {
            bits: size.bits(),
            used,
            device,
            ..new(Kind::Untyped, start)
        },
        Cap::CapTable { object, size } => Capability {
            bits: size.bits(),
            ..new(Kind::CapTable, object)
        },
        Cap::Thread { object } => new(Kind::Thread, object),
        Cap::Endpoint {
            object,
            rights,
            badge,
        } => Capability {
            rights: Some(rights),
            badge,
            ..new(Kind::Endpoint, object)
        },
        Cap::Notification {
            object,
            rights,
            badge,
        } => Capability {
            rights: Some(rights),
            badge,
            ..new(Kind::Notification, object)
        },
        Cap::Reply { object } => new(Kind::Reply, object),
        Cap::PageTable { object } => new(Kind::PageTable, object),
        Cap::Page {
            object,
            rights,
            device,
        } => Capability {
            rights: Some(rights),
            device,
            ..new(Kind::Page, object)
        },
    })
}

impl Kernel for Real {
    fn boot_table(&mut self, object: u64, bits: u8) -> u64 {
        let size = SizeBits::new(bits).unwrap();
        let slot = self.core.boot_table(PhysAddr::new(object), size);
        self.first = Some(slot);
        self.learn(slot)
    }

    fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool) {
        let size = SizeBits::new(bits).unwrap();
        let target = self.slot(target);
        self.core
            .boot_untyped(target, PhysAddr::new(start), size, device);
    }

    fn find(&self, place: Place) -> Result<u64, Error> {
        self.look_up(self.slot(place.via()), place.container(), place.index())
            .map(|slot| self.learn(slot))
    }

    fn find_run(&self, table: u64, first: u64, count: u64) -> Result<(), Error> {
        let count = Count::new(count).unwrap();
        self.core.slots(self.slot(table), first, count).map(drop)
    }

    fn copy(&mut self, source: u64, target: u64, rights: Rights, badge: u64) -> Result<(), Error> {
        let (source, target) = (self.slot(source), self.slot(target));
        self.core.copy(source, target, rights, badge)
    }

    fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error> {
        let (source, target) = (self.slot(source), self.slot(target));
        self.core.move_cap(source, target)
    }

    fn delete(&mut self, slot: u64) {
        self.core.delete(self.slot(slot));
    }

    fn run(&mut self, call: &Found, steps: u32) -> (Result<Progress, Error>, u32) {
        let mut budget = Budget::new(NonZeroU32::new(steps).unwrap());
        let result = match call {
            Found::Retype { source, order } => {
                let kind = ObjectType::new(order.numbers.0, order.numbers.1).unwrap();
                let count = Count::new(order.count).unwrap();
                let table = self.slot(order.table);
                let target = self.core.slots(table, order.first, count).unwrap();
                let source = self.slot(*source);
                self.core.retype(source, kind, target, &mut budget)
            }
            Found::Revoke { slot } => self.core.revoke(self.slot(*slot), &mut budget),
            Found::Sweep => Ok(self.core.sweep(&mut budget)),
        };
        (result, budget.left())
    }

    fn read_page(&self, page: u64, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        self.core.read_page(self.slot(page), offset, bytes)
    }

    fn write_page(&mut self, page: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.core.write_page(self.slot(page), offset, bytes)
    }

    fn oldest_dying(&self) -> Option<u64> {
        self.core.oldest_dying().map(|slot| slot.address().raw())
    }

    fn held(&mut self, slot: u64) -> Held {
        if !self.known.borrow().contains_key(&slot) {
            self.walk(true);
        }
        held(self.core.cap(self.slot(slot)))
    }

    fn tree(&mut self) -> Tree {
        self.walk(false)
    }

    fn picture(&mut self) -> Picture {
        let tree = self.walk(true);
        let mut slots = BTreeMap::new();
        for (_, at, held_here) in &tree {
            let (container, kind, bits) = match held_here {
                Held::Cap(cap) => (cap.address, cap.kind, cap.bits),
                Held::Dying { kind, bits } => (*at, *kind, *bits),
                _ => continue,
            };
            for index in 1..=kind.slots(bits) {
                let address = container + index * SLOT;
                slots
                    .entry(address)
                    .or_insert_with(|| held(self.core.cap(self.slot(address))));
            }
        }

        let mut dying = BTreeSet::new();
        let mut next = self.core.oldest_dying();
        while let Some(header) = next {
            let at = header.address().raw();
            assert!(dying.insert(at), "{at:#x} is on the list of dying twice");
            let Cap::Dying {
                position, newer, ..
            } = self.core.cap(header)
            else {
                panic!("{at:#x} is on the list of dying containers, but is not dying");
            };
            // `Cap::Dying` promises this about `position`.
            for index in 1..position {
                assert_eq!(slots[&(at + index * SLOT)], Held::Empty);
            }
            next = newer;
        }
        Picture { tree, slots, dying }
    }

    fn check(&self) -> Result<(), String> {
        check_all(&self.core).map_err(|broken| {
            let place = broken.place.raw();
            format!("check_all: rule {} is broken at {place:#x}", broken.rule)
        })
    }
}

/// A mistake that a kernel could make. The random sequences must find each one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bug {
    /// A copy becomes a sibling of its source.
    CopyIsSibling,
    /// A copy gets every right.
    CopyGainsRights,
    /// Children that `delete` hands on end up in the wrong place.
    DeleteShufflesChildren,
    /// `move` puts the capability in another place among its siblings.
    MoveShufflesSiblings,
    /// An empty container is finished at once, without becoming dying.
    EmptyContainerVanishes,
    /// A new Page has old data in it.
    PageHasOldData,
    /// `retype` looks for room before it looks at the target slots.
    RetypeChecksRoomFirst,
    /// One step of a reset clears more than 4,096 bytes.
    ResetInOneStep,
    /// `revoke` reports success when its budget is used up.
    RevokeStopsEarly,
    /// `revoke` takes the loss of its own capability on the way for success.
    RevokeMissesLoss,
    /// A run goes on after it has finished a container.
    RunsOnAfterFinish,
    /// `sweep` empties the youngest container first.
    SweepsYoungestFirst,
}

impl Bug {
    /// Every bug.
    pub const ALL: [Self; 12] = [
        Self::CopyIsSibling,
        Self::CopyGainsRights,
        Self::DeleteShufflesChildren,
        Self::MoveShufflesSiblings,
        Self::EmptyContainerVanishes,
        Self::PageHasOldData,
        Self::RetypeChecksRoomFirst,
        Self::ResetInOneStep,
        Self::RevokeStopsEarly,
        Self::RevokeMissesLoss,
        Self::RunsOnAfterFinish,
        Self::SweepsYoungestFirst,
    ];
}

/// A stand-in for the core that answers from a second copy of the model.
///
/// It counts skipped slots as steps, as the design says, which the model that
/// the tests compare with does not.
pub struct Pretend {
    model: Model,
    /// How many slots of each dying container it has passed.
    positions: BTreeMap<u64, usize>,
    manner: Manner,
}

/// How a stand-in behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manner {
    /// As the model does.
    Plain,
    /// Correct too, but different wherever the specification leaves a choice. So
    /// a test that this one fails asks for more than the specification does.
    ///
    /// - A step of a reset clears 1,024 bytes instead of 4,096.
    /// - Resetting device memory ends a run.
    /// - A run whose last step finished the work returns `Unfinished`.
    Cautious,
    /// Wrong in one way.
    Buggy(Bug),
}

impl Pretend {
    pub fn new(root: u64, manner: Manner) -> Self {
        Self {
            model: Model::new(root),
            positions: BTreeMap::new(),
            manner,
        }
    }

    fn has(&self, bug: Bug) -> bool {
        self.manner == Manner::Buggy(bug)
    }

    /// Passes an empty slot of a dying container, unless it is the last one.
    fn skip(&mut self, header: u64) -> bool {
        let slots = self.model.slots_of(header);
        let position = self.positions.entry(header).or_insert(0);
        let skips = *position + 1 < slots.len() && self.model.held(slots[*position]) == Held::Empty;
        *position += 1;
        skips
    }

    fn run_steps(&mut self, call: &Found, left: &mut u32) -> Result<Progress, Error> {
        let cautious = self.manner == Manner::Cautious;
        let budget = *left;
        loop {
            let mut after = self.model.clone();
            let step = after.step(call);
            match step {
                Step::Failed(error) => return Err(error),
                Step::Done if cautious && *left == 0 && *left < budget => {
                    return Ok(Progress::Unfinished);
                }
                Step::Done => {
                    self.model = after;
                    return Ok(Progress::Done);
                }
                Step::Reset { device: true, .. } => {
                    self.model = after;
                    if cautious {
                        *left -= 1;
                        return Ok(Progress::Unfinished);
                    }
                    continue;
                }
                _ if *left == 0 => return Ok(Progress::Unfinished),
                _ => *left -= 1,
            }
            if let (Step::Emptied | Step::Finished, Some(header)) =
                (step, self.model.next_container(call))
            {
                if self.skip(header) {
                    continue;
                }
                if step == Step::Finished {
                    self.positions.remove(&header);
                }
            }
            self.model = after;
            let ends = match step {
                Step::Finished => *call != Found::Sweep && !self.has(Bug::RunsOnAfterFinish),
                Step::Reset { source, before, .. } => {
                    if cautious {
                        self.model.set_used(source, before.saturating_sub(1024));
                    }
                    if self.has(Bug::ResetInOneStep) {
                        self.model.set_used(source, 0);
                    }
                    self.model.cap(source).unwrap().used == 0
                }
                _ => false,
            };
            if ends {
                return Ok(Progress::Unfinished);
            }
        }
    }
}

impl Kernel for Pretend {
    fn boot_table(&mut self, object: u64, bits: u8) -> u64 {
        self.model.boot_table(object, bits)
    }

    fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool) {
        self.model.boot_untyped(target, start, bits, device);
    }

    fn find(&self, place: Place) -> Result<u64, Error> {
        self.model.find(place)
    }

    fn find_run(&self, table: u64, first: u64, count: u64) -> Result<(), Error> {
        self.model.find_run(table, first, count).map(drop)
    }

    fn copy(&mut self, source: u64, target: u64, rights: Rights, badge: u64) -> Result<(), Error> {
        self.model.copy(source, target, rights, badge)?;
        if self.has(Bug::CopyIsSibling) {
            self.model.sabotage().promote_first_child(source);
        }
        if self.has(Bug::CopyGainsRights) {
            self.model.sabotage().grant_everything(target);
        }
        Ok(())
    }

    fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error> {
        self.model.move_cap(source, target)?;
        if self.has(Bug::MoveShufflesSiblings) {
            let parent = self.model.parent(target).unwrap();
            self.model.sabotage().rotate_children(parent);
        }
        Ok(())
    }

    fn delete(&mut self, slot: u64) {
        let parent = self.model.parent(slot);
        self.model.delete(slot);
        if let (true, Some(parent)) = (self.has(Bug::DeleteShufflesChildren), parent) {
            self.model.sabotage().rotate_children(parent);
        }
        if self.has(Bug::EmptyContainerVanishes) {
            self.model.sabotage().forget_dying();
        }
    }

    fn run(&mut self, call: &Found, steps: u32) -> (Result<Progress, Error>, u32) {
        if self.has(Bug::SweepsYoungestFirst) && *call == Found::Sweep {
            self.model.sabotage().reverse_dying();
        }
        let mut left = steps;
        let mut result = self.run_steps(call, &mut left);
        let bug = match self.manner {
            Manner::Buggy(bug) => Some(bug),
            _ => None,
        };
        match (call, bug) {
            (Found::Revoke { .. }, Some(Bug::RevokeStopsEarly))
                if result == Ok(Progress::Unfinished) =>
            {
                result = Ok(Progress::Done);
            }
            (Found::Revoke { .. }, Some(Bug::RevokeMissesLoss))
                if result.is_err() && left < steps =>
            {
                result = Ok(Progress::Done);
            }
            (Found::Retype { source, order }, Some(Bug::RetypeChecksRoomFirst))
                if result == Err(Error::SlotInUse) =>
            {
                let room = self.model.cap(*source).unwrap().size();
                if order.count << order.bits > room {
                    result = Err(Error::NotEnoughRam);
                }
            }
            (Found::Retype { order, .. }, Some(Bug::PageHasOldData))
                if result == Ok(Progress::Done)
                    && order.kind == Kind::Page
                    && !self.model.cap(order.target).unwrap().device =>
            {
                self.model.sabotage().stain_page(order.target);
            }
            _ => {}
        }
        (result, left)
    }

    fn read_page(&self, page: u64, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        self.model.read_page(page, offset, bytes)
    }

    fn write_page(&mut self, page: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.model.write_page(page, offset, bytes)
    }

    fn oldest_dying(&self) -> Option<u64> {
        self.model.next_container(&Found::Sweep)
    }

    fn held(&mut self, slot: u64) -> Held {
        self.model.held(slot)
    }

    fn tree(&mut self) -> Tree {
        self.model.picture().tree
    }

    fn picture(&mut self) -> Picture {
        self.model.picture()
    }

    fn check(&self) -> Result<(), String> {
        self.model.check()
    }
}
