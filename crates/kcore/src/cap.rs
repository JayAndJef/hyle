//! Capabilities: records that name one kernel object each and say what their
//! holder may do with it. Two kinds name a range of numbers instead: interrupts
//! and I/O ports.

use abi::Error;

use crate::addr::{PhysAddr, SizeBits};
use crate::mem::limit;
use crate::slot::{SlotAddr, decode_link, decode_mapping, encode_link, encode_mapping};

/// What the holder of a capability may do with the object. The meaning depends
/// on the kind of object.
///
/// | Right | Endpoint | Notification | Page |
/// |---|---|---|---|
/// | `read` | Receive messages | Wait for signals | Map it readable |
/// | `write` | Send messages | Send signals | Map it writable |
/// | `extra` | Send a capability with a message | Nothing | Map it executable |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rights {
    /// Receive, wait or read.
    pub read: bool,
    /// Send, signal or write.
    pub write: bool,
    /// Send capabilities, or execute.
    pub extra: bool,
}

impl Rights {
    /// Every right. The first capability for a new object has these.
    pub const ALL: Self = Self {
        read: true,
        write: true,
        extra: true,
    };

    /// No right at all.
    pub const NONE: Self = Self {
        read: false,
        write: false,
        extra: false,
    };

    /// Decodes the `rights` argument of a copy call. Ignores bits that stand for
    /// no right.
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            read: bits & abi::rights::READ != 0,
            write: bits & abi::rights::WRITE != 0,
            extra: bits & abi::rights::EXTRA != 0,
        }
    }

    /// Decodes the `access` argument of a `map_page` call.
    ///
    /// # Errors
    /// `InvalidAccess` if Read is missing, or if a bit stands for no right. A
    /// program that did not get what it asked for would only notice when it
    /// faults.
    pub const fn for_mapping(bits: u64) -> Result<Self, Error> {
        let known = abi::rights::READ | abi::rights::WRITE | abi::rights::EXTRA;
        let rights = Self::from_bits(bits);
        if rights.read && bits & !known == 0 {
            Ok(rights)
        } else {
            Err(Error::InvalidAccess)
        }
    }

    /// Reports whether every right in `other` is in this set too.
    pub(crate) const fn include(self, other: Self) -> bool {
        (self.read || !other.read) && (self.write || !other.write) && (self.extra || !other.extra)
    }

    /// Returns the rights that are in both sets.
    #[must_use]
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            read: self.read && other.read,
            write: self.write && other.write,
            extra: self.extra && other.extra,
        }
    }
}

/// Whether a Thread has 2,048 or 4,096 bytes. That says which vector registers it
/// has, and never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadSize {
    /// 2,048 bytes.
    Small,
    /// 4,096 bytes, with room for the registers of AVX-512.
    Large,
}

impl ThreadSize {
    /// Returns the size of the whole Thread.
    #[must_use]
    pub const fn bits(self) -> SizeBits {
        match self {
            Self::Small => SizeBits::THREAD,
            Self::Large => SizeBits::LARGE_THREAD,
        }
    }
}

/// The type of a new object, together with its size where that can be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    /// Free RAM of this size.
    Untyped(SizeBits),
    /// An array of slots of this size in bytes, including its 64-byte header.
    CapTable(SizeBits),
    /// Something that runs code, of one of two sizes.
    Thread(ThreadSize),
    /// A meeting point for messages.
    Endpoint,
    /// A record of signals.
    Notification,
    /// A record of who waits for an answer.
    Reply,
    /// Part of the map from a program's addresses to Pages.
    PageTable,
    /// 4 KiB of RAM for a program to use.
    Page,
    /// The top of the map from a program's addresses to Pages.
    AddressSpace,
    /// The top of the map from a device's addresses to Pages.
    DeviceSpace,
}

impl ObjectType {
    /// How many type numbers there are.
    const COUNT: u64 = 10;

    /// The smallest Untyped: 64 bytes.
    pub const MIN_UNTYPED_BITS: u8 = 6;

    /// The smallest CapTable: a header and one slot, 128 bytes.
    pub const MIN_CAP_TABLE_BITS: u8 = 7;

    /// Decodes the `type` and `size` arguments of a retype call.
    ///
    /// The type numbers are, from 0: Untyped, CapTable, Thread, Endpoint,
    /// Notification, Reply, PageTable, Page, AddressSpace, DeviceSpace. `size` is a power
    /// of two for the first two. For a Thread it is 11 or 12, and 0 means 11. It must be
    /// 0 for the others.
    ///
    /// # Errors
    /// `InvalidType` for any other type number, then `InvalidSize` for a size
    /// that the type does not allow. Whether the processor has Threads of 4,096
    /// bytes is not known here: [`Core::retype`](crate::ops::Core::retype) checks it.
    pub fn new(kind: u64, size: u64) -> Result<Self, Error> {
        let sized = |least: u8| {
            u8::try_from(size)
                .ok()
                .filter(|bits| *bits >= least)
                .and_then(SizeBits::new)
                .ok_or(Error::InvalidSize)
        };
        if kind >= Self::COUNT {
            return Err(Error::InvalidType);
        }
        // The compiler can make a table of places in the code from this.
        let fixed = match limit(kind, Self::COUNT) {
            0 => return sized(Self::MIN_UNTYPED_BITS).map(Self::Untyped),
            1 => return sized(Self::MIN_CAP_TABLE_BITS).map(Self::CapTable),
            2 => {
                return match size {
                    0 | 11 => Ok(Self::Thread(ThreadSize::Small)),
                    12 => Ok(Self::Thread(ThreadSize::Large)),
                    _ => Err(Error::InvalidSize),
                };
            }
            3 => Self::Endpoint,
            4 => Self::Notification,
            5 => Self::Reply,
            6 => Self::PageTable,
            7 => Self::Page,
            8 => Self::AddressSpace,
            9 => Self::DeviceSpace,
            _ => return Err(Error::InvalidType),
        };
        if size == 0 {
            Ok(fixed)
        } else {
            Err(Error::InvalidSize)
        }
    }

