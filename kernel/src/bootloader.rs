//! What the kernel asks Limine, the bootloader, for.
//!
//! Limine finds the requests below in the file of the kernel and fills in the
//! answers before the kernel starts. The answers lie in RAM that is only mapped
//! in Limine's own page tables, so they must be used before the kernel switches
//! to its own.

use limine::BaseRevision;
use limine::memory_map::{Entry, EntryType};
use limine::request::{
    ExecutableAddressRequest, HhdmRequest, MemoryMapRequest, ModuleRequest, RequestsEndMarker,
    RequestsStartMarker,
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
static REVISION: BaseRevision = BaseRevision::with_revision(3);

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

/// What Limine answered.
pub struct Answers {
    /// The difference between an address in Limine's mapping of RAM and the
    /// physical address.
    pub ram_offset: u64,
    /// The physical address of the kernel's first byte.
    pub kernel_start: u64,
    /// The file of the first program.
    pub program: &'static [u8],
    /// The list of RAM.
    ram: &'static [&'static Entry],
}

impl Answers {
    /// Returns the blocks of RAM that nothing uses, as address and length.
    pub fn free_ram(&self) -> impl Iterator<Item = (u64, u64)> {
        self.ram
            .iter()
            .filter(|entry| entry.entry_type == EntryType::USABLE)
            .map(|entry| (entry.base, entry.length))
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
    Ok(Answers {
        ram_offset: mapping
            .ok_or("the bootloader did not map the RAM")?
            .offset(),
        kernel_start: kernel
            .ok_or("the bootloader did not say where the kernel is")?
            .physical_base(),
        program,
        ram: ram.ok_or("the bootloader did not list the RAM")?.entries(),
    })
}
