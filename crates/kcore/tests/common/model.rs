//! The reference model: what `docs/spec` says, written in the most direct way.
//!
//! It keeps a tree with parents and ordered lists of children, and finds
//! everything else by searching all of it. It shares no code with `kcore`. From
//! there it takes only the plain data types `Rights` and `Error`.
//!
//! Long calls are cut into the steps that `docs/design/capabilities.md` lists
//! under "Stopping halfway", so that a test can compare a call that stopped.
//!
//! - `mappings` has the page tables: what each entry leads to, and which
//!   capability it belongs to. A capability's own record is found by searching.
//! - `threads` has the Threads, and one list for each queue.
//! - `devices` has the ranges of interrupts and ports, and who hears of an interrupt.
//! - `messages` has the calls that pass messages and signals, faults, and the ends
//!   of all waits.

mod devices;
mod links;
mod mappings;
mod messages;
mod threads;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use abi::Error;
use kcore::cap::Rights;
use kcore::machine::Machine;

use devices::Lines;
use links::Links;
pub use links::Told;
pub use mappings::{Access, By, Entry, entry_address, indices};
use threads::Rules;
pub use threads::{Contents, Priorities, State, Thread, Vectors};

/// The size of a slot, and of the smallest object.
pub const SLOT: u64 = 64;

/// The size of a Page.
pub const PAGE: u64 = 4096;

/// The types of kernel object, in the order of their numbers in `syscalls.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Untyped,
    CapTable,
    Thread,
    Endpoint,
    Notification,
    Reply,
    PageTable,
    Page,
    AddressSpace,
    DeviceSpace,
    /// "Permissions without an object": a range of interrupts. `retype` cannot make
    /// it.
    Interrupts,
    /// The same for I/O ports.
    Ports,
    /// The places of devices.
    Devices,
}

impl Kind {
    /// Every type that `retype` makes. The position of each is its number.
    pub const ALL: [Self; 10] = [
        Self::Untyped,
        Self::CapTable,
        Self::Thread,
        Self::Endpoint,
        Self::Notification,
        Self::Reply,
        Self::PageTable,
        Self::Page,
        Self::AddressSpace,
        Self::DeviceSpace,
    ];

    /// Returns the number that a retype call uses for this type.
    pub fn number(self) -> u64 {
        let at = Self::ALL.iter().position(|kind| *kind == self);
        u64::try_from(at.unwrap()).unwrap()
    }

    /// Returns the power of two that is the size of this type if a call gives the
    /// size 0, or `None` if the program must choose one. For a Thread it can choose 12
    /// too.
    pub fn fixed_bits(self) -> Option<u8> {
        match self {
            Self::Untyped | Self::CapTable | Self::Interrupts | Self::Ports | Self::Devices => None,
            Self::Thread => Some(11),
            Self::Endpoint | Self::Notification | Self::Reply => Some(6),
            Self::PageTable | Self::AddressSpace | Self::DeviceSpace => Some(13),
            Self::Page => Some(12),
        }
    }

    /// Reports whether capabilities of this kind have a rights field.
    pub fn has_rights(self) -> bool {
        matches!(self, Self::Endpoint | Self::Notification | Self::Page)
    }

    /// Reports whether capabilities of this kind have a badge field.
    pub fn has_badge(self) -> bool {
        matches!(self, Self::Endpoint | Self::Notification)
    }

    /// Returns how many slots an object of 2^`bits` bytes has.
    pub fn slots(self, bits: u8) -> u64 {
        match self {
            Self::CapTable => (1 << bits) / SLOT - 1,
            Self::Thread => 3,
            _ => 0,
        }
    }
}

/// A capability, with the fields from the table in `objects.md`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub kind: Kind,
    pub address: u64,
    pub bits: u8,
    /// `None` for a kind without rights.
    pub rights: Option<Rights>,
    pub badge: u64,
    pub used: u64,
    pub device: bool,
    /// The address of the table entry where a Page or PageTable is mapped.
    pub mapped: Option<u64>,
    /// For Interrupts and Ports, the first number and how many there are. Their other
    /// fields mean nothing and are 0.
    pub range: Option<(u64, u64)>,
}

impl Capability {
    /// A capability for a range of interrupts or ports.
    pub fn range(kind: Kind, first: u64, count: u64) -> Self {
        Self {
            range: Some((first, count)),
            ..Self::first(kind, 0, 0, false)
        }
    }

    /// The first capability for a new object: every right, no badge, not used.
    pub fn first(kind: Kind, address: u64, bits: u8, device: bool) -> Self {
        Self {
            kind,
            address,
            bits,
            rights: kind.has_rights().then_some(Rights::ALL),
            badge: 0,
            used: 0,
            device,
            mapped: None,
            range: None,
        }
    }

    /// Returns the size of the object in bytes.
    pub fn size(&self) -> u64 {
        1 << self.bits
    }

    /// Returns the address after the object's last byte.
    pub fn end(&self) -> u64 {
        self.address + self.size()
    }

    /// Reports whether both name the same object, as the glossary defines it.
    pub fn same_object(&self, other: &Self) -> bool {
        let is_object = self.kind != Kind::Untyped && self.range.is_none();
        is_object && self.kind == other.kind && self.address == other.address
    }
}

impl fmt::Debug for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((first, count)) = self.range {
            return write!(f, "{:?} {count} from {first:#x}", self.kind);
        }
        write!(f, "{:?} {:#x} bits {}", self.kind, self.address, self.bits)?;
        if self.kind == Kind::Untyped {
            write!(f, " used {:#x}", self.used)?;
        }
        if let Some(Rights { read, write, extra }) = self.rights {
            let letter = |on, letter| if on { letter } else { '-' };
            let (r, w, x) = (letter(read, 'r'), letter(write, 'w'), letter(extra, 'x'));
            write!(f, " {r}{w}{x}")?;
        }
        if self.badge != 0 {
            write!(f, " badge {}", self.badge)?;
        }
        if self.device {
            write!(f, " device")?;
        }
        if let Some(entry) = self.mapped {
            write!(f, " mapped at {entry:#x}")?;
        }
        Ok(())
    }
}