    /// Reports whether [`ObjectType::new`] would accept this size.
    pub(crate) const fn has_allowed_size(self) -> bool {
        match self {
            Self::Untyped(size) => size.bits() >= Self::MIN_UNTYPED_BITS,
            Self::CapTable(size) => size.bits() >= Self::MIN_CAP_TABLE_BITS,
            _ => true,
        }
    }

    /// Returns the size of one object of this type.
    #[must_use]
    pub const fn size(self) -> SizeBits {
        match self {
            Self::Untyped(size) | Self::CapTable(size) => size,
            Self::Thread(size) => size.bits(),
            Self::Endpoint | Self::Notification | Self::Reply => SizeBits::SMALL_OBJECT,
            Self::PageTable | Self::AddressSpace | Self::DeviceSpace => SizeBits::TABLE,
            Self::Page => SizeBits::PAGE,
        }
    }
}

/// An object that can take many steps to empty after its last capability is gone:
/// one with slots inside, or one where Threads can wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// A CapTable of this size in bytes.
    CapTable(SizeBits),
    /// A Thread of this size, which has three slots.
    Thread(ThreadSize),
    /// An Endpoint, which has no slots. It is only a container while it is dying.
    Endpoint,
    /// A Notification, which has no slots. It is only a container while it is
    /// dying.
    Notification,
}

impl Container {
    /// Returns the size of the whole object.
    pub(crate) const fn size(self) -> SizeBits {
        match self {
            Self::CapTable(size) => size,
            Self::Thread(size) => size.bits(),
            Self::Endpoint | Self::Notification => SizeBits::SMALL_OBJECT,
        }
    }

    /// Returns the index of the last slot, or 0 without slots. The first one has
    /// index 1.
    pub(crate) const fn last_slot(self) -> u64 {
        match self {
            // One place is taken by the header.
            Self::CapTable(size) => (size.bytes() / SlotAddr::SIZE).saturating_sub(1),
            Self::Thread(_) => 3,
            Self::Endpoint | Self::Notification => 0,
        }
    }
}

/// Neighbouring numbers of interrupts, ports or shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    /// The first of them.
    pub first: u64,
    /// How many there are.
    pub count: u64,
}

impl Range {
    /// Reports whether all numbers of `part` are in this range. No sum here can
    /// be too large for 64 bits.
    pub(crate) const fn includes(self, part: Self) -> bool {
        match part.first.checked_sub(self.first) {
            Some(offset) => offset <= self.count && part.count <= self.count.saturating_sub(offset),
            None => false,
        }
    }
}

/// Who reads the entry of a table. That decides how the entry looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// The processor, for a program.
    Processor,
    /// The IOMMUs, for a device.
    Iommu,
}

/// Where a capability for a Page or PageTable is mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    /// The address of the entry, a multiple of 8.
    pub entry: PhysAddr,
    /// Who reads this entry.
    pub reader: Reader,
}

/// What a slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// Nothing.
    Empty,
    /// The top of the derivation tree. Only one slot holds this, in RAM of the
    /// kernel, and no program can name it.
    Root,
    /// Not a capability: the header of an object that no capability names any
    /// more, and that the kernel is still emptying.
    Dying {
        /// What is being taken apart.
        container: Container,
        /// For an object with slots: those with a lower index are empty. For an
        /// Endpoint or Notification: the address of its first waiting Thread plus
        /// 1, or 0 if none is left.
        position: u64,
        /// The object before this one in the list of dying objects.
        older: Option<SlotAddr>,
        /// The object after this one in the list.
        newer: Option<SlotAddr>,
    },
    /// Free RAM.
    Untyped {
        /// Its first byte.
        start: PhysAddr,
        /// How large it is.
        size: SizeBits,
        /// How many bytes from its start are not free.
        used: u64,
        /// Whether it is device memory instead of ordinary RAM.
        device: bool,
    },
    /// An array of slots.
    CapTable {
        /// Its first byte.
        object: PhysAddr,
        /// Its size in bytes.
        size: SizeBits,
    },
    /// Something that runs code.
    Thread {
        /// Its first byte.
        object: PhysAddr,
        /// How large it is.
        size: ThreadSize,
    },
    /// A meeting point for messages.
    Endpoint {
        /// Its first byte.
        object: PhysAddr,
        /// What the holder may do.
        rights: Rights,
        /// The number a receiver sees, or 0 for none.
        badge: u64,
    },
    /// A record of signals.
    Notification {
        /// Its first byte.
        object: PhysAddr,
        /// What the holder may do.
        rights: Rights,
        /// The number a receiver sees, or 0 for none.
        badge: u64,
    },
    /// A record of who waits for an answer.
    Reply {
        /// Its first byte.
        object: PhysAddr,
    },
    /// Part of an address space, below the top. It has exactly one capability.
    PageTable {
        /// Its first byte.
        object: PhysAddr,
        /// The entry that leads to it, if it is mapped.
        mapped: Option<Mapping>,
    },
    /// The top of an address space.
    AddressSpace {
        /// Its first byte.
        object: PhysAddr,
    },
    /// The top of the address space of a device.
    DeviceSpace {
        /// Its first byte.
        object: PhysAddr,
    },
    /// 4 KiB of RAM for a program to use.
    Page {
        /// Its first byte.
        object: PhysAddr,
        /// How the holder may map it.
        rights: Rights,
        /// Whether it is device memory instead of ordinary RAM.
        device: bool,
        /// The entry where this capability is mapped, if it is.
        mapped: Option<Mapping>,
    },
    /// Permission to use neighbouring interrupts.
    Interrupts {
        /// The number of the first one.
        first: u64,
        /// How many there are.
        count: u64,
    },
    /// Permission to use neighbouring I/O ports.
    Ports {
        /// The number of the first one.
        first: u64,
        /// How many there are.
        count: u64,
    },
    /// Permission to give out neighbouring shares of the processor's time.
    Shares {
        /// The number of the first one.
        first: u64,
        /// How many there are.
        count: u64,
    },
    /// Permission to say what the devices at neighbouring places can reach.
    Devices {
        /// The number of the first place.
        first: u64,
        /// How many there are.
        count: u64,
    },
}

