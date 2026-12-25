//! Ranges of memory, and what a program may do with them.

use abi::rights;

use super::{DEVICE_END, MAP_END, MAP_START, MAX_PAGES, PAGE_SIZE, PROGRAM_PAGES};

/// The address of a Page in the part of a program's memory that is free for `map`: a
/// multiple of 4,096 from [`MAP_START`] on and below [`MAP_END`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address(u64);

impl Address {
    /// Returns `None` if no range can start at `address`.
    #[must_use]
    pub const fn new(address: u64) -> Option<Self> {
        if MAP_START <= address && address < MAP_END && address.is_multiple_of(PAGE_SIZE) {
            Some(Self(address))
        } else {
            None
        }
    }

    /// Returns the address itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// How many Pages one request names, from 1 to [`MAX_PAGES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pages(u64);

impl Pages {
    /// Returns `None` for 0 and for numbers above [`MAX_PAGES`].
    #[must_use]
    pub const fn new(count: u64) -> Option<Self> {
        match count {
            1..=MAX_PAGES => Some(Self(count)),
            _ => None,
        }
    }

    /// Returns the number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Pages in a row, as one request names them. All of them lie in the part of a program's
/// memory that is free for `map`.
///
/// # Examples
/// ```
/// use protocol::memory::{Address, Pages, Range};
///
/// let last = Address::new(0x6fff_ffff_f000).unwrap();
/// let range = Range::new(last, Pages::new(1).unwrap()).unwrap();
/// assert_eq!(range.end(), 0x7000_0000_0000);
///
/// // A second Page would lie outside.
/// assert_eq!(Range::new(last, Pages::new(2).unwrap()), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Range {
    /// Where the first Page starts.
    address: Address,
    /// How many Pages there are.
    pages: Pages,
}

impl Range {
    /// Returns `None` if the range would end after [`MAP_END`].
    #[must_use]
    pub const fn new(address: Address, pages: Pages) -> Option<Self> {
        let range = Self { address, pages };
        if range.end() <= MAP_END {
            Some(range)
        } else {
            None
        }
    }

    /// Returns where the first Page starts.
    #[must_use]
    pub const fn address(self) -> Address {
        self.address
    }

    /// Returns how many Pages there are.
    #[must_use]
    pub const fn pages(self) -> Pages {
        self.pages
    }

    /// Returns the first address after the range.
    #[must_use]
    pub const fn end(self) -> u64 {
        // Both numbers have an upper limit, so neither step reaches the largest `u64`.
        let size = self.pages.get().saturating_mul(PAGE_SIZE);
        self.address.get().saturating_add(size)
    }
}

/// What a program may do with a range. Read is always allowed, and Write and Execute
/// never are together.
///
/// # Examples
/// ```
/// use protocol::memory::Access;
///
/// assert_eq!(Access::ReadWrite.bits(), 3);
/// assert_eq!(Access::from_bits(5), Some(Access::ReadExecute));
/// // Write without Read.
/// assert_eq!(Access::from_bits(2), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    /// Only Read.
    Read,
    /// Read and Write.
    ReadWrite,
    /// Read and Execute.
    ReadExecute,
}

impl Access {
    /// Returns the number that goes into a message: 1, 3 or 5.
    #[must_use]
    pub const fn bits(self) -> u64 {
        match self {
            Self::Read => rights::READ,
            Self::ReadWrite => rights::READ | rights::WRITE,
            Self::ReadExecute => rights::READ | rights::EXTRA,
        }
    }

    /// Undoes [`Access::bits`]. Returns `None` for every other number.
    #[must_use]
    pub fn from_bits(bits: u64) -> Option<Self> {
        [Self::Read, Self::ReadWrite, Self::ReadExecute]
            .into_iter()
            .find(|access| access.bits() == bits)
    }
}

/// What a program may do with memory that another one shares with it. Execute is
/// missing, because programs do not share code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SharedAccess {
    /// Only Read.
    Read,
    /// Read and Write.
    ReadWrite,
}