/// What a slot or a header holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Empty,
    Root,
    /// The header of a dying object.
    Dying {
        kind: Kind,
        bits: u8,
    },
    Cap(Capability),
}

impl Held {
    /// Returns the capability, or `None` for anything else.
    pub fn cap(self) -> Option<Capability> {
        match self {
            Self::Cap(cap) => Some(cap),
            _ => None,
        }
    }
}

/// Everything about a state that the tests compare.
///
/// Not in here: the `position` of a dying container and the order of the list of
/// dying objects. The specification leaves the first one open, and the order
/// shows in which object `sweep` empties first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub tree: Tree,
    /// Every slot of every live or dying container, also the empty ones.
    pub slots: BTreeMap<u64, Held>,
    /// The headers of the dying objects.
    pub dying: BTreeSet<u64>,
    /// For every live PageTable, AddressSpace and DeviceSpace, and every table that boot
    /// made: the entries for programs or devices that are not empty, by index.
    pub tables: BTreeMap<u64, BTreeMap<u64, Entry>>,
    /// Every live Thread.
    pub threads: BTreeMap<u64, Thread>,
    /// For every priority with Ready Threads, their order.
    pub queues: BTreeMap<u64, Vec<u64>>,
    /// For every live or dying Endpoint and Notification where Threads wait, their
    /// order.
    pub waiting: BTreeMap<u64, Vec<u64>>,
    /// For every live Endpoint with callers, their order.
    pub callers: BTreeMap<u64, Vec<u64>>,
    /// The bits of every live Notification where some are set.
    pub bits: BTreeMap<u64, u64>,
    /// For every live Notification that a Thread uses in `recv` or `reply_recv`, that
    /// Thread.
    pub receivers: BTreeMap<u64, u64>,
    /// For every live Reply that a Thread uses, that Thread.
    pub replies: BTreeMap<u64, u64>,
    /// The caller for whose request each Thread works.
    pub servers: BTreeMap<u64, u64>,
    pub current: Option<u64>,
    /// The time until the kernel must look again: until the current Thread's turn ends, or
    /// until the timer signals, whichever comes first.
    pub time_left: Option<u64>,
    /// Whether an interrupt can come that somebody hears of.
    pub has_connection: bool,
    /// The top table of the current Thread.
    pub top: Option<u64>,
    /// What the kernel has in RAM that cannot be right. The model has nothing.
    pub nonsense: Vec<String>,
}

/// The derivation tree from the root down. Each entry comes after its parent and
/// has its depth, its address and what it holds.
pub type Tree = Vec<(usize, u64, Held)>;

/// Returns the addresses of the children of `parent`, in order.
pub fn children_in(tree: &Tree, parent: u64) -> Vec<u64> {
    let at = tree.iter().position(|(_, slot, _)| *slot == parent);
    let at = at.unwrap_or_else(|| panic!("{parent:#x} is not in the tree"));
    let depth = tree[at].0;
    tree[at + 1..]
        .iter()
        .take_while(|(below, _, _)| *below > depth)
        .filter(|(below, _, _)| *below == depth + 1)
        .map(|(_, slot, _)| *slot)
        .collect()
}

impl fmt::Display for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (depth, slot, held) in &self.tree {
            writeln!(f, "{:1$}{slot:#x}: {held:?}", "", depth * 2)?;
        }
        writeln!(f, "dying: {:x?}", self.dying)?;
        for (table, entries) in &self.tables {
            writeln!(f, "table {table:#x}: {entries:x?}")?;
        }
        for (address, thread) in &self.threads {
            writeln!(f, "Thread {address:#x}: {thread:x?}")?;
        }
        writeln!(f, "queues: {:x?}", self.queues)?;
        writeln!(f, "waiting: {:x?}", self.waiting)?;
        writeln!(f, "callers: {:x?}", self.callers)?;
        writeln!(f, "bits: {:x?}, Replies: {:x?}", self.bits, self.replies)?;
        writeln!(f, "receivers: {:x?}", self.receivers)?;
        writeln!(f, "servers: {:x?}", self.servers)?;
        writeln!(f, "current: {:x?}, on {:x?}", self.current, self.top)?;
        writeln!(f, "time left: {:?}", self.time_left)?;
        writeln!(f, "has a connection: {}", self.has_connection)?;
        write!(f, "nonsense: {:#?}", self.nonsense)
    }
}

/// A slot as a call names it: by a slot that holds the container, and an index.
///
/// In the terms of `syscalls.md`, `via` is the slot `table` of `table:index`,
/// after it was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Slot `index` of the CapTable that the slot `via` names.
    Table { via: u64, index: u64 },
    /// Slot `index` of the Thread that the slot `via` names.
    Thread { via: u64, index: u64 },
}

impl Place {
    /// Returns the slot that names the container.
    pub fn via(self) -> u64 {
        match self {
            Self::Table { via, .. } | Self::Thread { via, .. } => via,
        }
    }

    /// Returns the index in the container.
    pub fn index(self) -> u64 {
        match self {
            Self::Table { index, .. } | Self::Thread { index, .. } => index,
        }
    }

    /// Returns the kind of container the call expects.
    pub fn container(self) -> Kind {
        match self {
            Self::Table { .. } => Kind::CapTable,
            Self::Thread { .. } => Kind::Thread,
        }
    }
}

/// The part of a retype call that says what to make and where to put it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    /// The numbers `type` and `size` of the call.
    pub numbers: (u64, u64),
    /// What they mean.
    pub kind: Kind,
    pub bits: u8,
    pub count: u64,
    /// The slot that names the target table, and the first index in it.
    pub table: u64,
    pub first: u64,
    /// The address of the first target slot.
    pub target: u64,
}

/// A long call whose slots have been found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Retype { source: u64, order: Order },
    Revoke { slot: u64 },
    Sweep,
}

