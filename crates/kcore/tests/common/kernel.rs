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
use kcore::machine::{Machine, REGISTERS};
use kcore::ops::{BootObject, Budget, Core, Count, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;

use super::Deed;
use super::machine::{ADDRESS, BootSpace, fill_boot_tables};
use super::mem::Ram;
use super::model::{
    Access, By, Capability, Entry, Found, Held, Kind, Model, Picture, Place, Priorities, SLOT,
    State, Step, Thread, Tree, entry_address,
};

/// The calls that the tests make. Slots are given by address, and the caller has
/// found them with `find` first.
pub trait Kernel {
    fn boot_table(&mut self, object: u64, bits: u8) -> u64;
    fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool);
    fn boot_thread(&mut self, target: u64, object: u64);
    fn boot_space(&mut self, target: u64, space: &BootSpace);
    fn find(&self, place: Place) -> Result<u64, Error>;
    /// Looks for `count` neighbouring slots. `Slots` does not tell which ones it
    /// holds, so only the error can be checked here.
    fn find_run(&self, table: u64, first: u64, count: u64) -> Result<(), Error>;
    fn copy(&mut self, source: u64, target: u64, rights: Rights, badge: u64) -> Result<(), Error>;
    fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error>;
    fn delete(&mut self, slot: u64);
    /// Makes one of the short calls of M3.
    fn act(&mut self, deed: &Deed<u64>) -> Result<(), Error>;
    fn schedule(&mut self) -> Option<u64>;
    fn take_flush(&mut self) -> bool;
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
    /// Returns an entry for programs, or `None` if it is empty.
    fn entry(&self, table: u64, index: u64) -> Option<Entry>;
    /// Returns the live Thread at an address.
    fn thread(&self, address: u64) -> Thread;
    /// Returns the Ready Threads of each priority in their order.
    fn queues(&mut self) -> Priorities;
    fn current(&self) -> Option<u64>;
    fn top_table(&self) -> Option<u64>;
    /// Sets the bits that the processor may set by itself at any moment, in every
    /// entry that it could still remember.
    fn mark_entries_as_used(&mut self);
    /// Reaches RAM behind the back of the kernel, to break something. The model
    /// has no RAM.
    fn ram(&self) -> Option<&Ram> {
        None
    }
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
    /// The address and the number of slots of every container whose slots are in
    /// `known`. The size is not enough: a Thread and a CapTable of the same size
    /// can follow each other at one address.
    learned: BTreeSet<(u64, u64)>,
    machine: Machine,
    /// The tables that boot made without a capability.
    boot_tables: Vec<u64>,
    /// The address of every entry that was not empty at some moment since the
    /// last `take_flush`. The processor may remember those.
    remembered: BTreeSet<u64>,
    /// The buffer behind the window in `core`, which is declared, and so
    /// dropped, before it.
    ram: Ram,
}

/// Where a Thread keeps what, from "A Thread's 2,048 bytes" in
/// `docs/design/threads.md`.
pub mod offset {
    pub const STATE: u64 = 256;
    pub const PRIORITY: u64 = 264;
    pub const NEXT: u64 = 272;
    pub const PREVIOUS: u64 = 280;
    pub const REGISTERS: u64 = 288;
    pub const TURN: u64 = 480;
    pub const UNUSED: u64 = 488;
    pub const END: u64 = 2048;
    /// Where the back link of an entry is, counted from the entry.
    pub const BACK_LINK: u64 = 4096;
}

/// Stops a walk that would never end because the links form a loop.
const MOST_SLOTS: usize = 100_000;

impl Real {
    /// Starts the core with dirty RAM.
    pub fn new(start: u64, blocks: usize, root: u64, machine: Machine) -> Self {
        let (ram, window) = Ram::new(blocks, start);
        let core = Core::new(window, PhysAddr::new(root), machine);
        let known = BTreeMap::from([(core.root().address().raw(), core.root())]);
        Self {
            core,
            known: RefCell::new(known),
            first: None,
            learned: BTreeSet::new(),
            machine,
            boot_tables: Vec::new(),
            remembered: BTreeSet::new(),
            ram,
        }
    }

