//! Physical addresses, addresses of programs, and power-of-two sizes.
//!
//! These are separate types so that a physical address cannot be mistaken for a
//! virtual one, a size, or a slot number. No arithmetic here can wrap around: an
//! operation whose result does not fit returns `None`.

use abi::Error;

use crate::machine::PROGRAM_END;

/// The size of a block of RAM, stored as the power of two it equals.
///
/// Kernel objects always have such a size and start at a multiple of it.
/// Storing the exponent means an invalid size cannot be written down.
///
/// # Examples
/// ```
/// use kcore::addr::SizeBits;
///
/// let page = SizeBits::new(12).unwrap();
/// assert_eq!(page.bytes(), 4096);
/// assert!(SizeBits::new(48).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SizeBits(u8);

impl SizeBits {
    /// The largest size, 2^47 bytes (128 TiB). It keeps every size far away from
    /// the limit of a 64-bit number.
    pub const MAX: Self = Self(47);

    /// The size of an Endpoint, a Notification and a Reply: 64 bytes.
    pub const SMALL_OBJECT: Self = Self(6);

    /// The size of an ordinary Thread: 2,048 bytes. Every Thread starts at a multiple
    /// of this.
    pub const THREAD: Self = Self(11);

    /// The size of a Thread with room for the registers of AVX-512: 4,096 bytes.
    pub const LARGE_THREAD: Self = Self(12);

    /// The size of a Page: 4,096 bytes.
    pub const PAGE: Self = Self(12);

    /// The size of a PageTable and an AddressSpace: 4,096 bytes of entries, and
    /// as many that say which slot each entry belongs to.
    pub const TABLE: Self = Self(13);

    /// The size of the kernel's CapTable for the connections of interrupts: 256
    /// times 64 bytes.
    pub const CONNECTIONS: Self = Self(14);

    /// The size of the kernel's CapTable for connected devices: 128 times 64 bytes.
    pub const CONNECTED_DEVICES: Self = Self(13);

    /// The registers of an I/O APIC start at a multiple of this: 1 KiB.
    pub(crate) const CONTROLLER: Self = Self(10);

    /// The size of one entry of a PageTable: 8 bytes.
    pub(crate) const ENTRY: Self = Self(3);

    /// Makes the size 2^`bits` bytes, or `None` if it is larger than
    /// [`SizeBits::MAX`].
    #[must_use]
    pub const fn new(bits: u8) -> Option<Self> {
        if bits <= Self::MAX.0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    /// Returns the exponent: 12 for a 4,096-byte page.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns the size in bytes.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        1 << self.0
    }

    /// Returns the bits of an address that are zero when it is a multiple of
    /// this size.
    const fn low_mask(self) -> u64 {
        // `bytes` is at least 1, so this never saturates.
        self.bytes().saturating_sub(1)
    }
}

/// The address of a byte of RAM or device memory, as the hardware numbers it.
///
/// Programs name objects by slot number, so system calls do not use these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysAddr(u64);

impl PhysAddr {
    /// Wraps a raw physical address.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw address.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Returns the address `bytes` further on, or `None` if it does not fit in
    /// 64 bits.
    #[must_use]
    pub const fn checked_add(self, bytes: u64) -> Option<Self> {
        match self.0.checked_add(bytes) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }

    /// Returns the address of the byte `offset` bytes into an object that starts
    /// here. Every object ends before the last 64-bit address, so this is exact
    /// for any offset inside one. Any other result stops at the limit, which is
    /// outside every window.
    pub(crate) const fn plus(self, offset: u64) -> Self {
        Self(self.0.saturating_add(offset))
    }

    /// Reports whether the address is a multiple of `size`.
    #[must_use]
    pub const fn is_aligned(self, size: SizeBits) -> bool {
        self.0 & size.low_mask() == 0
    }

    /// Returns the last multiple of `size` at or before this address.
    #[must_use]
    pub const fn align_down(self, size: SizeBits) -> Self {
        Self(self.0 & !size.low_mask())
    }