/// What one step of a long call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// It emptied a slot, or found it empty.
    Emptied,
    /// It finished a container, after emptying its last slot if that was full.
    Finished,
    /// It ended one wait at a dying Endpoint or Notification.
    Cancelled,
    /// It finished a dying Endpoint or Notification, after ending the last wait if
    /// there was one.
    Dissolved,
    /// It cleared at most 4,096 bytes of the Untyped in the slot `source`, whose
    /// `used` was `before`.
    Reset {
        source: u64,
        before: u64,
        device: bool,
    },
    /// It did nothing. A retype may not clear RAM before `take_flush`, so its run
    /// ends here.
    Waits,
    /// Nothing was left to prepare. A retype has now made its objects.
    Done,
    /// The call fails and this step changed nothing.
    Failed(Error),
}

/// An entry of the derivation tree.
#[derive(Clone, Debug)]
struct Node {
    held: Held,
    /// `None` only for the root.
    parent: Option<u64>,
    children: Vec<u64>,
}

/// The state of all kernel objects.
#[derive(Clone, Debug)]
pub struct Model {
    root: u64,
    /// The root, every full slot, and the header of every dying container.
    nodes: BTreeMap<u64, Node>,
    /// The type and size of every live or dying container, and of every dying
    /// Endpoint and Notification.
    containers: BTreeMap<u64, (Kind, u8)>,
    /// The dying objects, in the order in which `sweep` takes them.
    dying: Vec<u64>,
    /// The next slot of each dying container, counted from 1.
    positions: BTreeMap<u64, u64>,
    /// What every live Page in ordinary RAM contains.
    pages: Rc<BTreeMap<u64, Vec<u8>>>,
    /// Every 64 bytes of ordinary RAM that may differ from zero.
    dirty: Rc<BTreeSet<u64>>,
    /// Every entry for programs that is not empty, by its table and index.
    entries: BTreeMap<(u64, u64), Entry>,
    /// The tables that boot made without a capability.
    boot_tables: BTreeSet<u64>,
    /// Whether the processor may remember an entry that was cleared.
    flush: bool,
    /// Whether an IOMMU may remember something that is not true any more.
    flush_devices: bool,
    /// Whether the kernel uses IOMMUs.
    has_iommus: bool,
    /// How many entries the last `delete` cleared in a table that it finished.
    /// `None` if it finished no table.
    emptied: Option<usize>,
    /// Every live Thread.
    threads: BTreeMap<u64, Thread>,
    /// The Ready Threads of each priority, in the order of their turns.
    queues: BTreeMap<u64, Vec<u64>>,
    current: Option<u64>,
    /// The Threads that wait at each Endpoint and Notification, in the order in
    /// which they came. In a dying Endpoint, the callers are behind them.
    waiting: BTreeMap<u64, Vec<u64>>,
    /// The Threads that wait for the answer to a message that came through each live
    /// Endpoint, in the order in which the messages arrived.
    callers: BTreeMap<u64, Vec<u64>>,
    /// The bits of every Notification where some are set.
    bits: BTreeMap<u64, u64>,
    /// The Thread that uses each Notification in `recv` or `reply_recv`. It is in
    /// `waiting` too, but at the Endpoint.
    receivers: BTreeMap<u64, u64>,
    /// The caller for whose request each Thread works.
    servers: BTreeMap<u64, u64>,
    /// The number in the vector registers of each live Thread that has run. All others
    /// have the first values.
    marks: BTreeMap<u64, u64>,
    /// What the kernel was told about turns and registers.
    rules: Rules,
    lines: Lines,
    /// The connected devices.
    links: Links,
    /// What has happened, for the tally.
    events: Vec<String>,
}

impl Model {
    /// Starts with nothing but the root.
    pub fn new(root: u64, machine: &Machine) -> Self {
        let node = Node {
            held: Held::Root,
            parent: None,
            children: Vec::new(),
        };
        let mut model = Self {
            root,
            nodes: BTreeMap::from([(root, node)]),
            containers: BTreeMap::new(),
            dying: Vec::new(),
            positions: BTreeMap::new(),
            pages: Rc::default(),
            dirty: Rc::default(),
            entries: BTreeMap::new(),
            boot_tables: BTreeSet::new(),
            flush: false,
            flush_devices: false,
            has_iommus: machine.iommu.is_some(),
            emptied: None,
            threads: BTreeMap::new(),
            queues: BTreeMap::new(),
            current: None,
            waiting: BTreeMap::new(),
            callers: BTreeMap::new(),
            bits: BTreeMap::new(),
            receivers: BTreeMap::new(),
            servers: BTreeMap::new(),
            marks: BTreeMap::new(),
            rules: Rules::new(machine),
            lines: Lines::default(),
            links: Links::default(),
            events: Vec::new(),
        };
        if let Some(iommu) = &machine.iommu {
            let table = iommu.table.raw();
            model.boot_table(table, 13);
            model.links.table = Some(table);
            model.links.refused = iommu.refused.into_iter().flatten().collect();
        }
        model
    }

    // Boot. See "Where new capabilities go" and `Core::boot_table`.

    /// Makes a CapTable with a capability to itself in slot 1.
    pub fn boot_table(&mut self, object: u64, bits: u8) -> u64 {
        self.containers.insert(object, (Kind::CapTable, bits));
        let cap = Capability::first(Kind::CapTable, object, bits, false);
        self.boot_cap(object + SLOT, cap);
        object + SLOT
    }

    /// Makes an Untyped whose RAM is not known to be zero.
    pub fn boot_untyped(&mut self, target: u64, start: u64, bits: u8, device: bool) {
        let mut cap = Capability::first(Kind::Untyped, start, bits, device);
        cap.used = cap.size();
        if !device {
            Rc::make_mut(&mut self.dirty).extend(granules(cap.address, cap.end()));
        }
        self.boot_cap(target, cap);
    }

    /// Adds a child of the root, in address order and before the ranges.
    fn boot_cap(&mut self, slot: u64, cap: Capability) {
        let before = |other: &&u64| {
            let other = self.cap(**other);
            other.is_some_and(|c| c.range.is_none() && c.address < cap.address)
        };
        let at = self.node(self.root).children.iter().filter(before).count();
        self.insert(slot, cap, self.root, at);
    }

