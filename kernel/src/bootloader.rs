//! What the kernel asks Limine, the bootloader, for.
//!
//! Limine finds the requests below in the file of the kernel and fills in the
//! answers before the kernel starts. The answers lie in RAM that is only mapped
//! in Limine's own page tables, so they must be used before the kernel switches
//! to its own.

use kcore::addr::PhysAddr;
use limine::BaseRevision;
use limine::memory_map::{Entry, EntryType};
use limine::request::{
    ExecutableAddressRequest, HhdmRequest, MemoryMapRequest, ModuleRequest, RequestsEndMarker,
    RequestsStartMarker, RsdpRequest,
};

/// Marks where the requests start.
#[used]
#[unsafe(link_section = ".requests_start_marker")]
static START: RequestsStartMarker = RequestsStartMarker::new();

/// Marks where the requests end.
#[used]
#[unsafe(link_section = ".requests_end_marker")]
static END: RequestsEndMarker = RequestsEndMarker::new();

/// The version of the protocol.
#[used]
#[unsafe(link_section = ".requests")]
static REVISION: BaseRevision = BaseRevision::with_revision(5);

/// Asks where all RAM is mapped.
#[used]
#[unsafe(link_section = ".requests")]
static RAM_MAPPING: HhdmRequest = HhdmRequest::new();

/// Asks which RAM exists and what it is used for.
#[used]
#[unsafe(link_section = ".requests")]
static RAM: MemoryMapRequest = MemoryMapRequest::new();

/// Asks where in RAM the kernel is.
#[used]
#[unsafe(link_section = ".requests")]
static KERNEL: ExecutableAddressRequest = ExecutableAddressRequest::new();

/// Asks for the files that `limine.conf` lists as modules.
#[used]
#[unsafe(link_section = ".requests")]
static FILES: ModuleRequest = ModuleRequest::new();

/// Asks where the firmware's tables start.
#[used]
#[unsafe(link_section = ".requests")]
static FIRMWARE: RsdpRequest = RsdpRequest::new();

/// What a block of physical addresses is used for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// RAM that nothing uses.
    Free,
    /// RAM that the kernel or the bootloader uses, or that is broken, or something
    /// that this kernel does not know.
    Taken,
    /// Tables and RAM of the firmware, which Limine has mapped.
    Firmware,
    /// Devices.
    Device,
}

impl Use {
    /// Translates Limine's kinds.
    fn of(entry: &Entry) -> Self {
        // SAFETY: `EntryType` is one number of 64 bits. It has no name for 8.
        let kind = unsafe { core::mem::transmute::<EntryType, u64>(entry.entry_type) };
        match kind {
            0 => Self::Free,
            // Reserved, and the memory of the screen.
            1 | 7 => Self::Device,
            // ACPI's tables, its own RAM, and what else is reserved but mapped.
            2 | 3 | 8 => Self::Firmware,
            _ => Self::Taken,
        }
    }
}

/// What Limine answered.
pub struct Answers {
    /// The difference between an address in Limine's mapping of RAM and the
    /// physical address.
    pub ram_offset: u64,
    /// The physical address of the kernel's first byte.
    pub kernel_start: u64,
    /// The file of the first program.
    pub program: &'static [u8],
    /// The physical address of the firmware's root table.
    pub firmware: Option<PhysAddr>,
    /// The list of RAM.
    ram: &'static [&'static Entry],
}

impl Answers {
    /// Returns the blocks of RAM that nothing uses, as address and length.
    pub fn free_ram(&self) -> impl Iterator<Item = (u64, u64)> {
        self.blocks(|kind| kind == Use::Free)
    }

    /// Returns the blocks of addresses that never belong to a device, as address and
    /// length. They can overlap, and need not consist of whole pages.
    pub fn kept(&self) -> impl Iterator<Item = (u64, u64)> {
        self.blocks(|kind| matches!(kind, Use::Free | Use::Taken))
    }

    /// Returns the blocks with a certain use.
    fn blocks(&self, is_wanted: impl Fn(Use) -> bool) -> impl Iterator<Item = (u64, u64)> {
        self.ram
            .iter()
            .filter(move |entry| is_wanted(Use::of(entry)))
            .map(|entry| (entry.base, entry.length))
    }

    /// Returns `len` bytes of the firmware's RAM, or `None` if they do not lie in
    /// one block of it.
    pub fn firmware_bytes(&self, start: PhysAddr, len: usize) -> Option<&'static [u8]> {
        let first = start.raw();
        let end = first.checked_add(len as u64)?;
        let is_inside = self
            .blocks(|kind| kind == Use::Firmware)
            .any(|(base, length)| base <= first && end <= base.saturating_add(length));
        let bytes = (self.ram_offset + first) as *const u8;
        // SAFETY: Limine maps these blocks here for as long as its page tables are in
        // use, and nothing of `Answers` may be used after that. Nobody writes to them.
        is_inside.then(|| unsafe { core::slice::from_raw_parts(bytes, len) })
    }
}

/// Collects the answers. The error says which one is missing.
///
/// # Errors
/// If the bootloader is too old or did not give one of the answers.
pub fn read() -> Result<Answers, &'static str> {
    if !REVISION.is_supported() {
        return Err("the bootloader is too old for this kernel");
    }
    let mapping = RAM_MAPPING.get_response();
    let ram = RAM.get_response();
    let kernel = KERNEL.get_response();
    let files = FILES.get_response();
    let program = files
        .and_then(|files| files.modules().first())
        .ok_or("the bootloader did not load a first program")?;
    let size = usize::try_from(program.size()).map_err(|_| "the first program is too large")?;
    // SAFETY: Limine loaded the file to this address with this size, and nothing
    // writes to it.
    let program = unsafe { core::slice::from_raw_parts(program.addr(), size) };
    let ram_offset = mapping
        .ok_or("the bootloader did not map the RAM")?
        .offset();
    // Limine gives the address in its mapping.
    let firmware = FIRMWARE
        .get_response()
        .and_then(|root| (root.address() as u64).checked_sub(ram_offset))
        .map(PhysAddr::new);
    Ok(Answers {
        ram_offset,
        firmware,
        kernel_start: kernel
            .ok_or("the bootloader did not say where the kernel is")?
            .physical_base(),
        program,
        ram: ram.ok_or("the bootloader did not list the RAM")?.entries(),
    })
}
