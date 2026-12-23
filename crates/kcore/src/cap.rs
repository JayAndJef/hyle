//! Capabilities: records that name one kernel object each and say what their
//! holder may do with it.

use abi::Error;

use crate::addr::{PhysAddr, SizeBits};
use crate::slot::SlotAddr;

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

/// The type of a new object, together with its size where that can be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    /// Free RAM of this size.
    Untyped(SizeBits),
    /// An array of slots of this size in bytes, including its 64-byte header.
    CapTable(SizeBits),
    /// Something that runs code.
    Thread,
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
}

impl ObjectType {
    /// The smallest Untyped: 64 bytes.
    pub const MIN_UNTYPED_BITS: u8 = 6;

    /// The smallest CapTable: a header and one slot, 128 bytes.
    pub const MIN_CAP_TABLE_BITS: u8 = 7;

    /// Decodes the `type` and `size` arguments of a retype call.
    ///
    /// The type numbers are, from 0: Untyped, CapTable, Thread, Endpoint,
    /// Notification, Reply, PageTable, Page. `size` is a power of two for the
    /// first two and must be 0 for the others.
    ///
    /// # Errors
    /// `InvalidType` for any other type number, then `InvalidSize` for a size
    /// that the type does not allow.
    pub fn new(kind: u64, size: u64) -> Result<Self, Error> {
        let sized = |least: u8| {
            u8::try_from(size)
                .ok()
                .filter(|bits| *bits >= least)
                .and_then(SizeBits::new)
                .ok_or(Error::InvalidSize)
        };
        let fixed = match kind {
            0 => return sized(Self::MIN_UNTYPED_BITS).map(Self::Untyped),
            1 => return sized(Self::MIN_CAP_TABLE_BITS).map(Self::CapTable),
            2 => Self::Thread,
            3 => Self::Endpoint,
            4 => Self::Notification,
            5 => Self::Reply,
            6 => Self::PageTable,
            7 => Self::Page,
            _ => return Err(Error::InvalidType),
        };
        if size == 0 {
            Ok(fixed)
        } else {
            Err(Error::InvalidSize)
        }
    }

    /// Returns the size of one object of this type.
    #[must_use]
    pub const fn size(self) -> SizeBits {
        match self {
            Self::Untyped(size) | Self::CapTable(size) => size,
            Self::Thread => SizeBits::THREAD,
            Self::Endpoint | Self::Notification | Self::Reply => SizeBits::SMALL_OBJECT,
            Self::PageTable | Self::Page => SizeBits::PAGE,
        }
    }
}

/// An object with slots inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// A CapTable of this size in bytes.
    CapTable(SizeBits),
    /// A Thread, which has three slots.
    Thread,
}

/// What a slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// Nothing.
    Empty,
    /// The top of the derivation tree. Only one slot holds this, in RAM of the
    /// kernel, and no program can name it.
    Root,
    /// Not a capability: the header of a container that no capability names any
    /// more, and whose slots the kernel is still emptying.
    Dying {
        /// What is being taken apart.
        container: Container,
        /// Slots with a lower index are empty.
        position: u64,
        /// The container before this one in the list of dying containers.
        older: Option<SlotAddr>,
        /// The container after this one in the list.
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
    /// Part of an address space.
    PageTable {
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
    },
}