/// A capability as a slot stores it: one byte or one 64-bit word per field. A
/// field that a kind does not use is 0.
///
/// | Kind | `first` | `second` | `third` |
/// |---|---|---|---|
/// | Dying | `older` | `position` | `newer` |
/// | Untyped | `start` | `used` | 0 |
/// | Endpoint, Notification | `object` | `badge` | 0 |
/// | PageTable, Page | `object` | 0 | `mapped` |
/// | Other objects | `object` | 0 | 0 |
/// | Interrupts, Ports, Shares, Devices | `first` | `count` | 0 |
/// | Empty, Root | 0 | 0 | 0 |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fields {
    /// Which variant of [`Cap`] this is.
    pub kind: u8,
    /// The power of two that is the size of an Untyped, a CapTable or a Thread, also
    /// of a CapTable or Thread that is dying.
    pub size: u8,
    /// The right `read`: 0 or 1.
    pub read: u8,
    /// The right `write`: 0 or 1.
    pub write: u8,
    /// The right `extra`: 0 or 1.
    pub extra: u8,
    /// Whether this is device memory: 0 or 1.
    pub device: u8,
    /// For a dying object: 1 for a CapTable, 2 for a Thread, 3 for an Endpoint, 4
    /// for a Notification.
    pub container: u8,
    /// See the table above.
    pub first: u64,
    /// See the table above.
    pub second: u64,
    /// See the table above.
    pub third: u64,
}

impl Fields {
    /// An empty slot.
    const ZERO: Self = Self {
        kind: 0,
        size: 0,
        read: 0,
        write: 0,
        extra: 0,
        device: 0,
        container: 0,
        first: 0,
        second: 0,
        third: 0,
    };

    /// Starts the fields of a capability of kind `kind` for the object at
    /// `object`.
    const fn object(kind: u8, object: PhysAddr) -> Self {
        Self {
            kind,
            first: object.raw(),
            ..Self::ZERO
        }
    }

    /// Returns the fields of a capability of kind `kind` for `count` numbers from
    /// `first` on.
    const fn range(kind: u8, first: u64, count: u64) -> Self {
        Self {
            kind,
            first,
            second: count,
            ..Self::ZERO
        }
    }

    /// Adds rights to the fields.
    fn with_rights(self, rights: Rights) -> Self {
        Self {
            read: u8::from(rights.read),
            write: u8::from(rights.write),
            extra: u8::from(rights.extra),
            ..self
        }
    }

    /// Reads the rights back.
    const fn rights(self) -> Rights {
        Rights {
            read: self.read == 1,
            write: self.write == 1,
            extra: self.extra == 1,
        }
    }
}

impl Cap {
    /// Returns the first capability for a new object at `start`: with every right
    /// and without a badge. `device` says which kind of memory it is made from.
    pub(crate) const fn for_new_object(kind: ObjectType, start: PhysAddr, device: bool) -> Self {
        let object = start;
        match kind {
            ObjectType::Untyped(size) => Self::Untyped {
                start,
                size,
                used: 0,
                device,
            },
            ObjectType::CapTable(size) => Self::CapTable { object, size },
            ObjectType::Thread(size) => Self::Thread { object, size },
            ObjectType::Endpoint => Self::Endpoint {
                object,
                rights: Rights::ALL,
                badge: 0,
            },
            ObjectType::Notification => Self::Notification {
                object,
                rights: Rights::ALL,
                badge: 0,
            },
            ObjectType::Reply => Self::Reply { object },
            ObjectType::PageTable => Self::PageTable {
                object,
                mapped: None,
            },
            ObjectType::AddressSpace => Self::AddressSpace { object },
            ObjectType::DeviceSpace => Self::DeviceSpace { object },
            ObjectType::Page => Self::Page {
                object,
                rights: Rights::ALL,
                device,
                mapped: None,
            },
        }
    }

