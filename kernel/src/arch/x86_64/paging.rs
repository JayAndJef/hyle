//! Building page tables at boot.
//!
//! A page table has 512 entries. Four levels of them lead from an address to a
//! page: each level uses 9 bits of the address, starting at bit 39.

use core::fmt;

use kcore::addr::{PhysAddr, ProgramAddr, SizeBits};
use kcore::boot::{BootError, FreeRam};
use kcore::machine::TableFormat;

/// The size of a page.
pub const PAGE: u64 = 4096;

/// The size of the large pages that map most of the RAM.
pub const LARGE_PAGE: u64 = 2 * 1024 * 1024;

/// How many entries of a top table belong to programs. The rest is the kernel's.
const PROGRAM_ENTRIES: u64 = 256;

/// Bits of an entry: it is in use.
const PRESENT: u64 = 1;
/// Writing is allowed.
const WRITABLE: u64 = 1 << 1;
/// Programs may use it.
const PROGRAM: u64 = 1 << 2;
/// The entry maps a large page instead of leading to another table.
const LARGE: u64 = 1 << 7;
/// The CPU does not cache the page. Both bits together mean that nothing else can
/// change that.
const UNCACHED: u64 = 1 << 3 | 1 << 4;
/// The CPU does not cache the page either, but collects writes to it. This bit alone
/// means that only after [`set_caching_types`](super::cpu::set_caching_types).
///
/// It has the same place in an entry for a large page.
const COMBINE: u64 = 1 << 3;
/// Execution is forbidden.
const NO_EXECUTE: u64 = 1 << 63;
/// The bits that hold a physical address.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// Bits that the CPU sets when it uses an entry, and when it writes to the page.
const SET_BY_CPU: u64 = 1 << 5 | 1 << 6;

/// The size of a table of the first program. The entries come first. `kcore` uses
/// the rest to remember which capability filled each of them.
const PROGRAM_TABLE: SizeBits = SizeBits::TABLE;

/// Who may do what with a page. A page is never writable and executable at once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read only.
    Read,
    /// Read and write.
    Write,
    /// Read and execute.
    Execute,
}

impl Access {
    /// Returns the bits that an entry needs.
    const fn bits(self) -> u64 {
        match self {
            Self::Read => NO_EXECUTE,
            Self::Write => WRITABLE | NO_EXECUTE,
            Self::Execute => 0,
        }
    }
}

/// Why a page could not be mapped.
#[derive(Debug)]
pub enum MapError {
    /// There was no RAM for another table.
    Ram(BootError),
    /// Something is mapped at this address already.
    InUse(u64),
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ram(reason) => write!(f, "no RAM for a page table: {reason:?}"),
            Self::InUse(address) => write!(f, "{address:#x} is mapped twice"),
        }
    }
}

/// Reaches RAM through the bootloader's mapping, before the kernel's own exists.
#[derive(Clone, Copy)]
pub struct BootRam {
    /// The difference between an address there and the physical address.
    offset: u64,
}

impl BootRam {
    /// Describes the bootloader's mapping.
    ///
    /// # Safety
    /// All free RAM must be mapped, readable and writable at its physical address
    /// plus `offset`, for as long as the value is used.
    pub const unsafe fn new(offset: u64) -> Self {
        Self { offset }
    }

    /// Returns where a physical address can be reached.
    pub const fn at(self, address: PhysAddr) -> *mut u8 {
        (self.offset + address.raw()) as *mut u8
    }

    /// Takes a cleared page out of the free RAM.
    ///
    /// # Errors
    /// If no RAM is left.
    pub fn take_page(self, ram: &mut FreeRam) -> Result<PhysAddr, BootError> {
        self.take(ram, SizeBits::PAGE)
    }

    /// Takes a cleared piece of this size out of the free RAM.
    ///
    /// # Errors
    /// If no RAM is left.
    pub fn take(self, ram: &mut FreeRam, size: SizeBits) -> Result<PhysAddr, BootError> {
        let start = ram.take(size)?;
        // SAFETY: `new` was promised that free RAM is mapped here. This piece was
        // free, so nothing else uses it.
        unsafe { self.at(start).write_bytes(0, size.bytes() as usize) };
        Ok(start)
    }
}

/// The page tables of one address space, while boot builds them.
#[derive(Clone, Copy)]
pub struct AddressSpace {
    /// The top table.
    top: PhysAddr,
    /// How to reach the tables.
    boot_ram: BootRam,
}

