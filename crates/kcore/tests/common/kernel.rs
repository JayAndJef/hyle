//! The two things the tests can run against: the real `Core`, and a stand-in
//! made from the model.
//!
//! The stand-in checks the tests themselves. An honest one must pass every test,
//! and one with a planted [`Bug`] must fail the random sequences.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use abi::Error;
use kcore::addr::{PhysAddr, ProgramAddr, SizeBits};
use kcore::calls::handle;
use kcore::cap::{Cap, Container, ObjectType, Reader, Rights, ThreadSize};
use kcore::invariants::check_all;
use kcore::iommu::{DeviceEntry, IommuWork};
use kcore::machine::{Machine, REGISTERS, RegisterFormat, VECTOR_BYTES, VectorFormat};
use kcore::ops::{BootObject, Budget, Core, Count, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;

use super::device::Work;
use super::machine::{ADDRESS, BootSpace, Charge, fill_boot_tables};
use super::mem::Ram;
use super::model::{
    Access, By, Capability, Contents, Entry, Found, Held, Kind, Model, Picture, Place, Priorities,
    SLOT, State, Step, Thread, Told, Tree, Vectors, entry_address,
};
use super::wires::{TIMER, interrupt, sources};
use super::{
    ACKNOWLEDGE, BIND, CONNECT_DEVICE, Deed, NARROW, PORT_IN, PORT_OUT, RECV, REPLY_RECV,
    SET_TIMER, SIGNAL,
};

/// The calls that the tests make. Slots are given by address, and the caller has
/// found them with `find` first.
pub trait Kernel {
    fn boot_table(&mut self, object: u64, bits: u8) -> u64;
    fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool);
    fn boot_thread(&mut self, target: u64, object: u64);
    fn boot_space(&mut self, target: u64, space: &BootSpace);
    /// Makes the kernel's table for connections. The computer has the interrupts of
    /// [`wire`](super::wires::wire).
    fn boot_interrupts(&mut self, table: u64);
    fn boot_ranges(&mut self, interrupts: u64, ports: u64, devices: u64);
    fn find(&self, place: Place) -> Result<u64, Error>;
    /// Looks for `count` neighbouring slots. `Slots` does not tell which ones it
    /// holds, so only the error can be checked here.
    fn find_run(&self, table: u64, first: u64, count: u64) -> Result<(), Error>;
    fn copy(&mut self, source: u64, target: u64, rights: Rights, badge: u64) -> Result<(), Error>;
    fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error>;
    fn delete(&mut self, slot: u64);
    /// Makes one of the short calls of M3.
    fn act(&mut self, deed: &Deed<u64>) -> Result<(), Error>;
    /// Enters the kernel for a call that finishes in one run: saves the registers
    /// in the current Thread and handles the call that they ask for.
    fn enter(&mut self, registers: &[u64; REGISTERS]) -> Option<Work>;
    /// The current Thread caused a fault. Returns whether anybody is told.
    fn fault(&mut self, words: [u64; 4]) -> bool;
    /// An interrupt has come. Returns whether its line must be masked.
    fn interrupt(&mut self, number: u64) -> bool;
    /// Hands over what `port_in` has read.
    fn set_port_value(&mut self, value: u32);
    fn has_connection(&self) -> bool;
    fn schedule(&mut self) -> Option<u64>;
    /// Lets the program of the current Thread run: it looks at its vector registers,
    /// and then puts `mark` into every word of them. Does nothing without a current
    /// Thread.
    fn use_vectors(&mut self, mark: u64) -> Option<Vectors>;
    /// Lets the processor and the IOMMUs forget what is not true any more. Returns whether
    /// the processor had to.
    fn take_flush(&mut self) -> bool;
    /// Returns what the IOMMUs know.
    fn told(&self) -> Told;
    /// Runs a long call once. Also returns how many steps are left.
    fn run(&mut self, call: &Found, steps: u32) -> (Result<Progress, Error>, u32);
    fn read_page(&self, page: u64, offset: u64, bytes: &mut [u8]) -> Result<(), Error>;
    fn write_page(&mut self, page: u64, offset: u64, bytes: &[u8]) -> Result<(), Error>;
    /// Returns the header of the dying object that `sweep` takes next.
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
    /// Returns the Threads that wait at an Endpoint or Notification, in their
    /// order.
    fn waiting_at(&mut self, object: u64) -> Vec<u64>;
    /// Returns the callers of a live Endpoint, in their order.
    fn callers_of(&mut self, endpoint: u64) -> Vec<u64>;
    /// Returns the bits of a live Notification.
    fn bits(&self, notification: u64) -> u64;
    /// Returns the Thread that a live Reply names.
    fn user_of(&self, reply: u64) -> Option<u64>;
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
    /// What the IOMMUs were told: the top table and the number of the connection of each
    /// place, and the connection of each number for messages.
    devices: BTreeMap<u16, (u64, u8)>,
    messages: BTreeMap<u64, u8>,
    /// The vector registers, and for which size of Thread they were loaded last.
    processor: [u8; VECTOR_BYTES],
    loaded: ThreadSize,
    /// What the kernel and the core exchange. It keeps what is in it, as in the
    /// kernel.
    buffer: [u8; VECTOR_BYTES],
    /// The buffer behind the window in `core`, which is declared, and so
    /// dropped, before it.
    ram: Ram,
}

/// Where a Thread keeps what, from "The bytes of a Thread" in
/// `docs/design/threads.md` and "One waiting place per Thread" in
/// `docs/design/messages.md`.
pub mod offset {
    pub const STATE: u64 = 256;
    pub const PRIORITY: u64 = 264;
    pub const NEXT: u64 = 272;
    pub const PREVIOUS: u64 = 280;
    pub const REGISTERS: u64 = 288;
    pub const TURN: u64 = 480;
    /// The object where it waits, or the Endpoint whose caller it is, plus 1.
    pub const AT: u64 = 488;
    /// Its Reply, plus 1.
    pub const REPLY: u64 = 496;
    pub const BADGE: u64 = 504;
    /// Four words about a fault.
    pub const WORDS: u64 = 512;
    /// The Notification that it uses in `recv`, plus 1.
    pub const NOTIFICATION: u64 = 544;
    /// 0 for 2,048 bytes, 1 for 4,096.
    pub const SIZE: u64 = 552;
    /// The first of the bytes that nobody uses, apart from the next five words.
    pub const UNUSED: u64 = 560;
    /// The Reply of the request that it works on, plus 1. This word and the next two are 0
    /// without a request.
    pub const REQUEST: u64 = 576;
    /// Its place in the chain of its client.
    pub const PLACE: u64 = 584;
    /// 1 if it pays for itself.
    pub const PAYS_ITSELF: u64 = 592;
    /// Its place in its queue. This word and the next one are 0 unless it is Ready.
    pub const TICKET: u64 = 600;
    /// Which ring of its queue it is in, plus 1.
    pub const GROUP: u64 = 608;
    pub const VECTORS: u64 = 640;
    /// In an Endpoint or Notification: the first Thread that waits, plus 1. In a
    /// Notification also the one that uses it in `recv`. In a Reply: its Thread,
    /// plus 1.
    pub const FIRST: u64 = 48;
    /// In a Notification: the bits.
    pub const BITS: u64 = 56;
    /// In a Reply: the Thread that works on its request, plus 1.
    pub const SERVER: u64 = 56;
    /// In a live Endpoint: its first caller, plus 1.
    pub const CALLERS: u64 = 56;
    /// Where the back link of an entry is, counted from the entry.
    pub const BACK_LINK: u64 = 4096;
}