    // Finding slots. See "Naming a slot" in syscalls.md.

    /// Finds the slot at `place`.
    pub fn find(&self, place: Place) -> Result<u64, Error> {
        let table = self.container_in(place.via(), place.container())?;
        if (1..=table.kind.slots(table.bits)).contains(&place.index()) {
            Ok(table.address + place.index() * SLOT)
        } else {
            Err(Error::InvalidSlot)
        }
    }

    /// Finds `count` neighbouring slots and returns the first one.
    pub fn find_run(&self, table: u64, first: u64, count: u64) -> Result<u64, Error> {
        let slots = self.container_in(table, Kind::CapTable)?;
        let slots = slots.kind.slots(slots.bits);
        for step in 0..count {
            let index = first.checked_add(step).ok_or(Error::InvalidSlot)?;
            if index == 0 || index > slots {
                return Err(Error::InvalidSlot);
            }
        }
        self.find(Place::Table {
            via: table,
            index: first,
        })
    }

    /// Returns the capability for a container of this kind in the slot `via`. If
    /// `via` is no longer a slot of a live container, the caller has lost its
    /// table, which is `EmptySlot` too.
    fn container_in(&self, via: u64, kind: Kind) -> Result<Capability, Error> {
        if !self.is_live_slot(via) {
            return Err(Error::EmptySlot);
        }
        match self.cap(via) {
            None => Err(Error::EmptySlot),
            Some(cap) if cap.kind == kind => Ok(cap),
            Some(_) => Err(Error::WrongKind),
        }
    }

    // The short calls. The order of the checks is the one in syscalls.md.

    pub fn copy(
        &mut self,
        source: u64,
        target: u64,
        rights: Rights,
        badge: u64,
    ) -> Result<(), Error> {
        let mut cap = self.cap(source).ok_or(Error::EmptySlot)?;
        if matches!(cap.kind, Kind::Untyped | Kind::PageTable) {
            return Err(Error::CannotCopy);
        }
        if badge != 0 && (!cap.kind.has_badge() || cap.badge != 0) {
            return Err(Error::InvalidBadge);
        }
        self.must_be_empty(target)?;
        cap.rights = cap.rights.map(|had| Rights {
            read: had.read && rights.read,
            write: had.write && rights.write,
            extra: had.extra && rights.extra,
        });
        if badge != 0 {
            cap.badge = badge;
        }
        // "A copy of a Page capability starts unmapped."
        cap.mapped = None;
        self.insert(target, cap, source, 0);
        Ok(())
    }

    pub fn move_cap(&mut self, source: u64, target: u64) -> Result<(), Error> {
        self.cap(source).ok_or(Error::EmptySlot)?;
        self.must_be_empty(target)?;
        let node = self.nodes.remove(&source).unwrap();
        for child in &node.children {
            self.node_mut(*child).parent = Some(target);
        }
        self.replace_child(node.parent.unwrap(), source, &[target]);
        self.nodes.insert(target, node);
        // "Moving a capability keeps its mapping."
        self.hand_over_mapping(source, target);
        Ok(())
    }

    pub fn delete(&mut self, slot: u64) {
        self.emptied = None;
        let Some(cap) = self.cap(slot) else { return };
        if cap.kind == Kind::DeviceSpace {
            // "and for a connection that has ended": this may be one.
            self.announce_to_iommus();
        }
        self.notice_lost_connection(slot);
        self.clear_mapping_of(slot);
        let node = self.nodes.remove(&slot).unwrap();
        let parent = node.parent.unwrap();
        let mut heirs = node.children;
        let last = !self.caps().any(|(_, other)| other.same_object(&cap));
        if last && cap.kind == Kind::Endpoint {
            self.move_callers(cap.address);
        }
        let is_waited_for = matches!(cap.kind, Kind::Endpoint | Kind::Notification)
            && self.waiting.contains_key(&cap.address);
        if last && (cap.kind.slots(cap.bits) > 0 || is_waited_for) {
            assert!(heirs.is_empty(), "a child would name the same object");
            // "A dying object takes the place of its last capability".
            let dying = Node {
                held: Held::Dying {
                    kind: cap.kind,
                    bits: cap.bits,
                },
                parent: Some(parent),
                children: Vec::new(),
            };
            self.nodes.insert(cap.address, dying);
            if is_waited_for {
                self.containers.insert(cap.address, (cap.kind, cap.bits));
            } else {
                self.positions.insert(cap.address, 1);
            }
            self.dying.push(cap.address);
            heirs = vec![cap.address];
            self.forget_thread(cap.address);
        } else if last && cap.kind == Kind::Page {
            Rc::make_mut(&mut self.pages).remove(&cap.address);
        } else if last
            && matches!(
                cap.kind,
                Kind::PageTable | Kind::AddressSpace | Kind::DeviceSpace
            )
        {
            self.finish_table(&cap);
        } else if last && cap.kind == Kind::Notification {
            self.bits.remove(&cap.address);
            self.end_notification(&cap);
        } else if last && cap.kind == Kind::Reply {
            self.end_reply(&cap);
        }
        for heir in &heirs {
            self.node_mut(*heir).parent = Some(parent);
        }
        self.replace_child(parent, slot, &heirs);
    }

    // The long calls.

    /// Decodes the numbers of a retype call: `type`, then `size`, then `count`.
    pub fn decode(kind: u64, size: u64, count: u64) -> Result<(Kind, u8), Error> {
        let kind = usize::try_from(kind)
            .ok()
            .and_then(|number| Kind::ALL.get(number).copied())
            .ok_or(Error::InvalidType)?;
        // From the table in objects.md. A CapTable is 64 × 2^n for n from 1.
        let bits = match kind {
            Kind::Untyped if (6..=47).contains(&size) => u8::try_from(size).unwrap(),
            Kind::CapTable if (7..=47).contains(&size) => u8::try_from(size).unwrap(),
            Kind::Untyped | Kind::CapTable => return Err(Error::InvalidSize),
            // "For a Thread it is 11, or 12 for one that can use AVX-512. 0 means 11."
            Kind::Thread if matches!(size, 11 | 12) => u8::try_from(size).unwrap(),
            _ if size != 0 => return Err(Error::InvalidSize),
            _ => kind.fixed_bits().unwrap(),
        };
        if (1..=256).contains(&count) {
            Ok((kind, bits))
        } else {
            Err(Error::InvalidCount)
        }
    }

