//! What the kernel asks Limine, the bootloader, for.
//!
//! Limine finds the requests below in the file of the kernel and fills in the
//! answers before the kernel starts. The answers lie in RAM that is only mapped
//! in Limine's own page tables, so they must be used before the kernel switches
//! to its own. The lifetime of [`Answers`] makes the compiler check that.

use abi::Screen;
use kcore::addr::{PhysAddr, SizeBits};
use limine::BaseRevision;
use limine::file::{File, Uuid};
use limine::framebuffer::{Framebuffer, MemoryModel};
use limine::memory_map::{Entry, EntryType};
use limine::request::{
    ExecutableAddressRequest, ExecutableFileRequest, FramebufferRequest, HhdmRequest,
    MemoryMapRequest, ModuleRequest, RequestsEndMarker, RequestsStartMarker, RsdpRequest,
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

/// Asks for the file of the kernel, which says from which disk it is.
#[used]
#[unsafe(link_section = ".requests")]
static KERNEL_FILE: ExecutableFileRequest = ExecutableFileRequest::new();

/// Asks for the files that `limine.conf` lists as modules.
#[used]
#[unsafe(link_section = ".requests")]
static FILES: ModuleRequest = ModuleRequest::new();

/// Asks where the firmware's tables start.
#[used]
#[unsafe(link_section = ".requests")]
static FIRMWARE: RsdpRequest = RsdpRequest::new();

/// Asks for screens.
#[used]
#[unsafe(link_section = ".requests")]
static SCREENS: FramebufferRequest = FramebufferRequest::new();

/// Asks for the kernel's command line. Only tests write one.
#[cfg(feature = "testing")]
#[used]
#[unsafe(link_section = ".requests")]
static COMMAND_LINE: limine::request::ExecutableCmdlineRequest =
    limine::request::ExecutableCmdlineRequest::new();

/// The largest archive, 512 MiB. The layout in `docs/design/boot.md` has no room for
/// more.
const MOST_ARCHIVE: u64 = 512 * 1024 * 1024;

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
    /// The memory of a screen, which Limine has mapped.
    Screen,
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
            // Reserved.
            1 => Self::Device,
            7 => Self::Screen,
            // ACPI's tables, its own RAM, and what else is reserved but mapped.
            2 | 3 | 8 => Self::Firmware,
            _ => Self::Taken,
        }
    }
}

/// Stands for the page tables of Limine. What Limine has left can be read only while
/// this value exists.
pub struct Limine {
    /// Keeps other modules from making one without [`Limine::new`].
    _private: (),
}

impl Limine {
    /// Says that Limine's page tables are in use.
    ///
    /// # Safety
    /// They must stay in use until the value is gone, and nothing may write to the RAM
    /// that Limine does not call free.
    pub const unsafe fn new() -> Self {
        Self { _private: () }
    }
}

/// The archive with other programs, where Limine has put it.
#[derive(Clone, Copy)]
pub struct Archive {
    /// The physical address of its first byte, a multiple of 4,096.
    pub start: PhysAddr,
    /// Its size in bytes, at least 1 and at most 512 MiB.
    pub size: u64,
}

/// What Limine answered. It can be used for as long as the [`Limine`] that it was read
/// from exists.
pub struct Answers<'a> {
    /// The difference between an address in Limine's mapping of RAM and the
    /// physical address.
    pub ram_offset: u64,
    /// The physical address of the kernel's first byte.
    pub kernel_start: u64,
    /// The file of the first program.
    pub program: &'a [u8],
    /// The archive, if there is one.
    pub archive: Option<Archive>,
    /// The first screen. All fields are 0 if there is none that the kernel can
    /// describe.
    pub screen: Screen,
    /// The number of the disk from which Hyle has started, or 0 if nobody knows it.
    pub boot_disk: [u64; 2],
    /// The physical address of the firmware's root table.
    pub firmware: Option<PhysAddr>,
    /// The list of RAM.
    ram: &'a [&'a Entry],
}