/// The number of the state Receiving.
const RECEIVING: u64 = 6;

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
            devices: BTreeMap::new(),
            messages: BTreeMap::new(),
            processor: [0xee; VECTOR_BYTES],
            loaded: ThreadSize::Small,
            buffer: [0xdd; VECTOR_BYTES],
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

    /// Does what the core asks for, as if there were IOMMUs, and checks that it makes sense.
    fn tell(&mut self, work: &IommuWork) {
        for (number, change) in (128..).zip(work.messages) {
            if let Some((old, new)) = change {
                let before = match new {
                    Some(new) => self.messages.insert(number, new),
                    None => self.messages.remove(&number),
                };
                assert_eq!(before, old, "the old owner of number {number}");
            }
        }
        for (place, entry) in work.entries.into_iter().flatten() {
            if let DeviceEntry::Connected { top, connection } = entry {
                let named = work.places[usize::from(connection)];
                assert_eq!(named, Some(place), "the place of connection {connection}");
                self.devices.insert(place, (top.raw(), connection));
            } else {
                self.devices.remove(&place);
            }
        }
        for (place, (_, connection)) in &self.devices {
            // Whatever has changed in a DeviceSpace, all its devices must forget it.
            let forgets = work.domains >> connection & 1 == 1;
            assert!(forgets, "the device at {place:#x} remembers old entries");
        }
    }

    /// Reads an entry for a device. Its capability says that an IOMMU reads it, and the bits
    /// must be those of such an entry and nothing else. Which kind it is follows from them.
    fn read_device_entry(&self, at: u64, by: By) -> Result<Entry, String> {
        let format = &self.machine.device_tables;
        // An IOMMU changes no entry, so every bit counts.
        let raw = self.ram.read(at);
        let bits = raw & !ADDRESS;
        let level = format.tables.iter().position(|table| *table == bits);
        let access = match level {
            Some(_) => Access::Table,
            None if bits == format.page | format.read => Access::Page {
                write: false,
                execute: false,
            },
            None if bits == format.page | format.read | format.write => Access::Page {
                write: true,
                execute: false,
            },
            None => return Err(format!("entry {at:#x} for a device has the bits {bits:#x}")),
        };
        Ok(Entry {
            leads_to: raw & ADDRESS,
            access,
            device: false,
            combine: false,
            device_level: Some(level.map_or(0, |level| level + 1)),
            by,
        })
    }

    /// Reports whether the capability in a slot is mapped for a device.
    fn is_for_device(&self, slot: u64) -> bool {
        let slot = self.known.borrow().get(&slot).copied();
        let mapped = slot.and_then(|slot| match self.core.cap(slot) {
            Cap::Page { mapped, .. } | Cap::PageTable { mapped, .. } => mapped,
            _ => None,
        });
        mapped.is_some_and(|mapping| mapping.reader == Reader::Iommu)
    }

    /// Reports whether the entry at this address is for a device, by the back link beside it.
    fn leads_a_device(&self, at: u64) -> bool {
        let link = self.ram.read(at + offset::BACK_LINK);
        link != 0 && link != u64::MAX && self.is_for_device(link - 1)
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
        if let By::Slot(slot) = by
            && self.is_for_device(slot)
        {
            return self.read_device_entry(at, by).map(Some);
        }
        // "RAM is cached, and device memory is either not cached or marked for Combine":
        // all the bits of one of the two ways for device memory, or none of them.
        let ways = format.device | format.combine;
        let (device, combine) = match raw & ways {
            way if way == format.device => (true, false),
            way if way == format.combine => (true, true),
            0 => (false, false),
            way => return Err(format!("entry {at:#x} has the caching bits {way:#x}")),
        };
        let bits = raw & !ADDRESS & !ways;
        let page = format.pages.iter().position(|page| *page == bits);
        // On x86-64, a Page with every access has the same bits as a table. What the
        // capability names tells them apart.
        let maps_page = match by {
            By::Slot(slot) => {
                let slot = self.known.borrow().get(&slot).copied();
                slot.is_some_and(|slot| matches!(self.core.cap(slot), Cap::Page { .. }))
            }
            By::Boot => false,
        };
        let access = match page {
            _ if bits == format.table && !maps_page => Access::Table,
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
            device,
            combine,
            device_level: None,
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

    /// Reads the queues. Each consists of rings, one for each group of Threads, and the
    /// tickets say what the order in the whole queue is. The core does not show where its
    /// rings begin, so this follows each one from any of its Threads.
    fn read_queues(&self, threads: &BTreeSet<u64>, nonsense: &mut Vec<String>) -> Priorities {
        let read = |thread: u64, field| self.ram.read(thread + field);
        let mut rings: BTreeMap<(u64, u64), Vec<u64>> = BTreeMap::new();
        for thread in threads {
            if read(*thread, offset::STATE) != 1 {
                let is_linked = [offset::NEXT, offset::PREVIOUS].map(|link| read(*thread, link));
                // Those that wait at an object are in its ring.
                let in_ring = read(*thread, offset::AT) != 0;
                if !in_ring && is_linked != [0; 2] {
                    nonsense.push(format!("{thread:#x} has a link and is in no queue"));
                }
                continue;
            }
            let place = (
                read(*thread, offset::PRIORITY),
                read(*thread, offset::GROUP),
            );
            if rings.get(&place).is_some_and(|ring| ring.contains(thread)) {
                continue;
            }
            let mut ring = vec![*thread];
            let mut last = *thread;
            loop {
                let next = read(last, offset::NEXT).wrapping_sub(1);
                if !threads.contains(&next) || read(next, offset::PREVIOUS) != last + 1 {
                    nonsense.push(format!("{last:#x} has a wrong link to {next:#x}"));
                    break;
                }
                if next == *thread {
                    break;
                }
                if ring.contains(&next) {
                    nonsense.push(format!("{last:#x} leads back to {next:#x}"));
                    break;
                }
                ring.push(next);
                last = next;
            }
            // The first one has the lowest ticket, and from there on they rise.
            let ticket = |thread: &u64| read(*thread, offset::TICKET);
            let first = (0..ring.len()).min_by_key(|index| ticket(&ring[*index]));
            ring.rotate_left(first.unwrap());
            if !ring.is_sorted_by(|one, next| ticket(one) < ticket(next)) {
                nonsense.push(format!("the tickets of {ring:x?} do not rise"));
            }
            if rings.insert(place, ring).is_some() {
                nonsense.push(format!("{place:?} has two rings"));
            }
        }
        let mut queues = Priorities::new();
        for ((priority, _), ring) in rings {
            queues.entry(priority).or_default().extend(ring);
        }
        for queue in queues.values_mut() {
            queue.sort_by_key(|thread| read(*thread, offset::TICKET));
        }
        queues
    }

    /// Returns the Thread that uses a Notification in `recv`. "The state of the Thread
    /// in byte 48 says what it means. If it is Receiving, it is the one receiver." Such a
    /// Thread names the Notification too. If it does not, this must be a ring.
    fn receiver_of(&self, object: u64, threads: &BTreeSet<u64>) -> Option<u64> {
        let first = self.ram.read(object + offset::FIRST).checked_sub(1)?;
        let receives =
            threads.contains(&first) && self.ram.read(first + offset::STATE) == RECEIVING;
        let names = |thread| self.ram.read(thread + offset::NOTIFICATION);
        (receives && names(first) == object + 1).then_some(first)
    }

    /// Follows the ring of Threads that starts at the word `start` of an Endpoint or
    /// Notification: `FIRST` for the queue, and `CALLERS`. "The last Thread's `next` is the first one, and the first one's `previous` is the
    /// last."
    fn read_ring(
        &self,
        object: u64,
        start: u64,
        threads: &BTreeSet<u64>,
        nonsense: &mut Vec<String>,
    ) -> Vec<u64> {
        let mut ring = Vec::new();
        if start == offset::FIRST && self.receiver_of(object, threads).is_some() {
            return ring;
        }
        let mut next = self.ram.read(object + start).checked_sub(1);
        while let Some(thread) = next {
            if !threads.contains(&thread) || ring.contains(&thread) {
                nonsense.push(format!("the ring of {object:#x} leads to {thread:#x}"));
                break;
            }
            ring.push(thread);
            next = self.ram.read(thread + offset::NEXT).checked_sub(1);
            match next {
                None => nonsense.push(format!("the ring of {object:#x} ends at {thread:#x}")),
                Some(after) if threads.contains(&after) => {
                    if self.ram.read(after + offset::PREVIOUS) != thread + 1 {
                        nonsense.push(format!("{after:#x} has a wrong link to {thread:#x}"));
                    }
                }
                Some(_) => {}
            }
            if next == ring.first().copied() {
                break;
            }
        }
        ring
    }

    /// Reads who waits where, what Notifications hold and whom Replies name.
    fn read_small_objects(&self, tree: &Tree, seen: &mut Picture) {
        let threads: BTreeSet<u64> = seen.threads.keys().copied().collect();
        let mut nonsense = Vec::new();
        for kind in [Kind::Endpoint, Kind::Notification, Kind::Reply] {
            for object in Self::named(tree, kind) {
                let first = self.ram.read(object + offset::FIRST);
                let bits = self.ram.read(object + offset::BITS);
                match kind {
                    Kind::Reply if first != 0 => {
                        seen.replies.insert(object, first - 1);
                    }
                    Kind::Notification if bits != 0 => {
                        seen.bits.insert(object, bits);
                    }
                    _ => {}
                }
                // Rule 15.
                let is_zero = |byte| self.ram.read(object + byte) == 0;
                if !(0..offset::FIRST).step_by(8).all(is_zero) {
                    nonsense.push(format!("the {kind:?} {object:#x} is not zero"));
                }
                // Rule 29.
                let server = bits.checked_sub(1);
                if kind == Kind::Reply
                    && let Some(server) = server
                    && !(threads.contains(&server)
                        && self.ram.read(server + offset::REQUEST) == object + 1)
                {
                    nonsense.push(format!("{server:#x} does not work for {object:#x}"));
                }
            }
        }
        for object in Self::named(tree, Kind::Endpoint) {
            let ring = self.read_ring(object, offset::CALLERS, &threads, &mut nonsense);
            if !ring.is_empty() {
                seen.callers.insert(object, ring);
            }
        }
        let live = [Kind::Endpoint, Kind::Notification].map(|kind| Self::named(tree, kind));
        let dying = tree.iter().filter_map(|(_, header, held)| match held {
            Held::Dying {
                kind: Kind::Endpoint | Kind::Notification,
                ..
            } => Some(*header),
            _ => None,
        });
        for object in live.into_iter().flatten().chain(dying) {
            let ring = self.read_ring(object, offset::FIRST, &threads, &mut nonsense);
            if !ring.is_empty() {
                seen.waiting.insert(object, ring);
            }
            if let Some(receiver) = self.receiver_of(object, &threads) {
                seen.receivers.insert(object, receiver);
            }
        }
        for thread in &threads {
            let names = self.ram.read(thread + offset::NOTIFICATION);
            let mut pairs = seen.receivers.iter();
            let used = pairs.find(|(_, receiver)| *receiver == thread);
            if names != used.map_or(0, |(object, _)| object + 1) {
                nonsense.push(format!("Thread {thread:#x} names {names:#x} - 1"));
            }
            nonsense.extend(self.wrong_request(*thread, &seen.replies));
            let reply = self.ram.read(thread + offset::REQUEST).checked_sub(1);
            if let Some(caller) = reply.and_then(|reply| seen.replies.get(&reply)) {
                seen.servers.insert(*thread, *caller);
            }
        }
        seen.nonsense.append(&mut nonsense);
    }

    /// Checks the request that a live Thread works on. No Thread uses a share here, so
    /// each caller is a client itself, and each server pays for itself.
    fn wrong_request(&self, thread: u64, replies: &BTreeMap<u64, u64>) -> Option<String> {
        let reply = self.ram.read(thread + offset::REQUEST).checked_sub(1)?;
        let is_live = replies.contains_key(&reply);
        let names_back = is_live && self.ram.read(reply + offset::SERVER) == thread + 1;
        let caller = replies.get(&reply).map(|caller| self.thread(*caller).state);
        let has_caller = matches!(
            caller,
            Some(State::AwaitingAnswer { .. } | State::AwaitingFaultAnswer { .. })
        );
        let is_first = self.ram.read(thread + offset::PLACE) == 1;
        let pays_itself = self.ram.read(thread + offset::PAYS_ITSELF) == 1;
        let is_right = names_back && has_caller && is_first && pays_itself;
        (!is_right).then(|| format!("Thread {thread:#x} works for {reply:#x}"))
    }

    /// Checks that the fields for waiting hold what the state needs and nothing
    /// else, as the table in "One waiting place per Thread" says.
    fn unused_fields(&self, thread: u64, state: State) -> Option<String> {
        let (badge, words) = match state {
            State::Sending { badge, .. } | State::Calling { badge, .. } => (badge, [0; 4]),
            State::Faulting { badge, words, .. } => (badge, words),
            _ => (0, [0; 4]),
        };
        let stored = |object: Option<u64>| object.map_or(0, |object| object + 1);
        let [one, two, three, four] = words;
        let at = stored(state.at().or(state.via()));
        let reply = stored(state.reply());
        let expected = [at, reply, badge, one, two, three, four];
        let mut found = (offset::AT..offset::NOTIFICATION).step_by(8);
        let wrong = expected
            .into_iter()
            .any(|value| Some(value) != found.next().map(|byte| self.ram.read(thread + byte)));
        wrong.then(|| format!("Thread {thread:#x} is {state:x?} and has other fields set"))
    }

    /// Reports whether a Thread has something other than zeros in the bytes that it
    /// does not use: before the vector registers and after them.
    fn has_unused_bytes_set(&self, thread: u64, is_large: bool) -> bool {
        let (size, end) = if is_large {
            (ThreadSize::Large, 4096)
        } else {
            (ThreadSize::Small, 2048)
        };
        let saved = u64::try_from(vector_bytes(&self.machine.vectors, size)).unwrap();
        let is_ready = self.ram.read(thread + offset::STATE) == 1;
        let has_request = self.ram.read(thread + offset::REQUEST) != 0;
        let request = [offset::REQUEST, offset::PLACE, offset::PAYS_ITSELF];
        let is_used = |byte: &u64| {
            is_ready && [offset::TICKET, offset::GROUP].contains(byte)
                || has_request && request.contains(byte)
        };
        let before = (offset::UNUSED..offset::VECTORS)
            .step_by(8)
            .filter(|byte| !is_used(byte));
        let after = (offset::VECTORS + saved..end).step_by(8);
        { before.chain(after) }.any(|byte| self.ram.read(thread + byte) != 0)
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

/// Returns how many bytes of vector registers a Thread of this size has.
fn vector_bytes(format: &VectorFormat, size: ThreadSize) -> usize {
    match size {
        ThreadSize::Small => format.small,
        ThreadSize::Large => format.large,
    }
}

/// Says what these vector registers hold.
fn contents(format: &VectorFormat, bytes: &[u8]) -> Contents {
    let (words, []) = bytes.as_chunks::<8>() else {
        return Contents::Rubbish;
    };
    let words: Vec<u64> = words.iter().map(|word| u64::from_le_bytes(*word)).collect();
    let mut first = vec![0; words.len()];
    for (position, value) in format.initial {
        first[position] = value;
    }
    if words == first {
        Contents::First
    } else if words.iter().all(|word| *word == words[0]) {
        Contents::Mark(words[0])
    } else {
        Contents::Rubbish
    }
}

/// Returns the power of two that is the size of such a Thread.
fn thread_bits(size: ThreadSize) -> u8 {
    match size {
        ThreadSize::Small => 11,
        ThreadSize::Large => 12,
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
                Container::Thread(size) => (Kind::Thread, thread_bits(size)),
                Container::Endpoint => (Kind::Endpoint, 6),
                Container::Notification => (Kind::Notification, 6),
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
        Cap::Thread { object, size } => Capability {
            bits: thread_bits(size),
            ..new(Kind::Thread, object)
        },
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
        Cap::Interrupts { first, count } => Capability::range(Kind::Interrupts, first, count),
        Cap::Ports { first, count } => Capability::range(Kind::Ports, first, count),
        Cap::Devices { first, count } => Capability::range(Kind::Devices, first, count),
        Cap::Shares { .. } => panic!("the model has no shares"),
        Cap::PageTable { object, mapped } => Capability {
            mapped: mapped.map(|mapping| mapping.entry.raw()),
            ..new(Kind::PageTable, object)
        },
        Cap::AddressSpace { object } => new(Kind::AddressSpace, object),
        Cap::DeviceSpace { object } => new(Kind::DeviceSpace, object),
        Cap::Page {
            object,
            rights,
            device,
            mapped,
        } => Capability {
            rights: Some(rights),
            device,
            mapped: mapped.map(|mapping| mapping.entry.raw()),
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

    fn boot_interrupts(&mut self, table: u64) {
        self.core.boot_interrupts(PhysAddr::new(table), sources());
        // No program can name the slots of this table, so nobody asks for them.
        self.walk(true);
    }

    fn boot_ranges(&mut self, interrupts: u64, ports: u64, devices: u64) {
        let [interrupts, ports, devices] = [interrupts, ports, devices].map(|slot| self.slot(slot));
        self.core.boot_ranges(interrupts, ports, devices);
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
                combine,
            } => core.map_page(page, space, ProgramAddr::new(address)?, access, combine),
            Deed::MapTable {
                table,
                space,
                address,
            } => core.map_table(table, space, ProgramAddr::new(address)?),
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
            } => core.set_registers(thread, ProgramAddr::new(entry)?, stack, argument),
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

    fn enter(&mut self, registers: &[u64; REGISTERS]) -> Option<Work> {
        self.core.save_registers(registers);
        handle(&mut self.core, &mut Budget::new(NonZeroU32::MIN)).map(Work::from)
    }

    fn interrupt(&mut self, number: u64) -> bool {
        self.core.interrupt(interrupt(number))
    }

    fn set_port_value(&mut self, value: u32) {
        self.core.set_port_value(value);
    }

    fn has_connection(&self) -> bool {
        self.core.has_connection()
    }

    fn fault(&mut self, words: [u64; 4]) -> bool {
        self.core.fault(words)
    }

    fn schedule(&mut self) -> Option<u64> {
        self.core.schedule().map(PhysAddr::raw)
    }

    fn use_vectors(&mut self, mark: u64) -> Option<Vectors> {
        let format = self.machine.vectors;
        if let Some(size) = self.core.vectors_to_save() {
            assert_eq!(size, self.loaded, "the owner has another size now");
            // `xsave` leaves the rest of the buffer as it is.
            let own = vector_bytes(&format, size);
            self.buffer[..own].copy_from_slice(&self.processor[..own]);
            self.core.save_vectors(&self.buffer);
        }
        if let Some(size) = self.core.load_vectors(&mut self.buffer) {
            // `xrstor` clears what the saved values do not mention.
            let own = vector_bytes(&format, size);
            self.processor.fill(0);
            self.processor[..own].copy_from_slice(&self.buffer[..own]);
            self.loaded = size;
        }
        self.core.current()?;
        let own = &mut self.processor[..vector_bytes(&format, self.loaded)];
        let contents = contents(&format, own);
        for word in own.as_chunks_mut::<8>().0 {
            *word = mark.to_le_bytes();
        }
        Some(Vectors {
            is_large: self.loaded == ThreadSize::Large,
            contents,
        })
    }

    fn take_flush(&mut self) -> bool {
        self.remembered.clear();
        if let Some(work) = self.core.take_iommu_work() {
            self.tell(&work);
        }
        self.core.take_flush()
    }

    fn told(&self) -> Told {
        let place_of = |connection: &u8| {
            let mut devices = self.devices.iter();
            devices.find_map(|(place, (_, other))| (other == connection).then_some(*place))
        };
        // Nobody can use the table of a connection that has ended. But the core must also
        // have emptied it, or the next device would get these numbers.
        let messages = self.messages.iter();
        let messages =
            messages.map(|(number, connection)| (*number, place_of(connection).unwrap()));
        Told {
            devices: self.devices.clone(),
            messages: messages.collect(),
        }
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
        // "The kernel's half: none", so all 512 entries are for devices.
        lower.extend(Self::named(&tree, Kind::DeviceSpace));
        let mut tables = BTreeMap::new();
        for (table, is_top) in tops
            .iter()
            .map(|table| (*table, true))
            .chain(lower.iter().map(|table| (*table, false)))
        {
            tables.insert(table, self.read_table(table, is_top, &mut nonsense));
        }

        let named = Self::named(&tree, Kind::Thread);
        let threads: BTreeMap<u64, Thread> =
            named.iter().map(|at| (*at, self.thread(*at))).collect();
        for (at, thread) in &threads {
            nonsense.extend(self.unused_fields(*at, thread.state));
        }
        for (at, thread) in &threads {
            if self.has_unused_bytes_set(*at, thread.is_large) {
                nonsense.push(format!("unused bytes of Thread {at:#x} are not zero"));
            }
        }
        let queues = self.read_queues(&named, &mut nonsense);
        let current = self.current();
        let running = current.map(|at| self.thread(at));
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
                panic!("{at:#x} is on the list of dying objects, but is not dying");
            };
            let held = tree.iter().find(|(_, header, _)| *header == at);
            let Some((_, _, Held::Dying { kind, bits })) = held else {
                panic!("{at:#x} is dying and not in the tree");
            };
            if *kind == Kind::Thread {
                let fields = (offset::AT..offset::SIZE).step_by(8);
                let mut fields = fields.chain([offset::STATE, offset::NEXT, offset::PREVIOUS]);
                if fields.any(|byte| self.ram.read(at + byte) != 0) {
                    nonsense.push(format!("the dying Thread {at:#x} is not Stopped"));
                }
                let is_large = *bits == 12;
                if self.ram.read(at + offset::SIZE) != u64::from(is_large)
                    || self.has_unused_bytes_set(at, is_large)
                {
                    nonsense.push(format!("the dying Thread {at:#x} has another size"));
                }
            }
            // `Cap::Dying` promises this about `position`. For an Endpoint or
            // Notification it is "the first Thread, plus 1".
            if matches!(kind, Kind::CapTable | Kind::Thread) {
                for index in 1..position {
                    assert_eq!(slots[&(at + index * SLOT)], Held::Empty);
                }
            } else {
                assert_eq!(position, self.ram.read(at + offset::FIRST));
            }
            next = newer;
        }
        let mut seen = Picture {
            tree: Tree::new(),
            slots,
            dying,
            tables,
            threads,
            queues,
            current,
            time_left: self.core.time_left(),
            has_connection: self.core.has_connection(),
            top: self.top_table(),
            nonsense,
            ..Picture::default()
        };
        self.read_small_objects(&tree, &mut seen);
        seen.tree = tree;
        seen
    }

    fn entry(&self, table: u64, index: u64) -> Option<Entry> {
        self.read_entry(table, index).unwrap()
    }

    fn thread(&self, address: u64) -> Thread {
        let word = |at| self.ram.read(address + at);
        // Addresses are stored plus 1. One that is missing shows as a strange
        // number.
        let named = |field| word(field).wrapping_sub(1);
        let (at, badge) = (named(offset::AT), word(offset::BADGE));
        let state = match word(offset::STATE) {
            0 => State::Stopped,
            1 => State::Ready,
            2 => State::Running,
            3 => State::Sending { at, badge },
            4 => State::Calling { at, badge },
            5 => State::Faulting {
                at,
                badge,
                words: [0, 8, 16, 24].map(|byte| word(offset::WORDS + byte)),
            },
            RECEIVING => State::Receiving {
                at,
                reply: word(offset::REPLY).checked_sub(1),
            },
            7 => State::AwaitingAnswer {
                via: at,
                reply: named(offset::REPLY),
            },
            8 => State::AwaitingFaultAnswer {
                via: at,
                reply: named(offset::REPLY),
            },
            9 => State::AwaitingSignal { at },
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
            is_large: match word(offset::SIZE) {
                0 => false,
                1 => true,
                other => panic!("Thread {address:#x} has the size {other}"),
            },
        }
    }

    fn queues(&mut self) -> Priorities {
        let threads = Self::named(&self.walk(false), Kind::Thread);
        let mut nonsense = Vec::new();
        let queues = self.read_queues(&threads, &mut nonsense);
        assert_eq!(nonsense, [""; 0]);
        queues
    }

    fn waiting_at(&mut self, object: u64) -> Vec<u64> {
        let threads = Self::named(&self.walk(false), Kind::Thread);
        let mut nonsense = Vec::new();
        let ring = self.read_ring(object, offset::FIRST, &threads, &mut nonsense);
        assert_eq!(nonsense, [""; 0]);
        ring
    }

    fn callers_of(&mut self, endpoint: u64) -> Vec<u64> {
        let threads = Self::named(&self.walk(false), Kind::Thread);
        let mut nonsense = Vec::new();
        let ring = self.read_ring(endpoint, offset::CALLERS, &threads, &mut nonsense);
        assert_eq!(nonsense, [""; 0]);
        ring
    }

    fn bits(&self, notification: u64) -> u64 {
        self.ram.read(notification + offset::BITS)
    }

    fn user_of(&self, reply: u64) -> Option<u64> {
        self.ram.read(reply + offset::FIRST).checked_sub(1)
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
            // The processor never reads an entry for a device, and an IOMMU sets no bits. This must
            // be asked now: once the entry is gone, nothing shows whom it was for.
            let filled = entries.filter(|at| self.ram.read(*at) & !bits != 0);
            let filled: Vec<u64> = filled.filter(|at| !self.leads_a_device(*at)).collect();
            self.remembered.extend(filled);
        }
        for at in &self.remembered {
            // The place can have held an entry for the processor before. The kernel makes it forget
            // that before the next call, which these tests do not always do.
            if self.leads_a_device(*at) {
                continue;
            }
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
    /// The Thread that came last to an Endpoint or Notification is served first.
    LastIsServedFirst,
    /// A Thread that is woken goes to the back of its queue.
    WokenGoesToBack,
    /// A Thread that is woken gets a new turn.
    WokenGetsNewTurn,
    /// A Thread that has used up its turn goes on running.
    TurnNeverEnds,
    /// The receiver does not see the badge.
    MessageHasNoBadge,
    /// The receiver is told that no capability has arrived, although one has.
    ArrivalIsNotReported,
    /// The register for a capability to send keeps its value.
    CapabilityIsNamedAgain,
    /// `signal` forgets the bits that were set before.
    SignalReplacesBits,
    /// `reply_recv` fails if the caller is gone.
    AnswerNeedsCaller,
    /// A Thread that is stopped while it waits finds the result 0.
    StopHidesCancel,
    /// Stopping a Thread after a fault puts an error into its registers.
    StopChangesFault,
    /// A caller whose Reply dies is told that no message has passed.
    LostReplySaysCancelled,
    /// A Thread whose fault nobody will answer goes on.
    LostFaultGoesOn,
    /// `sweep` takes a dying Endpoint only after older containers.
    EndpointsWaitBehindTables,
    /// `recv` takes a message although bits of its Notification are set.
    MessagesHideSignals,
    /// A receiver is not told that it got a signal and not a message.
    SignalLooksLikeMessage,
    /// A Notification stays in use after the wait of its receiver.
    NotificationStaysUsed,
    /// A receiver whose Notification dies gets an error.
    LostNotificationEndsWait,
    /// A caller goes on waiting for a Reply that lives on after the Endpoint.
    CallersOutliveEndpoint,
    /// A dying Endpoint wakes its callers before those in its queue.
    CallersWakeFirst,
    /// A device Page is mapped like RAM, with caching.
    DevicePageIsCached,
    /// A narrowed range becomes a sibling of its source.
    NarrowIsSibling,
    /// `narrow` allows every number that exists.
    NarrowIgnoresSource,
    /// Only the first port of an access must be in the range.
    PortsIgnoreSize,
    /// A connection becomes a sibling of the capability given.
    ConnectionIsSibling,
    /// `bind` leaves an old connection where it is.
    BindKeepsOld,
    /// A new driver must acknowledge what the old one has heard.
    BindKeepsWaiting,
    /// An interrupt that comes again before `acknowledge` is lost.
    SecondInterruptIsLost,
    /// A line that comes again stays switched on.
    SecondInterruptMasksNothing,
    /// A line stays on although nobody is connected any more.
    LostConnectionMasksNothing,
    /// `acknowledge` lets the line come again, but does not signal.
    AcknowledgeIsSilent,
    /// The timer signals one tick too early.
    TimerIsEarly,
    /// The timer signals again and again.
    TimerSignalsAgain,
    /// `set_timer` with 0 changes nothing.
    ZeroKeepsTime,
    /// `set_timer` leaves the register for its result as it was.
    TimeIsNotReturned,
    /// The time that `set_timer` returns is rounded up.
    TimeIsRoundedUp,
    /// A new time does not replace the old one if that one is over sooner.
    OldTimeStays,
    /// `bind` ends the time that is running.
    BindEndsTime,
    /// A time that ends without a connection waits for the next one.
    LostTimeWaits,
    /// A message with the number of the timer looks like the timer.
    MessageIsTimer,
    /// A Thread finds the vector registers of the one that ran before it.
    VectorsAreNotExchanged,
    /// A new Thread finds the vector registers of a dead one that was in its place.
    DeadThreadLeavesVectors,
    /// `set_registers` leaves the vector registers as they are.
    SetRegistersKeepsVectors,
    /// The vector registers of a Thread are not saved if it is not Ready any more.
    StoppedThreadLosesVectors,
    /// Every Thread gets the registers of a small one.
    LargeThreadIsSmall,
    /// `retype` clears RAM although a device may still use an old mapping.
    ResetIgnoresIommus,
    /// The entry of a table for a device names another level.
    DeviceTableHasWrongLevel,
    /// `map_page` for a device ignores bits that it should refuse.
    DeviceBitsAreIgnored,
    /// The IOMMUs do not hear that a connection has ended.
    LostDeviceStaysConnected,
    /// Numbers for messages stay with a device whose connection has ended.
    EndedDeviceKeepsNumbers,
    /// A device loses its numbers when it gets another DeviceSpace.
    NewSpaceTakesNumbers,
    /// A place can be connected that only the kernel may use.
    KernelsDeviceIsConnected,
}

impl Bug {
    /// Every bug.
    pub const ALL: [Self; 74] = [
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
        Self::LastIsServedFirst,
        Self::WokenGoesToBack,
        Self::WokenGetsNewTurn,
        Self::TurnNeverEnds,
        Self::MessageHasNoBadge,
        Self::ArrivalIsNotReported,
        Self::CapabilityIsNamedAgain,
        Self::SignalReplacesBits,
        Self::AnswerNeedsCaller,
        Self::StopHidesCancel,
        Self::StopChangesFault,
        Self::LostReplySaysCancelled,
        Self::LostFaultGoesOn,
        Self::EndpointsWaitBehindTables,
        Self::MessagesHideSignals,
        Self::SignalLooksLikeMessage,
        Self::NotificationStaysUsed,
        Self::LostNotificationEndsWait,
        Self::CallersOutliveEndpoint,
        Self::CallersWakeFirst,
        Self::DevicePageIsCached,
        Self::NarrowIsSibling,
        Self::NarrowIgnoresSource,
        Self::PortsIgnoreSize,
        Self::ConnectionIsSibling,
        Self::BindKeepsOld,
        Self::BindKeepsWaiting,
        Self::SecondInterruptIsLost,
        Self::SecondInterruptMasksNothing,
        Self::LostConnectionMasksNothing,
        Self::AcknowledgeIsSilent,
        Self::TimerIsEarly,
        Self::TimerSignalsAgain,
        Self::ZeroKeepsTime,
        Self::TimeIsNotReturned,
        Self::TimeIsRoundedUp,
        Self::OldTimeStays,
        Self::BindEndsTime,
        Self::LostTimeWaits,
        Self::MessageIsTimer,
        Self::VectorsAreNotExchanged,
        Self::DeadThreadLeavesVectors,
        Self::SetRegistersKeepsVectors,
        Self::StoppedThreadLosesVectors,
        Self::LargeThreadIsSmall,
        Self::ResetIgnoresIommus,
        Self::DeviceTableHasWrongLevel,
        Self::DeviceBitsAreIgnored,
        Self::LostDeviceStaysConnected,
        Self::EndedDeviceKeepsNumbers,
        Self::NewSpaceTakesNumbers,
        Self::KernelsDeviceIsConnected,
    ];

    /// Returns the milestone whose calls can show the bug: 2 to 5, 7, or 11. 12 stands for
    /// the second half of M11: connected devices.
    pub fn milestone(self) -> u32 {
        let place = |bug| Self::ALL.iter().position(|other| *other == bug);
        if place(self) >= place(Self::LostDeviceStaysConnected) {
            12
        } else if place(self) >= place(Self::ResetIgnoresIommus) {
            11
        } else if place(self) >= place(Self::VectorsAreNotExchanged) {
            7
        } else if place(self) >= place(Self::DevicePageIsCached) {
            5
        } else if place(self) >= place(Self::LastIsServedFirst) {
            4
        } else if place(self) >= place(Self::MoveForgetsBackLink) {
            3
        } else {
            2
        }
    }
}

/// A stand-in for the core that answers from a second copy of the model.
///
/// It counts skipped slots as steps, as the design says, which the model that
/// the tests compare with does not.
pub struct Pretend {
    model: Model,
    manner: Manner,
    format: RegisterFormat,
    turn: u64,
    /// The Thread that used the vector registers last, and the mark it put there.
    last_user: Option<(u64, u64)>,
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
    /// - A run of `revoke` ends when it has finished an Endpoint or Notification.
    Cautious,
    /// Wrong in one way.
    Buggy(Bug),
}

impl Pretend {
    pub fn new(root: u64, machine: &Machine, manner: Manner) -> Self {
        Self {
            model: Model::new(root, machine),
            manner,
            format: machine.registers,
            turn: machine.turn,
            last_user: None,
        }
    }

    fn has(&self, bug: Bug) -> bool {
        self.manner == Manner::Buggy(bug)
    }

    /// Repeats an operation of M4 wrongly, if this stand-in has a bug there. The
    /// model has done it right, and `before` is the state from before.
    fn spoil_messages(&mut self, before: &Model) {
        let Manner::Buggy(bug) = self.manner else {
            return;
        };
        let format = self.format;
        let after = self.model.clone();
        let mut change = self.model.sabotage();
        for (address, now) in after.threads() {
            let Some(then) = before.thread(address) else {
                continue;
            };
            let received = matches!(then.state, State::Receiving { .. }) && !now.state.waits();
            let is_woken = then.state.waits() && now.state == State::Ready;
            let has_failed = now.registers[format.number] != 0;
            let used = before.notification_of(address);
            let lost = used.filter(|_| after.notification_of(address).is_none());
            let registers = &mut change.thread(address).registers;
            match bug {
                Bug::MessageHasNoBadge if received && !has_failed => registers[format.badge] = 0,
                Bug::ArrivalIsNotReported if received && !has_failed => {
                    registers[format.arrived] = 0;
                }
                Bug::CapabilityIsNamedAgain if received => {
                    registers[format.capability] = then.registers[format.capability];
                }
                Bug::StopHidesCancel if then.state.waits() && now.state == State::Stopped => {
                    registers[format.number] = 0;
                }
                Bug::StopChangesFault
                    if matches!(
                        then.state,
                        State::Faulting { .. } | State::AwaitingFaultAnswer { .. }
                    ) && now.state == State::Stopped =>
                {
                    registers[format.number] = Error::Cancelled.number();
                }
                Bug::LostReplySaysCancelled
                    if registers[format.number] == Error::NoReply.number() =>
                {
                    registers[format.number] = Error::Cancelled.number();
                }
                Bug::SignalLooksLikeMessage if now.registers[format.arrived] == 2 => {
                    registers[format.arrived] = 0;
                }
                Bug::NotificationStaysUsed if !now.state.waits() => {
                    if let Some(notification) = lost {
                        change.use_notification(notification, address);
                    }
                }
                Bug::LostNotificationEndsWait
                    if lost.is_some() && matches!(now.state, State::Receiving { .. }) =>
                {
                    change.cancel(address);
                }
                Bug::WokenGetsNewTurn if is_woken => {
                    change.thread(address).left = Some(self.turn);
                }
                Bug::WokenGoesToBack if is_woken => {
                    let queue = change.queue(now.priority);
                    queue.retain(|other| *other != address);
                    queue.push(address);
                }
                _ => {}
            }
        }
        if bug == Bug::LastIsServedFirst {
            change.serve_newcomers_first(before);
        }
    }

    /// Repeats the death of an Endpoint wrongly, if this stand-in has a bug there. The
    /// model has done it right, and `before` is the state from before.
    fn spoil_callers(&mut self, before: &Model) {
        let after = self.model.clone();
        for (address, now) in after.threads() {
            let Some(then) = before.thread(address) else {
                continue;
            };
            let Some((via, reply)) = then.state.via().zip(then.state.reply()) else {
                continue;
            };
            if self.has(Bug::CallersOutliveEndpoint) {
                let is_live = after
                    .caps()
                    .any(|(_, cap)| cap.kind == Kind::Reply && cap.address == reply);
                if now.state != then.state && is_live {
                    self.model.sabotage().restore_thread(address, before);
                }
            }
            if self.has(Bug::CallersWakeFirst) && !before.callers_of(via).is_empty() {
                self.model.sabotage().put_callers_first(via);
            }
        }
    }

    /// Clears the bits that the current Thread would find in `recv` or `reply_recv`, if
    /// a message waits too. Returns the Notification and the bits.
    fn hide_signals(&mut self, registers: &[u64; REGISTERS]) -> Option<(u64, u64)> {
        let format = self.format;
        if !matches!(registers[format.number], RECV | REPLY_RECV) {
            return None;
        }
        let caller = self.model.current()?;
        let object = |name| {
            let slot = self.model.named(caller, name).ok()?;
            self.model.cap(slot).map(|cap| cap.address)
        };
        let endpoint = object(registers[format.arguments[0]])?;
        let notification = object(registers[format.arrived])?;
        let first = *self.model.waiting_at(endpoint).first()?;
        let state = self.model.thread(first)?.state;
        let bits = self.model.bits(notification);
        if bits == 0 || matches!(state, State::Receiving { .. }) {
            return None;
        }
        self.model.sabotage().forget_bits(notification, bits);
        Some((notification, bits))
    }

    /// Makes one of the calls of M5 wrongly, if this stand-in has a bug there.
    fn device_call(&mut self, before: &Model, registers: &[u64; REGISTERS]) -> Option<Work> {
        let format = self.format;
        let (Some(caller), Manner::Buggy(bug)) = (before.current(), self.manner) else {
            return self.model.handle();
        };
        let number = registers[format.number];
        let [first, second, third, _, _] = format.arguments.map(|place| registers[place]);
        let source = before.named(caller, first).ok();
        let range = source.and_then(|slot| before.cap(slot)?.range);
        if let (Some(source), Some(range)) = (source, range) {
            let widened = match (bug, number) {
                (Bug::NarrowIgnoresSource, NARROW) => Some((0, 177)),
                (Bug::PortsIgnoreSize, PORT_IN | PORT_OUT) => Some((range.0, range.1 + 3)),
                _ => None,
            };
            if let Some(widened) = widened {
                self.model.sabotage().set_range(source, Some(widened));
                let work = self.model.handle();
                self.model.sabotage().set_range(source, Some(range));
                return work;
            }
        }
        let work = self.model.handle();
        let result = self.model.thread(caller).unwrap().registers[format.number];
        if bug == Bug::KernelsDeviceIsConnected && result == Error::InvalidDevice.number() {
            self.model.sabotage().thread(caller).registers[format.number] = 0;
        }
        if result != 0 {
            return work;
        }
        match (bug, number) {
            (Bug::NarrowIsSibling, NARROW) => {
                self.model.sabotage().promote_first_child(source.unwrap());
            }
            (Bug::ConnectionIsSibling, BIND) if third != 0 => {
                let notification = before.named(caller, third).unwrap();
                self.model.sabotage().promote_first_child(notification);
            }
            (Bug::BindKeepsOld, BIND) if before.connection(second).is_some() => {
                self.model = before.clone();
                self.model.act(&Deed::Save(*registers)).unwrap();
                let mut change = self.model.sabotage();
                change.thread(caller).registers[format.number] = 0;
            }
            (Bug::BindKeepsWaiting, BIND) if third != 0 && before.is_waiting(second) => {
                self.model.sabotage().restore_lines(before);
            }
            (Bug::AcknowledgeIsSilent, ACKNOWLEDGE)
                if matches!(work, Some(Work::Unmask(_))) && self.model.is_waiting(second) =>
            {
                let lines = self.model.clone();
                self.model = before.clone();
                self.model.sabotage().restore_lines(&lines);
                self.model.act(&Deed::Save(*registers)).unwrap();
                let mut change = self.model.sabotage();
                change.thread(caller).registers[format.number] = 0;
            }
            (Bug::NewSpaceTakesNumbers, CONNECT_DEVICE) => {
                let place = u16::try_from(second).unwrap();
                self.model.sabotage().drop_numbers(place);
            }
            (Bug::TimerIsEarly, SET_TIMER) => {
                let left = self.model.timer().map(|left| (left - 1).max(1));
                self.model.sabotage().set_timer(left);
            }
            (Bug::ZeroKeepsTime, SET_TIMER) if third == 0 => {
                self.model.sabotage().set_timer(before.timer());
            }
            (Bug::TimeIsNotReturned, SET_TIMER) => {
                let mut change = self.model.sabotage();
                change.thread(caller).registers[format.badge] = registers[format.badge];
            }
            (Bug::TimeIsRoundedUp, SET_TIMER) => {
                let time = self.model.time();
                let is_whole = u128::from(time) * u128::from(self.model.ticks_per_second())
                    % 1_000_000_000
                    == 0;
                let mut change = self.model.sabotage();
                change.thread(caller).registers[format.badge] = time + u64::from(!is_whole);
            }
            (Bug::OldTimeStays, SET_TIMER) if third != 0 => {
                let times = [before.timer(), self.model.timer()];
                let first = times.into_iter().flatten().min();
                self.model.sabotage().set_timer(first);
            }
            (Bug::BindEndsTime, BIND) if second == TIMER => {
                self.model.sabotage().set_timer(None);
            }
            _ => {}
        }
        work
    }

    /// Lets the timer behave wrongly after time has passed, if this stand-in has a bug
    /// there. `before` is the state from before.
    fn spoil_timer(&mut self, before: &Model) {
        let is_over = before.timer().is_some() && self.model.timer().is_none();
        let is_connected = before.connection(TIMER).is_some();
        let is_late = self.has(Bug::LostTimeWaits) && !is_connected;
        let is_repeated = self.has(Bug::TimerSignalsAgain) && is_connected;
        if is_over && (is_late || is_repeated) {
            self.model.sabotage().set_timer(Some(1));
        }
    }

    fn run_steps(&mut self, call: &Found, left: &mut u32) -> Result<Progress, Error> {
        let cautious = self.manner == Manner::Cautious;
        let budget = *left;
        loop {
            let mut after = self.model.clone();
            if self.has(Bug::ResetDoesNotWait) {
                after.sabotage().drop_flush();
            }
            if self.has(Bug::ResetIgnoresIommus) {
                after.sabotage().drop_device_flush();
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
            let before = std::mem::replace(&mut self.model, after);
            self.spoil_callers(&before);
            let table =
                self.model.emptied().is_some() && matches!(step, Step::Emptied | Step::Finished);
            if table && !self.has(Bug::TablesCostNothing) {
                *left = left.saturating_sub(32);
            }
            let ends = match step {
                Step::Finished => *call != Found::Sweep && !self.has(Bug::RunsOnAfterFinish),
                Step::Dissolved => match call {
                    Found::Retype { .. } => true,
                    Found::Revoke { .. } => cautious,
                    Found::Sweep => false,
                },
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

    fn boot_interrupts(&mut self, table: u64) {
        self.model.boot_interrupts(table);
    }

    fn boot_ranges(&mut self, interrupts: u64, ports: u64, devices: u64) {
        self.model.boot_ranges(interrupts, ports, devices);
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
        let before = self.model.clone();
        self.model.delete(slot);
        self.spoil_messages(&before);
        self.spoil_callers(&before);
        if self.has(Bug::EndpointsWaitBehindTables) {
            self.model.sabotage().move_endpoint_back();
        }
        if self.has(Bug::LostFaultGoesOn) {
            for (address, now) in self.model.clone().threads() {
                let then = before.thread(address).unwrap().state;
                if matches!(then, State::AwaitingFaultAnswer { .. }) && now.state != then {
                    self.model.sabotage().start(address);
                }
            }
        }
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
        let mut result = self.model.act(deed);
        if self.has(Bug::DeviceBitsAreIgnored)
            && result == Err(Error::InvalidAccess)
            && let Deed::MapPage { page, space, .. } = *deed
            && before
                .cap(space)
                .is_some_and(|cap| cap.kind == Kind::DeviceSpace)
            && before.cap(page).is_some_and(|cap| !cap.device)
        {
            // It ignores what it cannot give instead of refusing.
            let mut weaker = *deed;
            if let Deed::MapPage {
                access, combine, ..
            } = &mut weaker
            {
                access.extra = false;
                *combine = false;
            }
            result = self.model.act(&weaker);
        }
        result?;
        self.spoil_messages(&before);
        let bug = |bug| self.manner == Manner::Buggy(bug);
        match *deed {
            Deed::Charge(_) => self.spoil_timer(&before),
            Deed::MapPage { page, .. } if bug(Bug::DevicePageIsCached) => {
                self.model.sabotage().cache(page);
            }
            Deed::MapTable { table, .. } if bug(Bug::DeviceTableHasWrongLevel) => {
                self.model.sabotage().raise_level(table);
            }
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
            Deed::SetRegisters { thread, .. } => {
                let address = before.cap(thread).unwrap().address;
                if bug(Bug::SetRegistersKeepsVectors) {
                    self.model
                        .sabotage()
                        .set_mark(address, before.mark(address));
                }
                self.last_user = self.last_user.filter(|(user, _)| *user != address);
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

    fn enter(&mut self, registers: &[u64; REGISTERS]) -> Option<Work> {
        let before = self.model.clone();
        let caller = before.current();
        self.model.act(&Deed::Save(*registers)).unwrap();
        let number = registers[self.format.number];
        if (NARROW..=SET_TIMER).contains(&number) || number == CONNECT_DEVICE {
            return self.device_call(&before, registers);
        }
        let hidden = self.has(Bug::MessagesHideSignals);
        let hidden = hidden.then(|| self.hide_signals(registers)).flatten();
        self.model.handle();
        if let Some((notification, bits)) = hidden {
            self.model.sabotage().set_bits(notification, bits);
        }
        self.spoil_messages(&before);
        let (Some(caller), Manner::Buggy(bug)) = (caller, self.manner) else {
            return None;
        };
        let called = self
            .model
            .named(caller, registers[self.format.arguments[0]]);
        let object = called.ok().and_then(|slot| before.cap(slot));
        let result = self.model.thread(caller).unwrap().registers[self.format.number];
        if bug == Bug::SignalReplacesBits && number == SIGNAL && result == 0 {
            let at = object.unwrap().address;
            if before.bits(at) != 0 {
                self.model.sabotage().forget_bits(at, before.bits(at));
            }
        }
        if bug == Bug::AnswerNeedsCaller && number == REPLY_RECV && result == 0 {
            let reply = before.named(caller, registers[self.format.reply]);
            let reply = before.cap(reply.unwrap()).unwrap().address;
            if before.user_of(reply).is_none() {
                self.model = before;
                self.model.act(&Deed::Save(*registers)).unwrap();
                let mut change = self.model.sabotage();
                change.thread(caller).registers[self.format.number] = Error::NoCaller.number();
            }
        }
        None
    }

    fn interrupt(&mut self, number: u64) -> bool {
        let was_waiting = self.model.is_waiting(number);
        let is_connected = self.model.connection(number).is_some();
        if self.has(Bug::MessageIsTimer) && number == TIMER {
            self.model.sabotage().signal_timer();
            return false;
        }
        let is_masked = self.model.interrupt(number);
        let is_second = was_waiting && is_connected && is_masked;
        if self.has(Bug::SecondInterruptIsLost) && is_second {
            self.model.sabotage().forget_second(number);
        }
        is_masked
            && !(self.has(Bug::SecondInterruptMasksNothing) && is_second)
            && !(self.has(Bug::LostConnectionMasksNothing) && !is_connected)
    }

    fn set_port_value(&mut self, value: u32) {
        self.model.set_port_value(value);
    }

    fn has_connection(&self) -> bool {
        self.model.has_connection()
    }

    fn fault(&mut self, words: [u64; 4]) -> bool {
        let before = self.model.clone();
        let told = self.model.fault(words);
        self.spoil_messages(&before);
        told
    }

    fn schedule(&mut self) -> Option<u64> {
        let before = self.model.current();
        if self.has(Bug::TurnNeverEnds)
            && let Some(current) = before
        {
            let mut change = self.model.sabotage();
            let thread = change.thread(current);
            thread.left = thread.left.map(|left| left.max(1));
        }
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

    fn use_vectors(&mut self, mark: u64) -> Option<Vectors> {
        let user = self.model.current()?;
        let own = self.model.mark(user);
        if let Some((last, found)) = self.last_user {
            let is_stopped = self
                .model
                .thread(last)
                .is_some_and(|thread| !matches!(thread.state, State::Ready | State::Running));
            if self.has(Bug::VectorsAreNotExchanged)
                // The new Thread has the address of the dead one, and nothing else
                // of it.
                || (self.has(Bug::DeadThreadLeavesVectors) && last == user && own.is_none())
            {
                self.model.sabotage().set_mark(user, Some(found));
            }
            if self.has(Bug::StoppedThreadLosesVectors) && is_stopped {
                self.model.sabotage().set_mark(last, None);
            }
        }
        self.last_user = Some((user, mark));
        let mut found = self.model.use_vectors(mark);
        if let (true, Some(found)) = (self.has(Bug::LargeThreadIsSmall), &mut found) {
            found.is_large = false;
        }
        found
    }

    fn take_flush(&mut self) -> bool {
        let before = self.model.clone();
        let had_to = self.model.take_flush();
        if self.has(Bug::EndedDeviceKeepsNumbers) {
            self.model.sabotage().keep_numbers(&before);
        }
        let lost = |place: &u16| !self.model.told().devices.contains_key(place);
        if self.has(Bug::LostDeviceStaysConnected) && before.told().devices.keys().any(lost) {
            self.model.sabotage().keep_told(&before);
        }
        had_to
    }

    fn told(&self) -> Told {
        self.model.told().clone()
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
        // Only the model that the harness compares with counts what happens.
        drop(self.model.take_events());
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

    fn waiting_at(&mut self, object: u64) -> Vec<u64> {
        self.model.waiting_at(object).to_vec()
    }

    fn callers_of(&mut self, endpoint: u64) -> Vec<u64> {
        self.model.callers_of(endpoint).to_vec()
    }

    fn bits(&self, notification: u64) -> u64 {
        self.model.bits(notification)
    }

    fn user_of(&self, reply: u64) -> Option<u64> {
        self.model.user_of(reply)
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