    /// Does the next step of a long call.
    pub fn step(&mut self, call: &Found) -> Step {
        self.emptied = None;
        match call {
            Found::Retype { source, order } => self.retype_step(*source, order),
            Found::Revoke { slot } if self.cap(*slot).is_none() => Step::Failed(Error::EmptySlot),
            Found::Revoke { slot } => match self.next_container(call) {
                Some(dying) => self.empty_one_slot(dying),
                None => match self.node(*slot).children.first().copied() {
                    Some(child) => {
                        self.delete(child);
                        Step::Emptied
                    }
                    None => Step::Done,
                },
            },
            Found::Sweep => match self.next_container(call) {
                Some(dying) => {
                    let step = self.empty_one_slot(dying);
                    // "It takes turns": the others come first now.
                    if self.dying.contains(&dying) {
                        self.dying.retain(|other| *other != dying);
                        self.dying.push(dying);
                    }
                    step
                }
                None => Step::Done,
            },
        }
    }

    /// Returns the dying object that the next step of a call works on.
    pub fn next_container(&self, call: &Found) -> Option<u64> {
        let next = match call {
            Found::Retype { source: slot, .. } | Found::Revoke { slot } => {
                self.nodes.get(slot)?.children.first()
            }
            Found::Sweep => self.dying.first(),
        };
        next.copied().filter(|header| self.dying.contains(header))
    }

    fn retype_step(&mut self, source: u64, order: &Order) -> Step {
        // The checks, in the order of syscalls.md.
        let untyped = match self.cap(source) {
            None => return Step::Failed(Error::EmptySlot),
            Some(cap) if cap.kind != Kind::Untyped => return Step::Failed(Error::WrongKind),
            Some(cap) => cap,
        };
        if untyped.device && !matches!(order.kind, Kind::Untyped | Kind::Page) {
            return Step::Failed(Error::DeviceMemory);
        }
        let targets: Vec<u64> = (0..order.count).map(|i| order.target + i * SLOT).collect();
        if targets
            .iter()
            .any(|slot| self.must_be_empty(*slot).is_err())
        {
            return Step::Failed(Error::SlotInUse);
        }
        let size = 1 << order.bits;
        if order.count * size > untyped.size() {
            return Step::Failed(Error::NotEnoughRam);
        }

        // The table "Where they start depends on the Untyped's children".
        let children = &self.node(source).children;
        if children.is_empty() && untyped.used > 0 {
            if self.needs_flush() && !untyped.device {
                return Step::Waits;
            }
            return self.reset_step(source, untyped);
        }
        let start = (untyped.address + untyped.used).next_multiple_of(size);
        let end = start + order.count * size;
        if end > untyped.end() {
            let first = children[0];
            return if self.dying.contains(&first) {
                self.empty_one_slot(first)
            } else {
                Step::Failed(Error::NotEnoughRam)
            };
        }

        for (slot, i) in targets.into_iter().zip(0..) {
            let address = start + i * size;
            let cap = Capability::first(order.kind, address, order.bits, untyped.device);
            if order.kind.slots(order.bits) > 0 {
                self.containers.insert(address, (order.kind, order.bits));
            }
            if order.kind == Kind::Page && !untyped.device {
                // Nothing here says that a new Page is zero because it was
                // cleared. `check` proves that its RAM was clean.
                Rc::make_mut(&mut self.pages).insert(address, vec![0; 4096]);
            }
            if order.kind == Kind::Thread {
                self.threads
                    .insert(address, self.rules.new_thread(order.bits));
            }
            if order.kind != Kind::Untyped && !untyped.device {
                let dirty = Rc::make_mut(&mut self.dirty);
                for granule in granules(address, address + size) {
                    assert!(dirty.insert(granule), "{granule:#x} was not clear");
                }
            }
            let last = self.node(source).children.len();
            self.insert(slot, cap, source, last);
        }
        self.cap_mut(source).used = end - untyped.address;
        Step::Done
    }

    /// Clears the last 4,096 bytes before `used`, or fewer if fewer are left.
    /// Device memory is not cleared, so its `used` drops to 0 at once.
    fn reset_step(&mut self, source: u64, untyped: Capability) -> Step {
        let before = untyped.used;
        let used = if untyped.device {
            0
        } else {
            before.saturating_sub(PAGE)
        };
        self.set_used(source, used);
        Step::Reset {
            source,
            before,
            device: untyped.device,
        }
    }

    /// Lowers `used` of an Untyped and marks the RAM after it as clear.
    ///
    /// A test also calls this, to follow a reset that cleared fewer bytes per
    /// step than the model does.
    pub fn set_used(&mut self, source: u64, used: u64) {
        let cap = self.cap_mut(source);
        cap.used = used;
        let cap = *cap;
        Rc::make_mut(&mut self.dirty)
            .retain(|granule| !(cap.address + used..cap.end()).contains(granule));
    }

    /// Empties the next full slot of a dying container. Finishes the container
    /// if that was its last slot, or if no slot is full.
    ///
    /// "Emptying an Endpoint or Notification means to end the waits there."
    fn empty_one_slot(&mut self, header: u64) -> Step {
        if matches!(
            self.containers[&header].0,
            Kind::Endpoint | Kind::Notification
        ) {
            if !self.cancel_first(header) {
                return Step::Cancelled;
            }
            self.finish(header);
            return Step::Dissolved;
        }
        // "One step empties one slot", also if there is nothing in it.
        let position = self.positions[&header];
        self.positions.insert(header, position + 1);
        self.delete(header + position * SLOT);
        let (kind, bits) = self.containers[&header];
        if position < kind.slots(bits) {
            return Step::Emptied;
        }
        self.finish(header);
        Step::Finished
    }