impl SharedAccess {
    /// Returns the number that goes into a message: 1 or 3.
    #[must_use]
    pub const fn bits(self) -> u64 {
        match self {
            Self::Read => Access::Read.bits(),
            Self::ReadWrite => Access::ReadWrite.bits(),
        }
    }

    /// Undoes [`SharedAccess::bits`]. Returns `None` for every other number.
    #[must_use]
    pub fn from_bits(bits: u64) -> Option<Self> {
        [Self::Read, Self::ReadWrite]
            .into_iter()
            .find(|access| access.bits() == bits)
    }
}

/// What kind of device memory a program maps. It can always read and write there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceAccess {
    /// The registers of a device. Every access reaches it at once and in order.
    Registers,
    /// The memory of a screen. The processor collects writes.
    Combine,
}

impl DeviceAccess {
    /// Returns the number that goes into a message, called `kind` in the specification.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Registers => 0,
            Self::Combine => 1,
        }
    }

    /// Undoes [`DeviceAccess::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            0 => Some(Self::Registers),
            1 => Some(Self::Combine),
            _ => None,
        }
    }
}

/// The physical address of a Page: a multiple of 4,096 below [`DEVICE_END`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceAddress(u64);

impl DeviceAddress {
    /// Returns `None` if no Page can start at `address`.
    #[must_use]
    pub const fn new(address: u64) -> Option<Self> {
        if address < DEVICE_END && address.is_multiple_of(PAGE_SIZE) {
            Some(Self(address))
        } else {
            None
        }
    }

    /// Returns the address itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Pages of device memory in a row, at least one.
///
/// # Examples
/// ```
/// use protocol::memory::{DeviceAddress, DeviceRange};
///
/// let start = DeviceAddress::new(0x8000_0000).unwrap();
/// let screen = DeviceRange::new(start, 1_000).unwrap();
/// assert_eq!(screen.end(), 0x803e_8000);
/// assert_eq!(DeviceRange::new(start, 0), None);
/// assert_eq!(DeviceRange::new(start, u64::MAX), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceRange {
    /// Where the first Page starts.
    address: DeviceAddress,
    /// How many Pages there are.
    pages: u64,
}

impl DeviceRange {
    /// Returns `None` if there are no Pages, or if the range would end after
    /// [`DEVICE_END`].
    #[must_use]
    pub const fn new(address: DeviceAddress, pages: u64) -> Option<Self> {
        let most = DEVICE_END.saturating_sub(address.get()) / PAGE_SIZE;
        if pages > 0 && pages <= most {
            Some(Self { address, pages })
        } else {
            None
        }
    }

    /// Returns where the first Page starts.
    #[must_use]
    pub const fn address(self) -> DeviceAddress {
        self.address
    }

    /// Returns how many Pages there are.
    #[must_use]
    pub const fn pages(self) -> u64 {
        self.pages
    }

    /// Returns the first address after the range.
    #[must_use]
    pub const fn end(self) -> u64 {
        // `new` has made sure that this is at most `DEVICE_END`.
        let size = self.pages.saturating_mul(PAGE_SIZE);
        self.address.get().saturating_add(size)
    }
}

impl From<SharedAccess> for Access {
    fn from(access: SharedAccess) -> Self {
        match access {
            SharedAccess::Read => Self::Read,
            SharedAccess::ReadWrite => Self::ReadWrite,
        }
    }
}

/// How many Pages a program may have: at least [`PROGRAM_PAGES`], which an empty program
/// needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Limit(u64);

impl Limit {
    /// Returns `None` if an empty program would exceed the limit.
    #[must_use]
    pub const fn new(pages: u64) -> Option<Self> {
        if pages >= PROGRAM_PAGES {
            Some(Self(pages))
        } else {
            None
        }
    }

    /// Returns the number of Pages.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}