    /// Returns where the object starts and how large it is, or `None` if this is
    /// not a capability for an object.
    pub(crate) const fn object(self) -> Option<(PhysAddr, SizeBits)> {
        match self {
            Self::Empty
            | Self::Root
            | Self::Dying { .. }
            | Self::Interrupts { .. }
            | Self::Ports { .. }
            | Self::Shares { .. }
            | Self::Devices { .. } => None,
            Self::Untyped { start, size, .. } => Some((start, size)),
            Self::CapTable { object, size } => Some((object, size)),
            Self::Thread { object, size } => Some((object, size.bits())),
            Self::Endpoint { object, .. }
            | Self::Notification { object, .. }
            | Self::Reply { object } => Some((object, SizeBits::SMALL_OBJECT)),
            Self::PageTable { object, .. }
            | Self::AddressSpace { object }
            | Self::DeviceSpace { object } => Some((object, SizeBits::TABLE)),
            Self::Page { object, .. } => Some((object, SizeBits::PAGE)),
        }
    }

    /// Returns where this capability is mapped, and who reads the entry there.
    pub(crate) const fn mapping(self) -> Option<Mapping> {
        match self {
            Self::PageTable { mapped, .. } | Self::Page { mapped, .. } => mapped,
            _ => None,
        }
    }

    /// Returns only the address of the entry where this capability is mapped.
    pub(crate) const fn mapped(self) -> Option<PhysAddr> {
        match self.mapping() {
            Some(mapping) => Some(mapping.entry),
            None => None,
        }
    }

    /// Returns the address and the shape of the container that a live capability
    /// names, or `None` if it names something without slots. That includes
    /// Endpoints and Notifications.
    pub(crate) const fn container(self) -> Option<(PhysAddr, Container)> {
        match self {
            Self::CapTable { object, size } => Some((object, Container::CapTable(size))),
            Self::Thread { object, size } => Some((object, Container::Thread(size))),
            _ => None,
        }
    }

    /// Returns the numbers that this capability is for, or `None` if it is not one
    /// for interrupts, ports, shares or devices.
    pub(crate) const fn range(self) -> Option<Range> {
        match self {
            Self::Interrupts { first, count }
            | Self::Ports { first, count }
            | Self::Shares { first, count }
            | Self::Devices { first, count } => Some(Range { first, count }),
            _ => None,
        }
    }

    /// Returns a capability of the same kind for a part of the range.
    ///
    /// # Errors
    /// `EmptySlot` or `WrongKind` if this is not a capability for interrupts, ports,
    /// shares or devices, `OutOfRange` if `part` is not in its range.
    pub(crate) const fn narrow(self, part: Range) -> Result<Self, Error> {
        let Range { first, count } = part;
        let (range, narrowed) = match self {
            Self::Empty => return Err(Error::EmptySlot),
            Self::Interrupts { first: f, count: c } => (
                Range { first: f, count: c },
                Self::Interrupts { first, count },
            ),
            Self::Ports { first: f, count: c } => {
                (Range { first: f, count: c }, Self::Ports { first, count })
            }
            Self::Shares { first: f, count: c } => {
                (Range { first: f, count: c }, Self::Shares { first, count })
            }
            Self::Devices { first: f, count: c } => {
                (Range { first: f, count: c }, Self::Devices { first, count })
            }
            _ => return Err(Error::WrongKind),
        };
        if range.includes(part) {
            Ok(narrowed)
        } else {
            Err(Error::OutOfRange)
        }
    }

    /// Reports whether two capabilities name the same object: their kind and
    /// their address are equal. Two Untypeds never do. Neither do two ranges, which
    /// name no object.
    pub(crate) fn same_object(self, other: Self) -> bool {
        match (self, other) {
            (Self::CapTable { object: a, .. }, Self::CapTable { object: b, .. })
            | (Self::Thread { object: a, .. }, Self::Thread { object: b, .. })
            | (Self::Endpoint { object: a, .. }, Self::Endpoint { object: b, .. })
            | (Self::Notification { object: a, .. }, Self::Notification { object: b, .. })
            | (Self::Reply { object: a }, Self::Reply { object: b })
            | (Self::PageTable { object: a, .. }, Self::PageTable { object: b, .. })
            | (Self::AddressSpace { object: a }, Self::AddressSpace { object: b })
            | (Self::DeviceSpace { object: a }, Self::DeviceSpace { object: b })
            | (Self::Page { object: a, .. }, Self::Page { object: b, .. }) => a == b,
            _ => false,
        }
    }

    /// Returns a copy of this capability with only those rights that are also in
    /// `rights`. Kinds without rights keep everything. The copy is not mapped,
    /// because each capability has a mapping of its own.
    pub(crate) const fn copy_with_at_most(self, rights: Rights) -> Self {
        let most = rights;
        match self {
            Self::Endpoint {
                object,
                rights,
                badge,
            } => Self::Endpoint {
                object,
                rights: rights.intersect(most),
                badge,
            },
            Self::Notification {
                object,
                rights,
                badge,
            } => Self::Notification {
                object,
                rights: rights.intersect(most),
                badge,
            },
            Self::Page {
                object,
                rights,
                device,
                mapped: _,
            } => Self::Page {
                object,
                rights: rights.intersect(most),
                device,
                mapped: None,
            },
            Self::Empty
            | Self::Root
            | Self::Dying { .. }
            | Self::Untyped { .. }
            | Self::CapTable { .. }
            | Self::Thread { .. }
            | Self::Reply { .. }
            | Self::PageTable { .. }
            | Self::AddressSpace { .. }
            | Self::DeviceSpace { .. }
            | Self::Interrupts { .. }
            | Self::Ports { .. }
            | Self::Shares { .. }
            | Self::Devices { .. } => self,
        }
    }