    /// Takes a dying object that is empty out of the tree.
    fn finish(&mut self, header: u64) {
        let parent = self.nodes.remove(&header).unwrap().parent.unwrap();
        self.replace_child(parent, header, &[]);
        self.containers.remove(&header);
        self.dying.retain(|other| *other != header);
        self.positions.remove(&header);
    }

    // Pages.

    /// Finds the contents of the Page in a slot, if all of `offset..offset + len`
    /// lies inside it.
    fn page_bytes(&self, page: u64, offset: u64, len: usize) -> Result<(u64, usize), Error> {
        let cap = self.cap(page).ok_or(Error::EmptySlot)?;
        if cap.kind != Kind::Page {
            return Err(Error::WrongKind);
        }
        if cap.device {
            return Err(Error::DeviceMemory);
        }
        let offset = usize::try_from(offset).map_err(|_| Error::InvalidSize)?;
        match offset.checked_add(len) {
            Some(end) if end <= 4096 => Ok((cap.address, offset)),
            _ => Err(Error::InvalidSize),
        }
    }

    pub fn read_page(&self, page: u64, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        let (address, offset) = self.page_bytes(page, offset, bytes.len())?;
        bytes.copy_from_slice(&self.pages[&address][offset..offset + bytes.len()]);
        Ok(())
    }