impl<'a> Answers<'a> {
    /// Returns the blocks of RAM that nothing uses, as address and length.
    pub fn free_ram(&self) -> impl Iterator<Item = (u64, u64)> {
        self.blocks(|kind| kind == Use::Free)
    }

    /// Returns the blocks of addresses that never belong to a device, as address and
    /// length. They can overlap, and need not consist of whole pages.
    ///
    /// Limine lists the RAM of the archive as `Taken`, but does not promise that the
    /// list is exact there. So the archive is named once more.
    pub fn kept(&self) -> impl Iterator<Item = (u64, u64)> {
        let archive = self.archive.map(|file| (file.start.raw(), file.size));
        self.blocks(|kind| matches!(kind, Use::Free | Use::Taken))
            .chain(archive)
    }

    /// Reports whether any of these addresses are RAM or belong to the firmware.
    pub fn is_ram(&self, start: u64, len: u64) -> bool {
        self.kept()
            .chain(self.blocks(|kind| kind == Use::Firmware))
            .any(|block| overlap(block, (start, len)))
    }

    /// Reports whether Limine has mapped these addresses as the memory of a screen.
    pub fn is_screen(&self, start: u64, len: u64) -> bool {
        self.blocks(|kind| kind == Use::Screen)
            .any(|(base, length)| {
                base <= start && start.saturating_add(len) <= base.saturating_add(length)
            })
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
    pub fn firmware_bytes(&self, start: PhysAddr, len: usize) -> Option<&'a [u8]> {
        let first = start.raw();
        let end = first.checked_add(len as u64)?;
        let is_inside = self
            .blocks(|kind| kind == Use::Firmware)
            .any(|(base, length)| base <= first && end <= base.saturating_add(length));
        // SAFETY: Limine maps these blocks here for as long as its page tables are in
        // use. That is at least as long as `'a`, because `read` borrows a `Limine` for
        // it. Nobody writes to them.
        is_inside.then(|| unsafe {
            core::slice::from_raw_parts((self.ram_offset + first) as *const u8, len)
        })
    }
}

/// Reports whether two blocks, each with its address and length, have an address in common.
pub const fn overlap((first, first_len): (u64, u64), (second, second_len): (u64, u64)) -> bool {
    first < second.saturating_add(second_len) && second < first.saturating_add(first_len)
}

/// Collects the answers. The error says which one is missing.
///
/// # Errors
/// If the bootloader is too old or did not give one of the answers, or if the archive
/// cannot be used where it is.
pub fn read(_limine: &Limine) -> Result<Answers<'_>, &'static str> {
    if !REVISION.is_supported() {
        return Err("the bootloader is too old for this kernel");
    }
    #[cfg(feature = "testing")]
    if let Some(answer) = COMMAND_LINE.get_response() {
        crate::places::choose(answer.cmdline().to_bytes())?;
    }
    let mapping = RAM_MAPPING.get_response();
    let ram = RAM.get_response();
    let kernel = KERNEL.get_response();
    let files = FILES.get_response();
    let files = files.map_or(&[][..], |files| files.modules());
    let kernel_file = KERNEL_FILE.get_response().map(|answer| answer.file());
    let boot_disk = boot_disk(kernel_file.into_iter().chain(files.iter().copied()));
    let mut files = files.iter();
    let program = files
        .next()
        .ok_or("the bootloader did not load a first program")?;
    let size = usize::try_from(program.size()).map_err(|_| "the first program is too large")?;
    // SAFETY: Limine loaded the file to this address with this size, and nothing
    // writes to it. Its page tables map it for as long as the borrow of `_limine`
    // lasts, and the result has the same lifetime.
    let program = unsafe { core::slice::from_raw_parts(program.addr(), size) };
    let ram_offset = mapping
        .ok_or("the bootloader did not map the RAM")?
        .offset();
    // Limine gives the address in its mapping.
    let firmware = FIRMWARE
        .get_response()
        .and_then(|root| (root.address() as u64).checked_sub(ram_offset))
        .map(PhysAddr::new);
    let ram = ram.ok_or("the bootloader did not list the RAM")?.entries();
    let archive = files.next().map(|file| archive(file, ram_offset, ram));
    let screen = SCREENS
        .get_response()
        .and_then(|screens| screens.framebuffers().next())
        .and_then(|screen| describe(&screen, ram_offset));
    Ok(Answers {
        ram_offset,
        firmware,
        boot_disk,
        archive: archive.transpose()?.flatten(),
        screen: screen.unwrap_or_default(),
        kernel_start: kernel
            .ok_or("the bootloader did not say where the kernel is")?
            .physical_base(),
        program,
        ram,
    })
}