    /// Returns this capability with a badge, or `InvalidBadge` if it already has
    /// one or cannot have one.
    pub(crate) const fn with_badge(self, badge: u64) -> Result<Self, Error> {
        match self {
            Self::Endpoint {
                object,
                rights,
                badge: 0,
            } => Ok(Self::Endpoint {
                object,
                rights,
                badge,
            }),
            Self::Notification {
                object,
                rights,
                badge: 0,
            } => Ok(Self::Notification {
                object,
                rights,
                badge,
            }),
            _ => Err(Error::InvalidBadge),
        }
    }

    /// Returns the fields that a slot stores for this capability.
    pub(crate) fn encode(self) -> Fields {
        match self {
            Self::Empty => Fields::ZERO,
            Self::Root => Fields {
                kind: 1,
                ..Fields::ZERO
            },
            Self::Dying {
                container,
                position,
                older,
                newer,
            } => {
                let (container, size) = match container {
                    Container::CapTable(size) => (1, size.bits()),
                    Container::Thread(size) => (2, size.bits().bits()),
                    Container::Endpoint => (3, 0),
                    Container::Notification => (4, 0),
                };
                Fields {
                    kind: 2,
                    size,
                    container,
                    first: encode_link(older),
                    second: position,
                    third: encode_link(newer),
                    ..Fields::ZERO
                }
            }
            Self::Untyped {
                start,
                size,
                used,
                device,
            } => Fields {
                size: size.bits(),
                device: u8::from(device),
                second: used,
                ..Fields::object(3, start)
            },
            Self::CapTable { object, size } => Fields {
                size: size.bits(),
                ..Fields::object(4, object)
            },
            Self::Thread { object, size } => Fields {
                size: size.bits().bits(),
                ..Fields::object(5, object)
            },
            Self::Endpoint {
                object,
                rights,
                badge,
            } => Fields {
                second: badge,
                ..Fields::object(6, object).with_rights(rights)
            },
            Self::Notification {
                object,
                rights,
                badge,
            } => Fields {
                second: badge,
                ..Fields::object(7, object).with_rights(rights)
            },
            Self::Reply { object } => Fields::object(8, object),
            Self::PageTable { object, mapped } => Fields {
                third: encode_mapping(mapped),
                ..Fields::object(9, object)
            },
            Self::Page {
                object,
                rights,
                device,
                mapped,
            } => Fields {
                device: u8::from(device),
                third: encode_mapping(mapped),
                ..Fields::object(10, object).with_rights(rights)
            },
            Self::AddressSpace { object } => Fields::object(11, object),
            Self::Interrupts { first, count } => Fields::range(12, first, count),
            Self::Ports { first, count } => Fields::range(13, first, count),
            Self::Shares { first, count } => Fields::range(14, first, count),
            Self::DeviceSpace { object } => Fields::object(15, object),
            Self::Devices { first, count } => Fields::range(16, first, count),
        }
    }