    pub fn write_page(&mut self, page: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let (address, offset) = self.page_bytes(page, offset, bytes.len())?;
        let contents = Rc::make_mut(&mut self.pages).get_mut(&address).unwrap();
        contents[offset..offset + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    // Reading the state.

    /// Returns what a slot or header holds.
    pub fn held(&self, slot: u64) -> Held {
        match self.nodes.get(&slot).map(|node| node.held) {
            None => Held::Empty,
            Some(Held::Cap(cap)) if matches!(cap.kind, Kind::Page | Kind::PageTable) => {
                Held::Cap(Capability {
                    mapped: self.mapping_of(slot),
                    ..cap
                })
            }
            Some(other) => other,
        }
    }

    /// Returns the capability in a slot, if there is one.
    pub fn cap(&self, slot: u64) -> Option<Capability> {
        self.held(slot).cap()
    }

    /// Returns every full slot with its capability.
    pub fn caps(&self) -> impl Iterator<Item = (u64, Capability)> {
        self.nodes
            .keys()
            .filter_map(|slot| Some((*slot, self.cap(*slot)?)))
    }

    /// Reports whether `slot` lies in a container that some capability names.
    pub fn is_live_slot(&self, slot: u64) -> bool {
        self.containers
            .keys()
            .any(|at| !self.dying.contains(at) && self.holds(*at, slot))
    }

    /// Reports whether `slot` is one of the slots of a container.
    fn holds(&self, container: u64, slot: u64) -> bool {
        let (kind, bits) = self.containers[&container];
        let last = container + kind.slots(bits) * SLOT;
        slot > container && slot <= last && slot.is_multiple_of(SLOT)
    }

    /// Returns the slots of a live or dying container.
    pub fn slots_of(&self, container: u64) -> Vec<u64> {
        let (kind, bits) = self.containers[&container];
        (1..=kind.slots(bits))
            .map(|index| container + index * SLOT)
            .collect()
    }

    /// Returns the parent of the capability in `slot`.
    pub fn parent(&self, slot: u64) -> Option<u64> {
        self.nodes.get(&slot)?.parent
    }

    /// Returns how many children the capability in `slot` has.
    pub fn child_count(&self, slot: u64) -> usize {
        self.nodes.get(&slot).map_or(0, |node| node.children.len())
    }

    /// Returns the state in the form that the tests compare.
    /// Returns how often the kernel's clock ticks in a second.
    pub fn ticks_per_second(&self) -> u64 {
        self.rules.ticks_per_second
    }

    pub fn picture(&self) -> Picture {
        let mut tree = Vec::new();
        self.walk(self.root, 0, &mut tree);
        let slots = self
            .containers
            .keys()
            .flat_map(|container| self.slots_of(*container))
            .map(|slot| (slot, self.held(slot)))
            .collect();
        Picture {
            tree,
            slots,
            dying: self.dying.iter().copied().collect(),
            tables: self.tables(),
            threads: self.threads.clone(),
            queues: self.queues.clone(),
            waiting: self.waiting.clone(),
            callers: self.callers.clone(),
            bits: self.bits.clone(),
            receivers: self.receivers.clone(),
            servers: self.servers.clone(),
            replies: self
                .threads
                .iter()
                .filter_map(|(address, thread)| Some((thread.state.reply()?, *address)))
                .collect(),
            current: self.current,
            time_left: self.time_left(),
            has_connection: self.has_connection(),
            top: self.top_table(),
            nonsense: Vec::new(),
        }
    }

    fn walk(&self, slot: u64, depth: usize, tree: &mut Tree) {
        let node = self.node(slot);
        tree.push((depth, slot, self.held(slot)));
        for child in &node.children {
            self.walk(*child, depth + 1, tree);
        }
    }

    // Changing the tree.

    fn node(&self, slot: u64) -> &Node {
        &self.nodes[&slot]
    }

    fn node_mut(&mut self, slot: u64) -> &mut Node {
        self.nodes.get_mut(&slot).unwrap()
    }

    fn cap_mut(&mut self, slot: u64) -> &mut Capability {
        match &mut self.node_mut(slot).held {
            Held::Cap(cap) => cap,
            other => panic!("{slot:#x} holds {other:?}"),
        }
    }

    fn must_be_empty(&self, slot: u64) -> Result<(), Error> {
        match self.held(slot) {
            Held::Empty => Ok(()),
            _ => Err(Error::SlotInUse),
        }
    }

    /// Puts a capability into an empty slot, as child number `at` of `parent`.
    fn insert(&mut self, slot: u64, cap: Capability, parent: u64, at: usize) {
        let node = Node {
            held: Held::Cap(cap),
            parent: Some(parent),
            children: Vec::new(),
        };
        assert!(self.nodes.insert(slot, node).is_none(), "the slot was full");
        self.node_mut(parent).children.insert(at, slot);
    }

    /// Puts `new` where `old` was among the children of `parent`.
    fn replace_child(&mut self, parent: u64, old: u64, new: &[u64]) {
        let children = &mut self.node_mut(parent).children;
        let at = children.iter().position(|child| *child == old).unwrap();
        children.splice(at..=at, new.iter().copied());
    }

    /// Changes the state behind the model's back, so that a test can check that
    /// the comparison notices. `kernel.rs` uses these.
    pub fn sabotage(&mut self) -> Sabotage<'_> {
        Sabotage(self)
    }

    /// Checks the rules in `invariants.md` that apply to a state, by comparing
    /// everything with everything. Returns the first one that does not hold.
    pub fn check(&self) -> Result<(), String> {
        let broken = |rule: u8, slot: u64| Err(format!("rule {rule} is broken at {slot:#x}"));
        let ancestors = |slot: u64| {
            std::iter::successors(self.node(slot).parent, |above| self.node(*above).parent)
        };

        // The objects that caps name, and the dying ones.
        let mut objects: Vec<(u64, Capability)> = self.caps().collect();
        objects.retain(|(_, cap)| cap.range.is_none());
        for header in &self.dying {
            let (kind, bits) = self.containers[header];
            objects.push((*header, Capability::first(kind, *header, bits, false)));
        }
        for (at, (slot, object)) in objects.iter().enumerate() {
            if object.address % object.size() != 0 {
                return broken(13, *slot);
            }
            for (other_slot, other) in &objects[at + 1..] {
                let apart = object.end() <= other.address || other.end() <= object.address;
                if apart {
                    continue;
                }
                let nested = (object.kind == Kind::Untyped
                    && ancestors(*other_slot).any(|above| above == *slot))
                    || (other.kind == Kind::Untyped
                        && ancestors(*slot).any(|above| above == *other_slot));
                if !nested && !object.same_object(other) {
                    return broken(1, *slot);
                }
            }
        }

        for (slot, node) in &self.nodes {
            let one_parent = match node.parent {
                None => *slot == self.root,
                Some(above) => {
                    let siblings = &self.node(above).children;
                    siblings.iter().filter(|child| *child == slot).count() == 1
                }
            };
            let children_agree = node
                .children
                .iter()
                .all(|child| self.node(*child).parent == Some(*slot));
            if !one_parent || !children_agree {
                return broken(8, *slot);
            }
            let object = |slot: u64| match self.held(slot) {
                Held::Cap(cap) => cap,
                Held::Dying { kind, bits } => Capability::first(kind, slot, bits, false),
                other => panic!("{other:?} is a child"),
            };
            for pair in node.children.windows(2) {
                let (one, two) = (object(pair[0]), object(pair[1]));
                // `check_devices` looks at ranges.
                if one.range.is_some() || two.range.is_some() {
                    continue;
                }
                if !one.same_object(&two) && one.end() > two.address {
                    return broken(11, pair[0]);
                }
            }
            for child in &node.children {
                let (inner, Some(outer)) = (object(*child), node.held.cap()) else {
                    continue;
                };
                if inner.range.is_some() {
                    continue;
                }
                if outer.kind == Kind::Untyped {
                    let used = outer.address..=outer.address + outer.used;
                    if !used.contains(&inner.address) || !used.contains(&inner.end()) {
                        return broken(4, *child);
                    }
                    if inner.device != outer.device {
                        return broken(7, *child);
                    }
                } else if !inner.same_object(&outer) {
                    return broken(10, *child);
                } else if (outer.badge != 0 && inner.badge != outer.badge)
                    || gains(outer.rights, inner.rights)
                {
                    return broken(12, *child);
                }
            }
        }

        // Rule 9 and rule 14.
        if self.picture().tree.len() != self.nodes.len() {
            return broken(9, self.root);
        }
        for slot in self.nodes.keys() {
            let header = self.dying.contains(slot);
            let inside = self
                .containers
                .keys()
                .any(|container| self.holds(*container, *slot));
            if *slot != self.root && header == inside {
                return broken(9, *slot);
            }
        }
        for (container, (kind, bits)) in &self.containers {
            let object = Capability::first(*kind, *container, *bits, false);
            let named = self.caps().any(|(_, cap)| cap.same_object(&object));
            let listed = self.dying.iter().filter(|at| *at == container).count();
            if listed != usize::from(!named) {
                return broken(14, *container);
            }
        }

        // Rule 3.
        for (slot, cap) in self.caps() {
            let free = cap.address + cap.used..cap.end();
            if cap.kind == Kind::Untyped && !cap.device && self.dirty.range(free).next().is_some() {
                return broken(3, slot);
            }
        }
        self.check_threads()?;
        self.check_messages()?;
        self.check_devices()?;
        self.check_links()?;
        self.check_mappings()
    }
}

/// Reports whether `inner` has a right that `outer` lacks.
fn gains(outer: Option<Rights>, inner: Option<Rights>) -> bool {
    match (outer, inner) {
        (Some(outer), Some(inner)) => {
            (inner.read && !outer.read)
                || (inner.write && !outer.write)
                || (inner.extra && !outer.extra)
        }
        _ => outer.is_some() != inner.is_some(),
    }
}

/// Returns the start of every 64 bytes in a range.
fn granules(start: u64, end: u64) -> impl Iterator<Item = u64> {
    (start..end).step_by(64)
}

/// Changes to a model that no call would make.
pub struct Sabotage<'a>(&'a mut Model);