/// Returns the number of the disk from which these files come: its 16 bytes as they are in its
/// GPT, with the first one lowest. Returns 0 if no file names one, or if two files come from
/// different disks. Then nobody can say which one is meant.
fn boot_disk<'a>(files: impl Iterator<Item = &'a File>) -> [u64; 2] {
    let mut found = None;
    for number in files.filter_map(File::gpt_disk_id) {
        if found.is_some_and(|other| other != number) {
            return [0; 2];
        }
        found = Some(number);
    }
    // Limine copies the 16 bytes as they are. Its type has numbers in place of the first 8, of
    // which the first byte is the lowest one.
    found.map_or([0; 2], |Uuid { a, b, c, d }| {
        let first = u64::from(a) | u64::from(b) << 32 | u64::from(c) << 48;
        [first, u64::from_le_bytes(d)]
    })
}

/// Checks that the kernel can map this file as the archive where it is. Returns `None`
/// for a file without bytes.
///
/// # Errors
/// If it is too large, or does not lie in whole Pages of its own.
fn archive(file: &File, ram_offset: u64, ram: &[&Entry]) -> Result<Option<Archive>, &'static str> {
    let size = file.size();
    if size == 0 {
        return Ok(None);
    }
    if size > MOST_ARCHIVE {
        return Err("the archive has more than 512 MiB");
    }
    // Limine gives the address in its mapping.
    let start = (file.addr() as u64)
        .checked_sub(ram_offset)
        .map(PhysAddr::new)
        .filter(|start| start.is_aligned(SizeBits::PAGE))
        .ok_or("the archive does not start at a multiple of 4,096")?;
    // The first program can read the whole last Page.
    let end = start
        .checked_add(size)
        .and_then(|end| end.align_up(SizeBits::PAGE))
        .ok_or("the archive has an impossible address")?;
    let is_free = ram.iter().any(|entry| {
        let entry_end = entry.base.saturating_add(entry.length);
        Use::of(entry) == Use::Free && entry.base < end.raw() && start.raw() < entry_end
    });
    if is_free {
        return Err("the bootloader calls the RAM of the archive free");
    }
    Ok(Some(Archive { start, size }))
}

/// Describes a screen for the first program. Returns `None` if its pixels are not made
/// up of red, green and blue.
fn describe(screen: &Framebuffer<'_>, ram_offset: u64) -> Option<Screen> {
    if screen.memory_model() != MemoryModel::RGB {
        return None;
    }
    Some(Screen {
        // Limine gives the address in its mapping.
        address: (screen.addr() as u64).checked_sub(ram_offset)?,
        width: screen.width(),
        height: screen.height(),
        row_size: screen.pitch(),
        bits_per_pixel: screen.bpp().into(),
        red_shift: screen.red_mask_shift().into(),
        red_size: screen.red_mask_size().into(),
        green_shift: screen.green_mask_shift().into(),
        green_size: screen.green_mask_size().into(),
        blue_shift: screen.blue_mask_shift().into(),
        blue_size: screen.blue_mask_size().into(),
    })
}