    /// Undoes [`Cap::encode`]. Stops the kernel if no capability is stored this
    /// way.
    pub(crate) fn decode(fields: Fields) -> Self {
        let object = PhysAddr::new(fields.first);
        // Any fallback here differs from what was stored, so the check at the end
        // finds it.
        let size = SizeBits::new(fields.size).unwrap_or(SizeBits::MAX);
        let thread_size = if size == SizeBits::LARGE_THREAD {
            ThreadSize::Large
        } else {
            ThreadSize::Small
        };
        let cap = match fields.kind {
            1 => Self::Root,
            2 => Self::Dying {
                container: match fields.container {
                    1 => Container::CapTable(size),
                    3 => Container::Endpoint,
                    4 => Container::Notification,
                    _ => Container::Thread(thread_size),
                },
                position: fields.second,
                older: decode_link(fields.first),
                newer: decode_link(fields.third),
            },
            3 => Self::Untyped {
                start: object,
                size,
                used: fields.second,
                device: fields.device == 1,
            },
            4 => Self::CapTable { object, size },
            5 => Self::Thread {
                object,
                size: thread_size,
            },
            6 => Self::Endpoint {
                object,
                rights: fields.rights(),
                badge: fields.second,
            },
            7 => Self::Notification {
                object,
                rights: fields.rights(),
                badge: fields.second,
            },
            8 => Self::Reply { object },
            9 => Self::PageTable {
                object,
                mapped: decode_mapping(fields.third),
            },
            10 => Self::Page {
                object,
                rights: fields.rights(),
                device: fields.device == 1,
                mapped: decode_mapping(fields.third),
            },
            11 => Self::AddressSpace { object },
            12 => Self::Interrupts {
                first: fields.first,
                count: fields.second,
            },
            13 => Self::Ports {
                first: fields.first,
                count: fields.second,
            },
            14 => Self::Shares {
                first: fields.first,
                count: fields.second,
            },
            15 => Self::DeviceSpace { object },
            16 => Self::Devices {
                first: fields.first,
                count: fields.second,
            },
            _ => Self::Empty,
        };
        // This one comparison finds every unknown kind, impossible size, byte
        // that is neither 0 nor 1, and unused field that is not 0.
        assert!(
            cap.encode() == fields,
            "not a valid capability in a slot: {fields:?}"
        );
        cap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJECT: PhysAddr = PhysAddr::new(0x4000);
    const SOME: Rights = Rights {
        read: true,
        write: false,
        extra: true,
    };

    /// Returns a mapping at the entry with this address.
    fn at(entry: u64, reader: Reader) -> Option<Mapping> {
        let entry = PhysAddr::new(entry);
        Some(Mapping { entry, reader })
    }

    #[test]
    fn two_capabilities_name_the_same_object_by_kind_and_address() {
        let of_every_kind = |object| {
            let rights = Rights::ALL;
            let size = SizeBits::PAGE;
            [
                Cap::CapTable { object, size },
                Cap::Thread {
                    object,
                    size: ThreadSize::Small,
                },
                Cap::Endpoint {
                    object,
                    rights,
                    badge: 0,
                },
                Cap::Notification {
                    object,
                    rights,
                    badge: 0,
                },
                Cap::Reply { object },
                Cap::PageTable {
                    object,
                    mapped: None,
                },
                Cap::AddressSpace { object },
                Cap::DeviceSpace { object },
                Cap::Page {
                    object,
                    rights,
                    device: false,
                    mapped: None,
                },
            ]
        };
        let here = of_every_kind(OBJECT);
        let there = of_every_kind(PhysAddr::new(0x8000));
        for (i, cap) in here.into_iter().enumerate() {
            for (j, other) in here.into_iter().enumerate() {
                assert_eq!(cap.same_object(other), i == j, "{cap:?} {other:?}");
            }
            assert!(!cap.same_object(there[i]), "{cap:?}");
            assert!(!Cap::Empty.same_object(cap), "{cap:?}");
        }
        let untyped = Cap::Untyped {
            start: OBJECT,
            size: SizeBits::PAGE,
            used: 0,
            device: false,
        };
        assert!(!untyped.same_object(untyped));
    }

    #[test]
    fn every_kind_survives_storing() {
        let size = SizeBits::new(9).unwrap();
        let slot = Some(SlotAddr::new(OBJECT));
        let object = OBJECT;
        let caps = [
            Cap::Empty,
            Cap::Root,
            Cap::Dying {
                container: Container::CapTable(size),
                position: 5,
                older: slot,
                newer: None,
            },
            Cap::Dying {
                container: Container::Thread(ThreadSize::Small),
                position: 1,
                older: None,
                newer: slot,
            },
            Cap::Dying {
                container: Container::Thread(ThreadSize::Large),
                position: 3,
                older: slot,
                newer: None,
            },
            Cap::Dying {
                container: Container::Endpoint,
                position: 0x4801,
                older: None,
                newer: None,
            },
            Cap::Dying {
                container: Container::Notification,
                position: 0,
                older: slot,
                newer: slot,
            },
            Cap::Untyped {
                start: OBJECT,
                size,
                used: 128,
                device: true,
            },
            Cap::CapTable { object, size },
            Cap::Thread {
                object,
                size: ThreadSize::Small,
            },
            Cap::Thread {
                object,
                size: ThreadSize::Large,
            },
            Cap::Endpoint {
                object,
                rights: SOME,
                badge: u64::MAX,
            },
            Cap::Notification {
                object,
                rights: Rights::NONE,
                badge: 1,
            },
            Cap::Reply { object },
            Cap::PageTable {
                object,
                mapped: None,
            },
            Cap::PageTable {
                object,
                // An entry of a table at address 0.
                mapped: at(0, Reader::Processor),
            },
            Cap::PageTable {
                object,
                mapped: at(0, Reader::Iommu),
            },
            Cap::AddressSpace { object },
            Cap::DeviceSpace { object },
            Cap::Page {
                object,
                rights: SOME,
                device: true,
                mapped: None,
            },
            Cap::Page {
                object,
                rights: SOME,
                device: false,
                mapped: at(0x8a018, Reader::Processor),
            },
            Cap::Page {
                object,
                rights: SOME,
                device: false,
                mapped: at(0x8a018, Reader::Iommu),
            },
            Cap::Interrupts {
                first: 5,
                count: 171,
            },
            Cap::Ports {
                first: 0,
                count: 65_536,
            },
            Cap::Shares { first: 3, count: 1 },
            Cap::Devices {
                first: 24,
                count: 65_512,
            },
        ];
        for cap in caps {
            assert_eq!(Cap::decode(cap.encode()), cap);
        }
        assert_eq!(Cap::Empty.encode(), Fields::ZERO);
    }

    #[test]
    #[should_panic(expected = "not a valid capability")]
    fn an_unused_field_must_be_zero() {
        Cap::decode(Fields {
            second: 1,
            ..Cap::Reply { object: OBJECT }.encode()
        });
    }

    #[test]
    #[should_panic(expected = "not a valid capability")]
    fn a_thread_has_one_of_two_sizes() {
        let thread = ObjectType::Thread(ThreadSize::Large);
        Cap::decode(Fields {
            size: 13,
            ..Cap::for_new_object(thread, OBJECT, false).encode()
        });
    }

    #[test]
    fn a_retype_names_the_size_of_a_thread() {
        for (size, expected) in [
            (0, Ok(ThreadSize::Small)),
            (11, Ok(ThreadSize::Small)),
            (12, Ok(ThreadSize::Large)),
            (1, Err(Error::InvalidSize)),
            (10, Err(Error::InvalidSize)),
            (13, Err(Error::InvalidSize)),
            (11 + 256, Err(Error::InvalidSize)),
            (u64::MAX, Err(Error::InvalidSize)),
        ] {
            assert_eq!(ObjectType::new(2, size), expected.map(ObjectType::Thread));
        }
    }

    #[test]
    #[should_panic(expected = "not a valid capability")]
    fn a_flag_is_0_or_1() {
        Cap::decode(Fields {
            read: 2,
            ..Cap::for_new_object(ObjectType::Page, OBJECT, false).encode()
        });
    }

    #[test]
    fn the_same_address_is_not_enough_for_the_same_object() {
        let page = Cap::for_new_object(ObjectType::Page, OBJECT, false);
        let untyped = Cap::for_new_object(ObjectType::Untyped(SizeBits::PAGE), OBJECT, false);
        assert!(page.same_object(page));
        assert!(!page.same_object(untyped));
        assert!(!untyped.same_object(untyped));
    }

    #[test]
    #[should_panic(expected = "where nothing can start")]
    fn a_mapping_names_a_whole_entry() {
        Cap::decode(Fields {
            third: 0x8a01c + 1,
            ..Cap::for_new_object(ObjectType::Page, OBJECT, false).encode()
        });
    }

    #[test]
    fn a_copy_of_a_mapped_page_is_not_mapped() {
        let page = |rights, mapped| Cap::Page {
            object: OBJECT,
            rights,
            device: false,
            mapped,
        };
        let mapped = page(Rights::ALL, at(0x8a018, Reader::Iommu));
        assert_eq!(mapped.copy_with_at_most(SOME), page(SOME, None));
    }

    #[test]
    fn a_range_is_no_object() {
        let (first, count) = (0x4000, 4);
        let ranges = [
            Cap::Interrupts { first, count },
            Cap::Ports { first, count },
            Cap::Shares { first, count },
            Cap::Devices { first, count },
        ];
        for range in ranges {
            assert_eq!((range.object(), range.mapped()), (None, None));
            assert!(ranges.iter().all(|other| !range.same_object(*other)));
            assert_eq!(range.copy_with_at_most(Rights::NONE), range);
            assert_eq!(range.with_badge(1), Err(Error::InvalidBadge));
        }
    }

    #[test]
    fn a_range_can_only_become_narrower() {
        let ports = Cap::Ports {
            first: 0x40,
            count: 4,
        };
        let narrow = |first, count| ports.narrow(Range { first, count });
        for (first, count) in [(0x40, 4), (0x40, 1), (0x43, 1), (0x41, 2)] {
            assert_eq!(narrow(first, count), Ok(Cap::Ports { first, count }));
        }
        let shares = Cap::Shares { first: 1, count: 2 };
        let one = Range { first: 2, count: 1 };
        assert_eq!(shares.narrow(one), Ok(Cap::Shares { first: 2, count: 1 }));
        let devices = Cap::Devices { first: 1, count: 2 };
        assert_eq!(devices.narrow(one), Ok(Cap::Devices { first: 2, count: 1 }));
        let beyond = Range { first: 3, count: 1 };
        assert_eq!(devices.narrow(beyond), Err(Error::OutOfRange));
        assert_eq!(
            Cap::Reply { object: OBJECT }.narrow(one),
            Err(Error::WrongKind)
        );
        for (first, count) in [
            (0x3f, 1),
            (0x3f, 9),
            (0x40, 5),
            (0x43, 2),
            (0x44, 1),
            (0x41, u64::MAX),
            (u64::MAX, 1),
            (u64::MAX, u64::MAX),
        ] {
            assert_eq!(narrow(first, count), Err(Error::OutOfRange));
        }
        let part = Range { first: 0, count: 1 };
        assert_eq!(Cap::Empty.narrow(part), Err(Error::EmptySlot));
        let reply = Cap::Reply { object: OBJECT };
        assert_eq!(reply.narrow(part), Err(Error::WrongKind));
    }

    #[test]
    fn an_access_needs_read_and_no_unknown_bit() {
        assert_eq!(Rights::for_mapping(5), Ok(SOME));
        assert_eq!(Rights::for_mapping(7), Ok(Rights::ALL));
        for bits in [0, 2, 4, 6, 8, 9, 1 | 1 << 63] {
            assert_eq!(Rights::for_mapping(bits), Err(Error::InvalidAccess));
        }
    }

    #[test]
    fn containers_count_their_header() {
        let least = SizeBits::new(ObjectType::MIN_CAP_TABLE_BITS).unwrap();
        assert_eq!(Container::CapTable(least).last_slot(), 1);
        assert_eq!(Container::CapTable(SizeBits::PAGE).last_slot(), 63);
        for size in [ThreadSize::Small, ThreadSize::Large] {
            assert_eq!(Container::Thread(size).last_slot(), 3);
        }
        assert_eq!(Container::Endpoint.last_slot(), 0);
        assert_eq!(Container::Notification.last_slot(), 0);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Returns any size.
    fn any_size() -> SizeBits {
        let size = SizeBits::new(kani::any());
        // TRUST: these are all sizes there are.
        kani::assume(size.is_some());
        size.unwrap_or(SizeBits::MAX)
    }

    /// Returns any size of a Thread.
    fn any_thread_size() -> ThreadSize {
        if kani::any() {
            ThreadSize::Large
        } else {
            ThreadSize::Small
        }
    }

    /// Returns any rights.
    fn any_rights() -> Rights {
        Rights {
            read: kani::any(),
            write: kani::any(),
            extra: kani::any(),
        }
    }

    /// Returns any link that can be stored.
    fn any_link() -> Option<SlotAddr> {
        let address = PhysAddr::new(kani::any());
        // TRUST: slots start at multiples of 64. `decode_link` stops the kernel
        // for any other address.
        kani::assume(address.is_aligned(SizeBits::SMALL_OBJECT));
        kani::any::<bool>().then(|| SlotAddr::new(address))
    }

    /// Returns any table entry where a capability can be mapped.
    fn any_mapping() -> Option<Mapping> {
        let entry = PhysAddr::new(kani::any());
        // TRUST: entries are 8 bytes and start at multiples of 8.
        // `decode_mapping` stops the kernel for any other address.
        kani::assume(entry.is_aligned(SizeBits::ENTRY));
        let reader = if kani::any() {
            Reader::Iommu
        } else {
            Reader::Processor
        };
        kani::any::<bool>().then_some(Mapping { entry, reader })
    }

    /// Returns any value of `Cap`.
    fn any_cap() -> Cap {
        let object = PhysAddr::new(kani::any());
        let rights = any_rights();
        let badge = kani::any();
        let device = kani::any();
        let size = any_size();
        match kani::any::<u8>() {
            0 => Cap::Root,
            1 => Cap::Dying {
                container: match kani::any::<u8>() {
                    0 => Container::CapTable(size),
                    1 => Container::Thread(any_thread_size()),
                    2 => Container::Endpoint,
                    _ => Container::Notification,
                },
                position: kani::any(),
                older: any_link(),
                newer: any_link(),
            },
            2 => Cap::Untyped {
                start: object,
                size,
                used: kani::any(),
                device,
            },
            3 => Cap::CapTable { object, size },
            4 => Cap::Thread {
                object,
                size: any_thread_size(),
            },
            5 => Cap::Endpoint {
                object,
                rights,
                badge,
            },
            6 => Cap::Notification {
                object,
                rights,
                badge,
            },
            7 => Cap::Reply { object },
            8 => Cap::PageTable {
                object,
                mapped: any_mapping(),
            },
            9 => Cap::Page {
                object,
                rights,
                device,
                mapped: any_mapping(),
            },
            10 => Cap::AddressSpace { object },
            11 => Cap::Interrupts {
                first: kani::any(),
                count: kani::any(),
            },
            12 => Cap::Ports {
                first: kani::any(),
                count: kani::any(),
            },
            13 => Cap::Shares {
                first: kani::any(),
                count: kani::any(),
            },
            14 => Cap::DeviceSpace { object },
            15 => Cap::Devices {
                first: kani::any(),
                count: kani::any(),
            },
            _ => Cap::Empty,
        }
    }

    /// Returns the rights and the badge of a capability that has them.
    fn power(cap: Cap) -> (Rights, u64) {
        match cap {
            Cap::Endpoint { rights, badge, .. } | Cap::Notification { rights, badge, .. } => {
                (rights, badge)
            }
            Cap::Page { rights, .. } => (rights, 0),
            _ => (Rights::NONE, 0),
        }
    }

    /// Reports whether a capability is marked as one for device memory.
    fn is_device(cap: Cap) -> bool {
        matches!(
            cap,
            Cap::Untyped { device: true, .. } | Cap::Page { device: true, .. }
        )
    }

    /// Storing a capability and loading it again changes nothing.
    #[kani::proof]
    fn decode_undoes_encode() {
        let cap = any_cap();
        assert!(Cap::decode(cap.encode()) == cap);
    }

    /// A copy names the same object, has only rights that both its source and the
    /// caller's choice have, and never replaces a badge (rule 12). A copy of a
    /// Page is not mapped.
    #[kani::proof]
    fn a_copy_never_gains_power() {
        let source = any_cap();
        let chosen = any_rights();
        let badge: u64 = kani::any();
        let copy = source.copy_with_at_most(chosen);
        let copy = if badge == 0 {
            copy
        } else {
            match copy.with_badge(badge) {
                Ok(copy) => copy,
                Err(_) => return,
            }
        };
        let (had, old_badge) = power(source);
        let (has, new_badge) = power(copy);
        assert!(!has.read || (had.read && chosen.read));
        assert!(!has.write || (had.write && chosen.write));
        assert!(!has.extra || (had.extra && chosen.extra));
        assert!(old_badge == 0 || new_badge == old_badge);
        assert!(source.object() == copy.object());
        assert!(source.range() == copy.range());
        assert!(core::mem::discriminant(&source) == core::mem::discriminant(&copy));
        assert!(is_device(source) == is_device(copy));
        assert!(!matches!(copy, Cap::Page { .. }) || copy.mapped().is_none());
    }

    /// Whatever numbers a program asks for, `narrow` keeps the kind, and every
    /// number of the new range is in the old one (rule 10).
    #[kani::proof]
    fn narrowing_never_leaves_the_range() {
        let source = any_cap();
        let part = Range {
            first: kani::any(),
            count: kani::any(),
        };
        let Ok(narrowed) = source.narrow(part) else {
            return;
        };
        assert!(core::mem::discriminant(&source) == core::mem::discriminant(&narrowed));
        assert!(narrowed.range() == Some(part));
        let (old, number): (Option<Range>, u64) = (source.range(), kani::any());
        let holds = |range: Range| number >= range.first && number - range.first < range.count;
        assert!(!holds(part) || old.is_some_and(holds));
    }
}