    /// Returns the objects of one kind that some slot in the tree names.
    fn named(tree: &Tree, kind: Kind) -> BTreeSet<u64> {
        let caps = tree.iter().filter_map(|(_, _, held)| held.cap());
        caps.filter(|cap| cap.kind == kind)
            .map(|cap| cap.address)
            .collect()
    }

    /// Reads an entry. Fails if it is neither empty nor sensible.
    fn read_entry(&self, table: u64, index: u64) -> Result<Option<Entry>, String> {
        let at = entry_address(table, index);
        let format = &self.machine.tables;
        let raw = self.ram.read(at) & !format.set_by_processor;
        let back = self.ram.read(at + offset::BACK_LINK);
        let by = match back {
            0 if raw == 0 => return Ok(None),
            0 => return Err(format!("entry {at:#x} is {raw:#x} without a back link")),
            u64::MAX => By::Boot,
            // Links are stored plus 1.
            link => By::Slot(link - 1),
        };
        let bits = raw & !ADDRESS;
        let page = format.pages.iter().position(|page| *page == bits);
        let access = match page {
            _ if bits == format.table => Access::Table,
            Some(access) => Access::Page {
                write: access % 2 == 1,
                execute: access / 2 == 1,
            },
            None => return Err(format!("entry {at:#x} has the bits {bits:#x}")),
        };
        let leads_to = raw & ADDRESS;
        Ok(Some(Entry {
            leads_to,
            access,
            by,
        }))
    }

    /// Reads all entries of a table for programs. A top table has only half as
    /// many, and the others must be those of the kernel.
    fn read_table(
        &self,
        table: u64,
        is_top: bool,
        nonsense: &mut Vec<String>,
    ) -> BTreeMap<u64, Entry> {
        let mut entries = BTreeMap::new();
        for index in 0..if is_top { 256 } else { 512 } {
            match self.read_entry(table, index) {
                Ok(Some(entry)) => drop(entries.insert(index, entry)),
                Ok(None) => {}
                Err(problem) => nonsense.push(problem),
            }
        }
        for index in if is_top { 256..512 } else { 0..0 } {
            let format = &self.machine.tables;
            let own = format
                .kernel
                .iter()
                .find(|(at, value)| u64::try_from(*at).unwrap() == index && *value != 0);
            let expected = own.map_or(0, |(_, value)| *value);
            let at = entry_address(table, index);
            let raw = self.ram.read(at) & !format.set_by_processor;
            if raw != expected || self.ram.read(at + offset::BACK_LINK) != 0 {
                nonsense.push(format!("the kernel's entry {at:#x} is {raw:#x}"));
            }
        }
        entries
    }