impl Sabotage<'_> {
    /// Makes a first child the sibling after its parent instead.
    pub fn promote_first_child(&mut self, slot: u64) {
        let parent = self.0.node(slot).parent.unwrap();
        let child = self.0.node_mut(slot).children.remove(0);
        self.0.node_mut(child).parent = Some(parent);
        self.0.replace_child(parent, slot, &[slot, child]);
    }

    /// Moves the last child of a slot to the front.
    pub fn rotate_children(&mut self, slot: u64) {
        self.0.node_mut(slot).children.rotate_right(1);
    }

    /// Gives a capability every right.
    pub fn grant_everything(&mut self, slot: u64) {
        let cap = self.0.cap_mut(slot);
        cap.rights = cap.rights.map(|_| Rights::ALL);
    }

    /// Puts a byte that is not zero into a Page.
    pub fn stain_page(&mut self, slot: u64) {
        self.0.write_page(slot, 4095, &[1]).unwrap();
    }

    /// Finishes the youngest dying container without emptying it.
    pub fn forget_dying(&mut self) {
        if let Some(header) = self.0.dying.pop() {
            for slot in self.0.slots_of(header) {
                if self.0.nodes.contains_key(&slot) {
                    self.0.dying.push(header);
                    return;
                }
            }
            self.0.dying.push(header);
            self.0.empty_one_slot(header);
        }
    }

    /// Makes the youngest dying container the first to be swept.
    pub fn reverse_dying(&mut self) {
        self.0.dying.reverse();
    }

    /// Gives the entry of the capability in `slot` back to the empty slot `old`.
    pub fn leave_back_link(&mut self, slot: u64, old: u64) {
        self.0.hand_over_mapping(slot, old);
    }

    /// Puts entries back that an operation cleared.
    pub fn restore_entries(&mut self, before: &Model) {
        self.0.entries.clone_from(&before.entries);
    }

    /// Forgets that the processor may remember old entries.
    pub fn drop_flush(&mut self) {
        self.0.flush = false;
    }

    /// Forgets the same about the IOMMUs.
    pub fn drop_device_flush(&mut self) {
        self.0.flush_devices = false;
    }

    /// Lets the entry of a table for a device name the level above the right one.
    pub fn raise_level(&mut self, slot: u64) {
        self.0.raise_level_of(slot);
    }

    /// Changes the order in the queue of a priority.
    pub fn queue(&mut self, priority: u64) -> &mut Vec<u64> {
        self.0.queues.entry(priority).or_default()
    }

    /// Lets a Thread find this in its vector registers.
    pub fn set_mark(&mut self, thread: u64, mark: Option<u64>) {
        match mark {
            Some(mark) => drop(self.0.marks.insert(thread, mark)),
            None => drop(self.0.marks.remove(&thread)),
        }
    }

    /// Changes a Thread.
    pub fn thread(&mut self, address: u64) -> &mut Thread {
        self.0.threads.get_mut(&address).unwrap()
    }

    /// Makes a Stopped Thread Ready, whatever it lacks.
    pub fn start(&mut self, address: u64) {
        self.0.join_back_with_new_turn(address);
    }

    /// Lets every Thread that has begun to wait since `before` be the first where
    /// it waits.
    pub fn serve_newcomers_first(&mut self, before: &Model) {
        for (at, list) in &mut self.0.waiting {
            if list.len() > before.waiting_at(*at).len() {
                list.rotate_right(1);
            }
        }
    }

    /// Clears bits that a Notification had.
    pub fn forget_bits(&mut self, notification: u64, bits: u64) {
        let left = self.0.bits(notification) & !bits;
        self.0.bits.retain(|at, _| *at != notification);
        if left != 0 {
            self.0.bits.insert(notification, left);
        }
    }

    /// Sets bits of a Notification, whoever waits there.
    pub fn set_bits(&mut self, notification: u64, bits: u64) {
        self.0.bits.insert(notification, bits);
    }

    /// Lets a Thread use a Notification, whatever it does.
    pub fn use_notification(&mut self, notification: u64, thread: u64) {
        self.0.receivers.insert(notification, thread);
    }

    /// Ends the wait of a Thread as if its object had died.
    pub fn cancel(&mut self, thread: u64) {
        self.0.cancel(thread, "is ended by mistake");
    }

    /// Lets a Thread go on with what it did in `before`, but in no list.
    pub fn restore_thread(&mut self, address: u64, before: &Model) {
        for queue in self.0.queues.values_mut() {
            queue.retain(|other| *other != address);
        }
        self.0.queues.retain(|_, queue| !queue.is_empty());
        *self.thread(address) = before.threads[&address];
    }

    /// Puts the callers of an Endpoint that is dying before all others there.
    pub fn put_callers_first(&mut self, endpoint: u64) {
        let threads = &self.0.threads;
        if let Some(list) = self.0.waiting.get_mut(&endpoint) {
            list.sort_by_key(|thread| threads[thread].state.via().is_none());
        }
    }

    /// Puts the dying object that is first in the list at its end, if it is an
    /// Endpoint or Notification.
    pub fn move_endpoint_back(&mut self) {
        let first = self.0.dying.first();
        if first.is_some_and(|first| self.0.slots_of(*first).is_empty()) {
            self.0.dying.rotate_left(1);
        }
    }

    /// Lets the entry of a device Page look like one for RAM.
    pub fn cache(&mut self, slot: u64) {
        self.0.cache_entry_of(slot);
    }

    /// Gives a capability another range.
    pub fn set_range(&mut self, slot: u64, range: Option<(u64, u64)>) {
        self.0.cap_mut(slot).range = range;
    }

    /// Changes what the kernel knows about lines back to what it was.
    pub fn restore_lines(&mut self, before: &Model) {
        self.0.lines.clone_from(&before.lines);
    }

    /// Changes how long it takes until the timer signals.
    pub fn set_timer(&mut self, left: Option<u64>) {
        self.0.lines.timer = left;
    }

    /// Lets the timer signal now, whether or not somebody has asked for that.
    pub fn signal_timer(&mut self) {
        self.0.lines.timer = Some(0);
        self.0.time_passes(0);
    }

    /// Lets a device keep its numbers although its connection has ended.
    pub fn keep_numbers(&mut self, before: &Model) {
        self.0.restore_owners(before);
    }

    /// Lets the IOMMUs know only what they knew before.
    pub fn keep_told(&mut self, before: &Model) {
        self.0.restore_told(before);
    }

    /// Takes all numbers away from a device.
    pub fn drop_numbers(&mut self, place: u16) {
        self.0.drop_numbers_of(place);
    }

    /// Forgets that an interrupt came again.
    pub fn forget_second(&mut self, number: u64) {
        self.0.forget_second_interrupt(number);
    }
}