impl AddressSpace {
    /// Makes an address space without any page, for the kernel alone.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    pub fn new(boot_ram: BootRam, ram: &mut FreeRam) -> Result<Self, MapError> {
        let top = boot_ram.take_page(ram).map_err(MapError::Ram)?;
        Ok(Self { top, boot_ram })
    }

    /// Makes an address space with the same kernel half as this one. Later
    /// changes below the top table show up in both.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    pub fn with_same_kernel(self, ram: &mut FreeRam) -> Result<Self, MapError> {
        let top = self
            .boot_ram
            .take(ram, PROGRAM_TABLE)
            .map_err(MapError::Ram)?;
        let new = Self { top, ..self };
        for index in PROGRAM_ENTRIES..512 {
            let entry = self.read(self.top, index);
            new.write(new.top, index, entry);
        }
        Ok(new)
    }

    /// Returns what `kcore` must know about page tables. Every address space gets
    /// the kernel's half of this one.
    ///
    /// # Errors
    /// If the kernel's half has more entries than fit into the list. Each one is
    /// for 512 GiB.
    pub fn format(self) -> Result<TableFormat, &'static str> {
        let mut kernel = [(0, 0); 8];
        let mut places = kernel.iter_mut();
        for index in PROGRAM_ENTRIES..512 {
            let entry = self.read(self.top, index) & !SET_BY_CPU;
            if entry != 0 {
                let place = places.next().ok_or("the computer has too much RAM")?;
                *place = (index as usize, entry);
            }
        }
        let page = PRESENT | PROGRAM;
        Ok(TableFormat {
            table: PRESENT | WRITABLE | PROGRAM,
            pages: [
                page | NO_EXECUTE,
                page | WRITABLE | NO_EXECUTE,
                page,
                page | WRITABLE,
            ],
            device: UNCACHED,
            combine: COMBINE,
            set_by_processor: SET_BY_CPU,
            kernel,
        })
    }

    /// Returns the physical address of the top table.
    pub const fn top(self) -> PhysAddr {
        self.top
    }

    /// Maps one page for the kernel.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    pub fn map_kernel(
        self,
        ram: &mut FreeRam,
        address: u64,
        page: PhysAddr,
        access: Access,
    ) -> Result<(), MapError> {
        self.map(ram, address, page.raw() | access.bits(), 1)
    }

    /// Maps one page with the registers of a device for the kernel.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    pub fn map_device(
        self,
        ram: &mut FreeRam,
        address: u64,
        page: PhysAddr,
    ) -> Result<(), MapError> {
        let entry = page.raw() | Access::Write.bits() | UNCACHED;
        self.map(ram, address, entry, 1)
    }

    /// Maps one page for a program.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    pub fn map_program(
        self,
        ram: &mut FreeRam,
        address: ProgramAddr,
        page: PhysAddr,
        access: Access,
    ) -> Result<(), MapError> {
        let entry = page.raw() | access.bits() | PROGRAM;
        self.map(ram, address.raw(), entry, 1)
    }

    /// Maps `len` bytes of RAM for the kernel to read and write, with large pages
    /// where they fit. Everything must be a multiple of the page size.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    pub fn map_ram(
        self,
        ram: &mut FreeRam,
        address: u64,
        start: PhysAddr,
        len: u64,
    ) -> Result<(), MapError> {
        self.map_range(ram, address, start, len, Access::Write.bits())
    }

    /// Maps the memory of the screen for the kernel to write, from the page with `start` to
    /// the one with the last of `len` bytes. The CPU collects the writes. `address` is where
    /// `start` appears, at the same distance from a multiple of 2 MiB.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    pub fn map_screen(
        self,
        ram: &mut FreeRam,
        address: u64,
        start: u64,
        len: u64,
    ) -> Result<(), MapError> {
        let before = start % PAGE;
        let first = PhysAddr::new(start - before);
        let len = (before + len).next_multiple_of(PAGE);
        let bits = Access::Write.bits() | COMBINE;
        self.map_range(ram, address - before, first, len, bits)
    }

    /// Maps `len` bytes with these bits in every entry, with large pages where they fit.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    fn map_range(
        self,
        ram: &mut FreeRam,
        address: u64,
        start: PhysAddr,
        len: u64,
        bits: u64,
    ) -> Result<(), MapError> {
        let mut done = 0;
        while done < len {
            let page = start.raw() + done;
            let is_large = page.is_multiple_of(LARGE_PAGE)
                && (address + done).is_multiple_of(LARGE_PAGE)
                && len - done >= LARGE_PAGE;
            if is_large {
                self.map(ram, address + done, page | bits | LARGE, 2)?;
                done += LARGE_PAGE;
            } else {
                self.map(ram, address + done, page | bits, 1)?;
                done += PAGE;
            }
        }
        Ok(())
    }

    /// Stores `entry` for `address` in the table of level `last`, and makes the
    /// tables above it. Level 4 is the top.
    ///
    /// # Errors
    /// If there is no RAM left for a table.
    /// If something is mapped at the address already.
    fn map(self, ram: &mut FreeRam, address: u64, entry: u64, last: u32) -> Result<(), MapError> {
        let mut table = self.top;
        for level in (last + 1..=4).rev() {
            let index = index(address, level);
            let next = self.read(table, index);
            if next & LARGE != 0 {
                return Err(MapError::InUse(address));
            }
            table = if next & PRESENT == 0 {
                // The last level decides what is allowed.
                let shared = entry & PROGRAM;
                let size = if shared == 0 {
                    SizeBits::PAGE
                } else {
                    PROGRAM_TABLE
                };
                let new = self.boot_ram.take(ram, size).map_err(MapError::Ram)?;
                self.write(table, index, new.raw() | PRESENT | WRITABLE | shared);
                new
            } else {
                PhysAddr::new(next & ADDRESS)
            };
        }
        let index = index(address, last);
        if self.read(table, index) & PRESENT != 0 {
            return Err(MapError::InUse(address));
        }
        self.write(table, index, entry | PRESENT);
        Ok(())
    }

    /// Reads entry `index`, which is below 512, of a table.
    fn read(self, table: PhysAddr, index: u64) -> u64 {
        let entry = PhysAddr::new(table.raw() + index * 8);
        // SAFETY: `table` is a page that `take_page` returned, so it is mapped,
        // and the entry lies inside it.
        unsafe { self.boot_ram.at(entry).cast::<u64>().read() }
    }

    /// Writes entry `index`, which is below 512, of a table.
    fn write(self, table: PhysAddr, index: u64, value: u64) {
        let entry = PhysAddr::new(table.raw() + index * 8);
        // SAFETY: as in `read`. The CPU does not use these tables yet.
        unsafe { self.boot_ram.at(entry).cast::<u64>().write(value) };
    }
}

/// Returns the entry that `address` uses in a table of the given level.
const fn index(address: u64, level: u32) -> u64 {
    address >> (12 + 9 * (level - 1)) & 511
}