    /// Follows the queues from Thread to Thread. The core does not show its ends,
    /// so this starts at each Ready Thread without one before it.
    fn read_queues(&self, threads: &BTreeSet<u64>, nonsense: &mut Vec<String>) -> Priorities {
        let mut queues = Priorities::new();
        for first in threads {
            let link = |thread: u64, link| self.ram.read(thread + link).checked_sub(1);
            let state = self.ram.read(first + offset::STATE);
            if state != 1 || link(*first, offset::PREVIOUS).is_some() {
                if state != 1 && self.ram.read(first + offset::NEXT) != 0 {
                    nonsense.push(format!("{first:#x} has a link and is not Ready"));
                }
                continue;
            }
            let mut queue = vec![*first];
            let mut last = *first;
            while let Some(next) = link(last, offset::NEXT) {
                if !threads.contains(&next)
                    || queue.contains(&next)
                    || link(next, offset::PREVIOUS) != Some(last)
                {
                    nonsense.push(format!("{last:#x} has a wrong link to {next:#x}"));
                    break;
                }
                queue.push(next);
                last = next;
            }
            let priority = self.ram.read(first + offset::PRIORITY);
            if queues.insert(priority, queue).is_some() {
                nonsense.push(format!("priority {priority} has two queues"));
            }
        }
        queues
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
                && self.learned.insert((cap.address, cap.kind.slots(cap.bits)))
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
        Cap::PageTable { object, mapped } => Capability {
            mapped: mapped.map(PhysAddr::raw),
            ..new(Kind::PageTable, object)
        },
        Cap::AddressSpace { object } => new(Kind::AddressSpace, object),
        Cap::Page {
            object,
            rights,
            device,
            mapped,
        } => Capability {
            rights: Some(rights),
            device,
            mapped: mapped.map(PhysAddr::raw),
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

    fn boot_thread(&mut self, target: u64, object: u64) {
        let target = self.slot(target);
        let object = PhysAddr::new(object);
        self.core.boot_object(target, BootObject::Thread, object);
    }

    fn boot_space(&mut self, target: u64, space: &BootSpace) {
        fill_boot_tables(&self.ram, &self.machine.tables, space);
        let [top, lower @ ..] = space.tables;
        self.boot_tables.extend(lower);
        let target = self.slot(target);
        let top = PhysAddr::new(top);
        self.core.boot_object(target, BootObject::AddressSpace, top);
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

    fn act(&mut self, deed: &Deed<u64>) -> Result<(), Error> {
        let deed = deed.with(|slot| Ok::<_, Error>(self.slot(slot)))?;
        let core = &mut self.core;
        match deed {
            Deed::MapPage {
                page,
                space,
                address,
                access,
            } => core.map_page(page, space, address, access),
            Deed::MapTable {
                table,
                space,
                address,
            } => core.map_table(table, space, address),
            Deed::Unmap { slot } => core.unmap(slot),
            Deed::Attach {
                thread,
                index,
                source,
            } => core.attach(thread, index, source),
            Deed::SetRegisters {
                thread,
                entry,
                stack,
                argument,
            } => core.set_registers(thread, entry, stack, argument),
            Deed::SetPriority { thread, priority } => {
                core.set_priority(thread, Priority::new(priority)?)
            }
            Deed::BootStart { thread, priority } => {
                core.boot_start(thread, Priority::new(priority)?)
            }
            Deed::Start { thread } => core.start(thread),
            Deed::Stop { thread } => core.stop(thread),
            Deed::Yield => {
                core.yield_now();
                Ok(())
            }
            Deed::StopCurrent => {
                core.stop_current();
                Ok(())
            }
            Deed::Charge(used) => {
                core.charge(used);
                Ok(())
            }
            Deed::Save(registers) => {
                core.save_registers(&registers);
                Ok(())
            }
        }
    }

    fn schedule(&mut self) -> Option<u64> {
        self.core.schedule().map(PhysAddr::raw)
    }

    fn take_flush(&mut self) -> bool {
        self.remembered.clear();
        self.core.take_flush()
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

        let mut nonsense = Vec::new();
        let tops = Self::named(&tree, Kind::AddressSpace);
        let mut lower = Self::named(&tree, Kind::PageTable);
        lower.extend(&self.boot_tables);
        let mut tables = BTreeMap::new();
        for (table, is_top) in tops
            .iter()
            .map(|table| (*table, true))
            .chain(lower.iter().map(|table| (*table, false)))
        {
            tables.insert(table, self.read_table(table, is_top, &mut nonsense));
        }

        let named = Self::named(&tree, Kind::Thread);
        let threads = named.iter().map(|at| (*at, self.thread(*at))).collect();
        for at in &named {
            let rest = (offset::UNUSED..offset::END).step_by(8);
            if rest.into_iter().any(|byte| self.ram.read(at + byte) != 0) {
                nonsense.push(format!("unused bytes of Thread {at:#x} are not zero"));
            }
        }
        let queues = self.read_queues(&named, &mut nonsense);
        let current = self.current();
        let running = current.map(|at| self.thread(at));
        if self.core.time_left() != running.and_then(|thread| thread.left) {
            nonsense.push(format!("time_left is {:?}", self.core.time_left()));
        }
        if self.core.registers() != running.map(|thread| thread.registers) {
            nonsense.push(format!("registers are {:x?}", self.core.registers()));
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
            let is_thread = tree.iter().any(|(_, header, held)| {
                let kind = Kind::Thread;
                *header == at && *held == Held::Dying { kind, bits: 11 }
            });
            if is_thread && self.ram.read(at + offset::STATE) != 0 {
                nonsense.push(format!("the dying Thread {at:#x} is not Stopped"));
            }
            // `Cap::Dying` promises this about `position`.
            for index in 1..position {
                assert_eq!(slots[&(at + index * SLOT)], Held::Empty);
            }
            next = newer;
        }
        Picture {
            tree,
            slots,
            dying,
            tables,
            threads,
            queues,
            current,
            top: self.top_table(),
            nonsense,
        }
    }

    fn entry(&self, table: u64, index: u64) -> Option<Entry> {
        self.read_entry(table, index).unwrap()
    }

    fn thread(&self, address: u64) -> Thread {
        let word = |at| self.ram.read(address + at);
        let state = match word(offset::STATE) {
            0 => State::Stopped,
            1 => State::Ready,
            2 => State::Running,
            other => panic!("Thread {address:#x} has the state {other}"),
        };
        let mut registers = [0; REGISTERS];
        for (at, register) in (offset::REGISTERS..).step_by(8).zip(&mut registers) {
            *register = word(at);
        }
        Thread {
            state,
            priority: word(offset::PRIORITY),
            left: (state != State::Stopped).then(|| word(offset::TURN)),
            registers,
        }
    }

    fn queues(&mut self) -> Priorities {
        let threads = Self::named(&self.walk(false), Kind::Thread);
        let mut nonsense = Vec::new();
        let queues = self.read_queues(&threads, &mut nonsense);
        assert_eq!(nonsense, [""; 0]);
        queues
    }

    fn current(&self) -> Option<u64> {
        self.core.current().map(PhysAddr::raw)
    }

    fn top_table(&self) -> Option<u64> {
        self.core.top_table().map(PhysAddr::raw)
    }

    fn mark_entries_as_used(&mut self) {
        let tree = self.walk(false);
        let mut tables = Self::named(&tree, Kind::AddressSpace);
        tables.extend(Self::named(&tree, Kind::PageTable));
        tables.extend(&self.boot_tables);
        for table in tables {
            let entries = (0..512).map(|index| entry_address(table, index));
            let bits = self.machine.tables.set_by_processor;
            let filled = entries.filter(|at| self.ram.read(*at) & !bits != 0);
            self.remembered.extend(filled);
        }
        for at in &self.remembered {
            let used = self.ram.read(*at) | self.machine.tables.set_by_processor;
            self.ram.write(*at, used);
        }
    }

    fn ram(&self) -> Option<&Ram> {
        Some(&self.ram)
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
    /// `move` leaves the back link of an entry at the old slot.
    MoveForgetsBackLink,
    /// Unmapping a PageTable leaves what is mapped in it.
    UnmapKeepsContents,
    /// Deleting a mapped capability does not announce the old translation.
    DeleteForgetsFlush,
    /// `retype` clears RAM although the processor may remember old entries.
    ResetDoesNotWait,
    /// Emptying a table counts as one step.
    TablesCostNothing,
    /// A Thread that is displaced goes to the back of its queue.
    DisplacedGoesToBack,
    /// A Thread that is displaced gets a new turn.
    DisplacedGetsNewTurn,
    /// A Thread that yields keeps the rest of its turn.
    YieldKeepsTurn,
    /// A new priority puts a Ready Thread at the front.
    PriorityGoesToFront,
    /// `attach` leaves an old capability in the slot where it is.
    AttachKeepsOld,
}

impl Bug {
    /// Every bug.
    pub const ALL: [Self; 22] = [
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
        Self::MoveForgetsBackLink,
        Self::UnmapKeepsContents,
        Self::DeleteForgetsFlush,
        Self::ResetDoesNotWait,
        Self::TablesCostNothing,
        Self::DisplacedGoesToBack,
        Self::DisplacedGetsNewTurn,
        Self::YieldKeepsTurn,
        Self::PriorityGoesToFront,
        Self::AttachKeepsOld,
    ];

    /// Reports whether only the calls of M3 can show the bug.
    pub fn needs_address_spaces(self) -> bool {
        let at = Self::ALL.iter().position(|bug| *bug == self);
        at >= Self::ALL
            .iter()
            .position(|bug| *bug == Self::MoveForgetsBackLink)
    }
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
    /// - Resetting device memory ends a run, and waits for `take_flush`.
    /// - Finishing a table costs 32 more steps even if it was empty.
    /// - A run whose last step finished the work returns `Unfinished`.
    Cautious,
    /// Wrong in one way.
    Buggy(Bug),
}

impl Pretend {
    pub fn new(root: u64, machine: &Machine, manner: Manner) -> Self {
        Self {
            model: Model::new(root, machine),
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
            if self.has(Bug::ResetDoesNotWait) {
                after.sabotage().drop_flush();
            }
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
                Step::Waits => return Ok(Progress::Unfinished),
                Step::Reset { device: true, .. } if cautious && self.model.needs_flush() => {
                    return Ok(Progress::Unfinished);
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
            let table = match self.model.emptied() {
                Some(entries) => {
                    matches!(step, Step::Emptied | Step::Finished) && (entries > 0 || cautious)
                }
                None => false,
            };
            if table && !self.has(Bug::TablesCostNothing) {
                *left = left.saturating_sub(32);
            }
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

    fn boot_thread(&mut self, target: u64, object: u64) {
        self.model.boot_thread(target, object);
    }

    fn boot_space(&mut self, target: u64, space: &BootSpace) {
        self.model.boot_space(target, space);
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
        if self.has(Bug::MoveForgetsBackLink) {
            self.model.sabotage().leave_back_link(target, source);
        }
        Ok(())
    }

    fn delete(&mut self, slot: u64) {
        let parent = self.model.parent(slot);
        let flush = self.model.needs_flush();
        self.model.delete(slot);
        if self.has(Bug::DeleteForgetsFlush) && !flush {
            self.model.sabotage().drop_flush();
        }
        if let (true, Some(parent)) = (self.has(Bug::DeleteShufflesChildren), parent) {
            self.model.sabotage().rotate_children(parent);
        }
        if self.has(Bug::EmptyContainerVanishes) {
            self.model.sabotage().forget_dying();
        }
    }

    fn act(&mut self, deed: &Deed<u64>) -> Result<(), Error> {
        let before = self.model.clone();
        let current = before.current();
        let result = self.model.act(deed);
        result?;
        let bug = |bug| self.manner == Manner::Buggy(bug);
        match *deed {
            Deed::Unmap { slot } if bug(Bug::UnmapKeepsContents) => {
                let is_table = before.cap(slot).unwrap().kind == Kind::PageTable;
                if is_table && before.cap(slot).unwrap().mapped.is_none() {
                    self.model.sabotage().restore_entries(&before);
                }
            }
            Deed::Yield if bug(Bug::YieldKeepsTurn) => {
                if let Some(address) = current {
                    let left = before.thread(address).unwrap().left;
                    self.model.sabotage().thread(address).left = left;
                }
            }
            Deed::SetPriority { thread, priority } if bug(Bug::PriorityGoesToFront) => {
                let address = before.cap(thread).unwrap().address;
                if self.model.queue(priority).last() == Some(&address) {
                    self.model.sabotage().queue(priority).rotate_right(1);
                }
            }
            Deed::Attach { thread, index, .. } if bug(Bug::AttachKeepsOld) => {
                let slot = before.cap(thread).unwrap().address + index * SLOT;
                if before.cap(slot).is_some() {
                    self.model = before;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn schedule(&mut self) -> Option<u64> {
        let before = self.model.current();
        let now = self.model.schedule();
        if let Some(old) = before.filter(|_| before != now) {
            let priority = self.model.thread(old).unwrap().priority;
            if self.has(Bug::DisplacedGoesToBack) {
                self.model.sabotage().queue(priority).rotate_left(1);
            }
            if self.has(Bug::DisplacedGetsNewTurn) {
                let turn = self.model.thread(now.unwrap()).unwrap().left;
                self.model.sabotage().thread(old).left = turn;
            }
        }
        now
    }

    fn take_flush(&mut self) -> bool {
        self.model.take_flush()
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

    fn entry(&self, table: u64, index: u64) -> Option<Entry> {
        self.model.picture().tables[&table].get(&index).copied()
    }

    fn thread(&self, address: u64) -> Thread {
        self.model.thread(address).unwrap()
    }

    fn queues(&mut self) -> Priorities {
        self.model.picture().queues
    }

    fn current(&self) -> Option<u64> {
        self.model.current()
    }

    fn top_table(&self) -> Option<u64> {
        self.model.picture().top
    }

    fn mark_entries_as_used(&mut self) {}

    fn check(&self) -> Result<(), String> {
        self.model.check()
    }
}