    /// Returns the first multiple of `size` at or after this address, or `None`
    /// if it does not fit in 64 bits.
    ///
    /// # Examples
    /// ```
    /// use kcore::addr::{PhysAddr, SizeBits};
    ///
    /// let page = SizeBits::new(12).unwrap();
    /// let aligned = PhysAddr::new(0x4a_2010).align_up(page);
    /// assert_eq!(aligned, Some(PhysAddr::new(0x4a_3000)));
    /// ```
    #[must_use]
    pub const fn align_up(self, size: SizeBits) -> Option<Self> {
        match self.0.checked_add(size.low_mask()) {
            Some(raw) => Some(Self(raw & !size.low_mask())),
            None => None,
        }
    }
}

/// An address in the half of the address space that belongs to programs, checked
/// to be below [`PROGRAM_END`].
///
/// A program chooses these numbers, so the kernel cannot trust them. As the check
/// is the only way to make this type, a function that takes one cannot be called
/// with an address of the kernel. The kernel never reads or writes there.
///
/// # Examples
/// ```
/// use kcore::addr::ProgramAddr;
///
/// assert!(ProgramAddr::new(0x40_0000).is_ok());
/// // This is in the kernel's half.
/// assert!(ProgramAddr::new(0xffff_8000_0000_5000).is_err());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProgramAddr(u64);

impl ProgramAddr {
    /// Wraps an address that programs can use.
    ///
    /// # Errors
    /// `InvalidAddress` if it is not below [`PROGRAM_END`].
    pub const fn new(raw: u64) -> Result<Self, Error> {
        if raw < PROGRAM_END {
            Ok(Self(raw))
        } else {
            Err(Error::InvalidAddress)
        }
    }

    /// Wraps an address where a Page can start.
    ///
    /// # Errors
    /// `InvalidAddress` if it is not below [`PROGRAM_END`], or not a multiple of
    /// 4,096.
    pub const fn new_page(raw: u64) -> Result<Self, Error> {
        match Self::new(raw) {
            Ok(address) if address.is_page_start() => Ok(address),
            _ => Err(Error::InvalidAddress),
        }
    }

    /// Returns the raw address.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Reports whether a Page can start here: at a multiple of 4,096.
    pub(crate) const fn is_page_start(self) -> bool {
        self.0 & SizeBits::PAGE.low_mask() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_up_keeps_an_aligned_address() {
        let page = SizeBits::new(12).unwrap();
        let addr = PhysAddr::new(0x3000);
        assert_eq!(addr.align_up(page), Some(addr));
    }

    #[test]
    fn align_up_reports_overflow() {
        let page = SizeBits::new(12).unwrap();
        assert_eq!(PhysAddr::new(u64::MAX).align_up(page), None);
    }

    #[test]
    fn programs_have_only_addresses_below_the_end() {
        let last = PROGRAM_END - 1;
        assert_eq!(ProgramAddr::new(last).map(ProgramAddr::raw), Ok(last));
        // These are the end itself, one between the halves, and two of the kernel.
        for raw in [PROGRAM_END, 1 << 47, 0xffff_8000_0000_0000, u64::MAX] {
            assert_eq!(ProgramAddr::new(raw), Err(Error::InvalidAddress));
            assert_eq!(ProgramAddr::new_page(raw), Err(Error::InvalidAddress));
        }
    }

    #[test]
    fn a_page_starts_at_a_multiple_of_its_size() {
        for raw in [0, 0x1000, PROGRAM_END - 0x1000] {
            assert_eq!(ProgramAddr::new_page(raw), ProgramAddr::new(raw));
        }
        for raw in [1, 0xfff, 0x1008, PROGRAM_END - 1] {
            assert!(ProgramAddr::new(raw).is_ok());
            assert_eq!(ProgramAddr::new_page(raw), Err(Error::InvalidAddress));
        }
    }

    #[test]
    fn sizes_stop_at_the_maximum() {
        assert_eq!(SizeBits::new(47), Some(SizeBits::MAX));
        assert_eq!(SizeBits::new(48), None);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// For every address and size, `align_up` returns an aligned address less
    /// than one block further on, and fails only when none fits.
    #[kani::proof]
    fn align_up_is_the_next_multiple() {
        let addr = PhysAddr::new(kani::any());
        let Some(size) = SizeBits::new(kani::any()) else {
            return;
        };
        match addr.align_up(size) {
            Some(up) => {
                assert!(up.is_aligned(size));
                assert!(up >= addr);
                assert!(up.raw() - addr.raw() < size.bytes());
            }
            None => assert!(addr.raw() > u64::MAX - size.bytes() + 1),
        }
    }
}
