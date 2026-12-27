//! From the bootloader to the first program.
//!
//! `docs/design/boot.md` explains the steps and the layout of addresses.

use core::fmt;

use abi::{BootInfo, PciArea, Screen, UntypedBlock};
use elf::{Damage, Program, Segment};
use kcore::acpi::Controllers;
use kcore::addr::{PhysAddr, ProgramAddr, SizeBits};
use kcore::boot::{Block, BootError, DeviceMemory, FreeRam, table_size};
use kcore::invariants::{Violation, check_all};
use kcore::iommu::{IommuFormat, Kept, Kind, amd, intel};
use kcore::machine::{Machine, TableFormat};
use kcore::mem::Window;
use kcore::ops::{BootObject, Core};
use kcore::slot::SlotAddr;
use kcore::text::Grid;
use kcore::thread::Priority;

use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::entry::register_format;
use crate::arch::x86_64::io_apic::{self, IoApics};
use crate::arch::x86_64::iommu::Iommus;
use crate::arch::x86_64::paging::{Access, AddressSpace, BootRam, MapError, PAGE};
use crate::arch::x86_64::protection;
use crate::arch::x86_64::vectors::VectorRegisters;
use crate::arch::x86_64::{apic, cpu, pic, stacks};
use crate::bootloader::{self, Answers, Archive, Limine, overlap};
use crate::firmware::{self, Firmware, IommuTables, Problem};
use crate::limits::{Plan, Tools};
use crate::places::Place;
use crate::text::{self, report};

/// Where the kernel's mapping of RAM starts. A physical address plus this is the
/// address at which the kernel reaches it.
pub const RAM_START: u64 = 0xffff_8000_0000_0000;

/// The end of the first program's stack.
const STACK_END: u64 = 0x7fff_4000_0000;

/// The size of that stack.
const STACK_SIZE: u64 = 64 * 1024;

/// Where a device writes to send an interrupt as a message.
const MESSAGES: u64 = 0xfee0_0000;

/// How many addresses from there on lead to interrupt controllers.
const MESSAGES_SIZE: u64 = 1024 * 1024;

/// How many bytes the registers of an interrupt controller for devices have.
const CONTROLLER_SIZE: u64 = 1024;

/// How many turns fit into a second: one takes 10 ms.
const TURNS_PER_SECOND: u64 = 100;

/// Where the first program finds the boot information.
const INFO: u64 = 0x7fff_8000_0000;

/// The size of the boot information: two Pages.
const INFO_SIZE: SizeBits = SizeBits::new(13).unwrap();

const _: () = assert!(INFO_SIZE.bytes() == BootInfo::SPACE as u64);

/// Where the first program finds the archive.
const ARCHIVE: u64 = 0x7fff_c000_0000;

// These lie in the kernel's own file, and `linker.ld` defines them. Only their
// addresses mean anything.
unsafe extern "C" {
    /// The start of the code and of the whole kernel.
    static kernel_start: u8;
    /// The start of the constants.
    static kernel_constants: u8;
    /// The start of the variables.
    static kernel_variables: u8;
    /// The end of the kernel.
    static kernel_end: u8;
}

/// Why the kernel could not start the first program.
#[derive(Debug)]
pub enum Failure {
    /// Something from the bootloader is missing.
    Bootloader(&'static str),
    /// The firmware's tables are missing or damaged.
    Firmware(Problem),
    /// The CPU lacks something the kernel needs.
    Cpu(&'static str),
    /// The RAM has a problem.
    Input(BootError),
    /// The program's file has a problem.
    Program(Damage),
    /// A page table could not be built.
    Map(MapError),
    /// The core refused something.
    Core(abi::Error),
    /// The first state of the core breaks a rule.
    Rule(Violation),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bootloader(reason) | Self::Cpu(reason) => f.write_str(reason),
            Self::Firmware(reason) => write!(f, "{reason}"),
            Self::Input(reason) => write!(f, "{reason:?}"),
            Self::Program(reason) => write!(f, "{reason:?}"),
            Self::Map(reason) => write!(f, "{reason}"),
            Self::Core(reason) => write!(f, "the core refused a boot object: {reason:?}"),
            Self::Rule(violation) => write!(f, "the first state breaks a rule: {violation:?}"),
        }
    }
}

impl From<BootError> for Failure {
    fn from(reason: BootError) -> Self {
        Self::Input(reason)
    }
}

impl From<Damage> for Failure {
    fn from(reason: Damage) -> Self {
        Self::Program(reason)
    }
}

impl From<MapError> for Failure {
    fn from(reason: MapError) -> Self {
        Self::Map(reason)
    }
}

impl From<abi::Error> for Failure {
    fn from(reason: abi::Error) -> Self {
        Self::Core(reason)
    }
}

/// What boot has found out about the computer.
struct Hardware {
    /// What the firmware's tables say.
    firmware: Firmware,
    /// The addresses that belong to devices.
    devices: DeviceMemory,
    /// The screen.
    screen: Screen,
    /// The number of the disk from which Hyle has started.
    boot_disk: [u64; 2],
}

/// RAM taken for the first program.
struct Taken {
    /// The top of the derivation tree.
    root: PhysAddr,
    /// The CapTable and its size.
    table: (PhysAddr, SizeBits),
    /// The Thread.
    thread: PhysAddr,
    /// The top page table.
    space: PhysAddr,
    /// The top page table of the kernel alone.
    kernel_table: PhysAddr,
    /// How page tables look, with the entries for the kernel.
    format: TableFormat,
    /// The two pages with the boot information.
    info: PhysAddr,
    /// The archive, if there is one.
    archive: Option<Archive>,
    /// The kernel's table with the Notifications for interrupts.
    connections: PhysAddr,
    /// The RAM for the kernel's queues of Threads that use a share.
    queues: PhysAddr,
    /// What is known about the computer.
    hardware: Hardware,
    /// The address of the first instruction.
    entry: ProgramAddr,
}

/// What the running kernel needs from boot.
pub struct Booted {
    /// All objects, with the first Thread ready to run.
    pub core: Core,
    /// That Thread. It comes from no Untyped, so nothing else is ever at this address.
    pub first_thread: PhysAddr,
    /// The boot information, which lacks only the text.
    pub info: InfoPages,
    /// A top page table without any program.
    pub kernel_table: PhysAddr,
    /// The length of a turn, in ticks of the clock.
    pub turn: u64,
    /// The time, and the timer.
    pub clock: KernelClock,
    /// The interrupt controllers for devices.
    pub io_apics: IoApics,
    /// The IOMMUs, if they limit what devices reach.
    pub iommus: Option<Iommus>,
    /// The registers for floating point and vectors.
    pub vectors: VectorRegisters,
}

/// The two pages with the boot information.
pub struct InfoPages(*mut BootInfo);

impl InfoPages {
    /// Adds the last lines of the kernel. Call this before the first program runs.
    pub fn add_text(self) {
        // SAFETY: `build_core` has filled the pages, through the kernel's own mapping. The
        // program does not run yet, so nobody else uses them.
        text::copy_to(unsafe { &mut *self.0 });
    }
}

/// Builds everything the first program needs, and turns the timer on. Interrupts
/// stay off until the program runs.
///
/// # Errors
/// If the bootloader, the CPU, the RAM or the program lacks something that the
/// kernel needs. [`Failure`] lists the cases.
pub fn prepare() -> Result<Booted, Failure> {
    let features = cpu::features();
    if !features.no_execute {
        return Err(Failure::Cpu("the CPU cannot forbid executing data"));
    }
    for (present, name) in [
        (features.smep, "SMEP"),
        (features.smap, "SMAP"),
        (features.umip, "UMIP"),
        (features.fsgsbase, "FSGSBASE"),
        (features.machine_check, "machine checks"),
    ] {
        if !present {
            report!("hyle: this CPU has no {name}, continuing without");
        }
    }
    cpu::allow_no_execute();
    let can_protect = prepare_protection();

    let mut ram = FreeRam::new();
    let mut all_blocks = [const {
        Block {
            start: PhysAddr::new(0),
            len: 0,
        }
    }; FreeRam::MAX_BLOCKS];
    let (taken, plan, count, screen, free_ram) = {
        // The answers lie in RAM that the kernel's page tables do not map. They
        // borrow `limine`, so the compiler keeps them in this block.
        //
        // SAFETY: Limine's page tables are in use since the start, and the switch
        // comes after this block, where `limine` is gone. Until then, boot writes only
        // to its own variables, to free RAM and to the screen.
        let limine = unsafe { Limine::new() };
        let answers = bootloader::read(&limine).map_err(Failure::Bootloader)?;
        // Before a mistake in the tables counts, so that the screen can show it.
        let tables = firmware::read(&answers);
        let screen = find_screen(&answers, tables.as_ref().ok());
        if let Some(grid) = screen {
            let (start, len) = grid.range();
            // Otherwise, the text must wait for the kernel's own page tables.
            if answers.is_screen(start, len) {
                let first = (answers.ram_offset + start) as *mut u8;
                // SAFETY: Limine maps such memory here for writing. That stays so until its
                // page tables go, and `hide` comes before that. `find_screen` has checked
                // that nothing else is there.
                unsafe { text::show(grid, first) };
            }
        }
        Place::Early.reached();
        let (firmware, iommus) = tables.map_err(Failure::Firmware)?;

        for (start, len) in answers.free_ram() {
            ram.add(Block {
                start: PhysAddr::new(start),
                len,
            })?;
        }
        let free_ram = answers
            .free_ram()
            .fold(0_u64, |sum, (_, len)| sum.saturating_add(len));
        // The borrow of `ram` must end before parts are taken out of it.
        let count = ram.blocks().len();
        for (copy, block) in all_blocks.iter_mut().zip(ram.blocks()) {
            copy.start = block.start;
            copy.len = block.len;
        }
        let blocks = &all_blocks[..count];

        // SAFETY: Limine maps all free RAM at this offset, and its page tables
        // stay in use until this block ends.
        let boot_ram = unsafe { BootRam::new(answers.ram_offset) };
        let kernel = map_kernel(&answers, boot_ram, &mut ram, blocks)?;
        if let Some(grid) = screen {
            let (start, len) = grid.range();
            kernel.map_screen(&mut ram, text::address_of(&grid), start, len)?;
        }
        let devices = find_devices(&answers, &firmware.controllers, iommus)?;
        map_controllers(&answers, &firmware.controllers, kernel, &mut ram)?;
        let mut tools = Tools {
            answers: &answers,
            space: kernel,
            boot_ram,
            ram: &mut ram,
        };
        let plan = Plan::new(iommus, &firmware.controllers, &features, &mut tools);
        let hardware = Hardware {
            firmware,
            devices,
            screen: answers.screen,
            boot_disk: answers.boot_disk,
        };
        let taken = load_program(&answers, hardware, boot_ram, kernel, &mut ram, blocks)?;
        (taken, plan, count, screen, free_ram)
    };
    let blocks = &all_blocks[..count];

    // This first turns off anything that keeps old mappings through the switch.
    cpu::protect(&features);
    text::hide();
    // SAFETY: the new tables map the kernel's code, variables and stacks where
    // they are now. Nothing from Limine is used after this, and `hide` has ended
    // the use of its mapping of the screen.
    unsafe { cpu::set_top_table(taken.space.raw()) };
    // Before anything is drawn, because the mapping of the screen relies on them.
    cpu::set_caching_types();
    if let Some(grid) = screen {
        // SAFETY: `map_screen` has mapped it there, and the kernel's half of the page tables
        // never changes. `find_screen` has checked that nothing else is there.
        unsafe { text::show(grid, text::address_of(&grid) as *mut u8) };
    }
    Place::Switched.reached();

    let vectors = VectorRegisters::start(&features).map_err(Failure::Cpu)?;
    report!("hyle: programs can use {vectors}");
    pic::disable();
    let speeds = apic::start().map_err(Failure::Cpu)?;
    let is_steady = cpu::is_counter_steady();
    let mut clock = KernelClock::start(speeds, is_steady).map_err(Failure::Cpu)?;
    // SAFETY: `map_controllers` has mapped the registers there, and `find_devices`
    // keeps them from programs.
    let mut io_apics =
        unsafe { IoApics::start(taken.hardware.firmware.controllers) }.map_err(Failure::Cpu)?;
    let processor = apic::number().map_err(Failure::Cpu)?;
    // SAFETY: the kernel's page tables are in use since the switch above. The RAM of the
    // plan is not free any more, so nothing has written to it.
    let limits = unsafe { plan.switch_on(processor, &mut io_apics, &mut clock) };
    let (iommus, format): (_, Option<IommuFormat>) = limits.unzip();
    let machine = Machine {
        tables: taken.format,
        device_tables: match format.map(|format| format.kind) {
            Some(Kind::Intel { .. }) => intel::TABLES,
            // Without an IOMMU, nobody reads such tables.
            Some(Kind::Amd) | None => amd::TABLES,
        },
        iommu: format,
        registers: register_format(),
        vectors: vectors.format(),
        ticks_per_second: clock.ticks_per_second(),
        turn: clock.ticks_per_second() / TURNS_PER_SECOND,
        message_address: MESSAGES | u64::from(processor) << 12,
        first_vector: apic::FIRST_DEVICE,
        can_protect,
    };
    Place::Panic.reached();
    let wiring = io_apics.wiring();
    let (core, info) = build_core(&taken, &mut ram, blocks, machine, wiring, speeds.counter)?;
    // This takes longer with more RAM.
    report!("hyle: checking {} MiB of RAM", free_ram >> 20);
    check_all(&core).map_err(Failure::Rule)?;
    Ok(Booted {
        core,
        first_thread: taken.thread,
        info,
        io_apics,
        iommus,
        vectors,
        kernel_table: taken.kernel_table,
        turn: machine.turn,
        clock,
    })
}

/// Lets the CPU guess as little as possible for the kernel, and finds out whether others can be
/// protected from untrusted programs. Writes a line about it.
fn prepare_protection() -> bool {
    let facts = cpu::facts();
    cpu::limit_guesses(facts.settings());
    match facts.protection() {
        Ok(protection) => {
            protection::prepare(protection);
            let buffers = if protection.clears_buffers {
                "are cleared"
            } else {
                "need no clearing"
            };
            report!("hyle: untrusted programs are kept apart, and buffers {buffers}");
            true
        }
        Err(reason) => {
            report!("hyle: no protection from untrusted programs: {reason}");
            false
        }
    }
}

/// Checks whether the kernel can write on the screen, and writes a line if not.
///
/// `tables` is `None` if the tables of the firmware are damaged. Then the kernel does not know
/// where the interrupt controllers and the IOMMUs are, and only draws why it stops.
fn find_screen(
    answers: &Answers<'_>,
    tables: Option<&(Firmware, IommuTables<'_>)>,
) -> Option<Grid> {
    let grid = Grid::new(&answers.screen, cpu::end_of_addresses()).and_then(|grid| {
        let (start, len) = grid.range();
        // The kernel maps whole pages, so nothing else may be in the first and the last one.
        let before = start % PAGE;
        let (start, len) = (start - before, (before + len).next_multiple_of(PAGE));
        if answers.is_ram(start, len) {
            return Err("it lies in RAM or in the tables of the firmware");
        }
        let is_kept = |block| overlap(block, (start, len));
        if is_kept((MESSAGES, MESSAGES_SIZE)) {
            return Err("it lies where devices send their messages");
        }
        if let Some((firmware, iommus)) = tables {
            let controllers = &firmware.controllers;
            let mut addresses =
                (0..Controllers::MAX).filter_map(|index| controllers.address(index));
            if addresses.any(|address| is_kept((address.raw(), CONTROLLER_SIZE))) {
                return Err("it lies in the registers of an interrupt controller");
            }
            let mut registers = [iommus.amd, iommus.intel]
                .into_iter()
                .flatten()
                .flat_map(Kept::registers);
            if registers.any(|block| is_kept((block.start.raw(), block.len))) {
                return Err("it lies in the registers of an IOMMU");
            }
        }
        Ok(grid)
    });
    match grid {
        Ok(grid) => Some(grid),
        Err(reason) => {
            report!("hyle: no text on the screen: {reason}");
            None
        }
    }
}

/// Finds the addresses that belong to devices, and that programs may use. The registers
/// of IOMMUs do not count, whether or not the kernel uses the IOMMUs: with them, a program
/// could let its devices reach everything.
///
/// # Errors
/// If they lie in too many separate places.
fn find_devices(
    answers: &Answers<'_>,
    controllers: &Controllers,
    iommus: IommuTables<'_>,
) -> Result<DeviceMemory, Failure> {
    let mut devices = DeviceMemory::new(cpu::end_of_addresses());
    for (start, len) in answers.kept() {
        devices.keep(start, len)?;
    }
    devices.keep(MESSAGES, MESSAGES_SIZE)?;
    let mut index = 0;
    while let Some(registers) = controllers.address(index) {
        devices.keep(registers.raw(), 1)?;
        index += 1;
    }
    for table in [iommus.amd, iommus.intel].into_iter().flatten() {
        for block in Kept::new(table) {
            devices.keep(block.start.raw(), block.len)?;
        }
    }
    Ok(devices)
}

/// Maps the registers of the interrupt controllers for devices.
///
/// # Errors
/// If there is no RAM left for a table, or a controller lies in RAM.
fn map_controllers(
    answers: &Answers<'_>,
    controllers: &Controllers,
    space: AddressSpace,
    ram: &mut FreeRam,
) -> Result<(), Failure> {
    let mut index = 0;
    while let Some(registers) = controllers.address(index) {
        let page = registers.raw() & !(PAGE - 1);
        if answers.kept().any(|block| overlap(block, (page, PAGE))) {
            let reason = Problem::Missing("the firmware puts an interrupt controller into RAM");
            return Err(Failure::Firmware(reason));
        }
        let address = io_apic::REGISTERS + index as u64 * PAGE;
        space.map_device(ram, address, PhysAddr::new(page))?;
        index += 1;
    }
    Ok(())
}

/// Builds an address space with the kernel and all RAM, but no program.
///
/// # Errors
/// If there is no RAM left for a table.
fn map_kernel(
    answers: &Answers<'_>,
    boot_ram: BootRam,
    ram: &mut FreeRam,
    blocks: &[Block],
) -> Result<AddressSpace, Failure> {
    let space = AddressSpace::new(boot_ram, ram)?;
    for block in blocks {
        space.map_ram(ram, RAM_START + block.start.raw(), block.start, block.len)?;
    }
    let first = &raw const kernel_start as u64;
    let constants = &raw const kernel_constants as u64;
    let variables = &raw const kernel_variables as u64;
    let end = &raw const kernel_end as u64;
    for (start, end, access) in [
        (first, constants, Access::Execute),
        (constants, variables, Access::Read),
        (variables, end, Access::Write),
    ] {
        let mut address = start;
        while address < end {
            if !stacks::is_guard(address) {
                let page = PhysAddr::new(answers.kernel_start + (address - first));
                space.map_kernel(ram, address, page, access)?;
            }
            address += PAGE;
        }
    }
    Ok(space)
}

/// Takes RAM for the first program and copies it there. Maps the archive where it is.
///
/// # Errors
/// If the program's file is not valid, or there is not enough RAM for it.
fn load_program(
    answers: &Answers<'_>,
    hardware: Hardware,
    boot_ram: BootRam,
    kernel: AddressSpace,
    ram: &mut FreeRam,
    blocks: &[Block],
) -> Result<Taken, Failure> {
    let total = blocks.iter().map(|block| block.len).sum();
    let size = table_size(total);
    // The largest object first, because it is the hardest to find room for.
    let table = ram.take(size)?;
    let space = kernel.with_same_kernel(ram)?;

    let program = Program::new(answers.program)?;
    let mut index = 0;
    while let Some(segment) = program.segment(index) {
        load_segment(&segment, boot_ram, space, ram)?;
        index += 1;
    }
    for page in 0..STACK_SIZE / PAGE {
        let address = ProgramAddr::new(STACK_END - STACK_SIZE + page * PAGE)?;
        let page = boot_ram.take_page(ram)?;
        space.map_program(ram, address, page, Access::Write)?;
    }
    // One piece, because the kernel writes both pages at once.
    let info = boot_ram.take(ram, INFO_SIZE)?;
    map_for_reading(space, ram, INFO, info, INFO_SIZE.bytes())?;
    if let Some(archive) = answers.archive {
        map_for_reading(space, ram, ARCHIVE, archive.start, archive.size)?;
    }

    Ok(Taken {
        root: ram.take(SizeBits::PAGE)?,
        table: (table, size),
        thread: ram.take(SizeBits::THREAD)?,
        space: space.top(),
        kernel_table: kernel.top(),
        format: kernel.format().map_err(Failure::Cpu)?,
        info,
        archive: answers.archive,
        connections: ram.take(SizeBits::CONNECTIONS)?,
        queues: ram.take(Core::SHARES_RAM)?,
        hardware,
        entry: ProgramAddr::new(program.entry())?,
    })
}

/// Maps the pages with `len` bytes of RAM from `start` on for the first program, which
/// can only read them.
///
/// # Errors
/// If there is not enough RAM for the tables, or an address is in use.
fn map_for_reading(
    space: AddressSpace,
    ram: &mut FreeRam,
    address: u64,
    start: PhysAddr,
    len: u64,
) -> Result<(), Failure> {
    for page in 0..len.div_ceil(PAGE) {
        let address = ProgramAddr::new(address + page * PAGE)?;
        let page = PhysAddr::new(start.raw() + page * PAGE);
        space.map_program(ram, address, page, Access::Read)?;
    }
    Ok(())
}

/// Copies one segment of the program into new Pages and maps them.
///
/// # Errors
/// If there is not enough RAM, or two segments share a page.
fn load_segment(
    segment: &Segment<'_>,
    boot_ram: BootRam,
    space: AddressSpace,
    ram: &mut FreeRam,
) -> Result<(), Failure> {
    let access = if segment.executable {
        Access::Execute
    } else if segment.writable {
        Access::Write
    } else {
        Access::Read
    };
    // The rest of the last page, and pages without bytes in the file, stay zero.
    let mut chunks = segment.bytes.chunks(PAGE as usize);
    let mut done = 0;
    while done < segment.size {
        let page = boot_ram.take_page(ram)?;
        if let Some(bytes) = chunks.next() {
            // SAFETY: the page was taken above, so nothing else uses it, and a
            // chunk is at most as long as a page.
            unsafe {
                boot_ram
                    .at(page)
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            };
        }
        let address = ProgramAddr::new(segment.address + done)?;
        space.map_program(ram, address, page, access)?;
        done += PAGE;
    }
    Ok(())
}

/// Returns the window onto all blocks of RAM.
///
/// # Errors
/// If there is no block, or the blocks overlap.
fn window(blocks: &[Block]) -> Result<Window, Failure> {
    let (first, others) = blocks.split_first().ok_or(BootError::NotEnoughRam)?;
    let at = |block: &Block| (RAM_START + block.start.raw()) as *mut u8;
    // SAFETY: `map_kernel` mapped all blocks here for reading and writing, for
    // good. RAM always holds some value. Boot takes the
    // RAM for its own use out of `FreeRam`, so no Untyped covers it. Of the
    // core's objects, the CPU itself writes only to entries of page tables, and
    // sets only the bits that `TableFormat` lists.
    let mut window = unsafe { Window::new(at(first), first.start, first.len) };
    for block in others {
        // SAFETY: as above.
        let added = unsafe { window.add(at(block), block.start, block.len) };
        if !added {
            return Err(Failure::Bootloader("the blocks of RAM overlap"));
        }
    }
    Ok(window)
}

/// Makes the first capabilities, and tells the program about them.
///
/// # Errors
/// If the core refuses an object.
fn build_core(
    taken: &Taken,
    ram: &mut FreeRam,
    blocks: &[Block],
    machine: Machine,
    wiring: &Controllers,
    clock_rate: u64,
) -> Result<(Core, InfoPages), Failure> {
    let mut core = Core::new(window(blocks)?, taken.root, machine);
    let (table, size) = taken.table;
    let table = core.boot_table(table, size);
    let slot = |core: &Core, index: u32| core.slot(table, u64::from(index));

    let thread = slot(&core, BootInfo::THREAD)?;
    core.boot_object(thread, BootObject::Thread, taken.thread);
    let space = slot(&core, BootInfo::ADDRESS_SPACE)?;
    core.boot_object(space, BootObject::AddressSpace, taken.space);
    for (index, source) in [(1, table), (2, space)] {
        core.attach(thread, index, source)?;
    }
    core.set_registers(thread, taken.entry, STACK_END, INFO)?;
    core.boot_start(thread, Priority::HIGHEST)?;

    core.boot_interrupts(taken.connections, wiring.sources());
    let interrupts = slot(&core, BootInfo::INTERRUPTS)?;
    let ports = slot(&core, BootInfo::PORTS)?;
    let devices = slot(&core, BootInfo::DEVICES)?;
    core.boot_ranges(interrupts, ports, devices);
    core.boot_shares(slot(&core, BootInfo::SHARES)?, taken.queues);

    let archive = taken.archive.map_or((0, 0), |file| (ARCHIVE, file.size));
    let pci = taken.hardware.firmware.pci.map(|area| PciArea {
        address: area.address.raw(),
        first_bus: u64::from(area.first_bus),
        bus_count: u64::from(area.bus_count),
    });
    let mut info = BootInfo {
        magic: BootInfo::MAGIC,
        slots: size.bytes() / SlotAddr::SIZE - 1,
        untyped_count: 0,
        device_count: 0,
        firmware: taken.hardware.firmware.root.raw(),
        archive: archive.0,
        archive_size: archive.1,
        clock_rate,
        clock_is_steady: u64::from(cpu::is_counter_steady()),
        iommu: match machine.iommu.map(|iommu| iommu.kind) {
            None => 0,
            Some(Kind::Amd) => 1,
            Some(Kind::Intel { .. }) => 2,
        },
        protection: u64::from(machine.can_protect),
        pci: pci.unwrap_or_default(),
        screen: taken.hardware.screen,
        power_off: taken.hardware.firmware.power_off.unwrap_or_default(),
        boot_disk: taken.hardware.boot_disk,
        text_size: 0,
        untyped: [UntypedBlock::default(); BootInfo::MAX_UNTYPED],
        devices: [UntypedBlock::default(); BootInfo::MAX_DEVICES],
        text: [0; BootInfo::TEXT],
    };
    for (index, block) in (BootInfo::FIRST_UNTYPED..).zip(&mut info.untyped) {
        let target = slot(&core, index);
        let Ok(target) = target else { break };
        let Some((start, size)) = ram.next_untyped() else {
            break;
        };
        core.boot_untyped(target, start, size, false);
        block.start = start.raw();
        block.size = u64::from(size.bits());
        info.untyped_count += 1;
    }
    let first = BootInfo::FIRST_UNTYPED + info.untyped_count as u32;
    for (index, block) in info.devices.iter_mut().enumerate() {
        let Some((start, size)) = taken.hardware.devices.piece(index, BootInfo::MAX_DEVICES) else {
            break;
        };
        let target = slot(&core, first + index as u32)?;
        core.boot_untyped(target, start, size, true);
        block.start = start.raw();
        block.size = u64::from(size.bits());
        info.device_count += 1;
    }
    let count = taken.hardware.devices.count();
    if count > BootInfo::MAX_DEVICES {
        let most = BootInfo::MAX_DEVICES;
        report!("hyle: device memory has {count} pieces, and the smallest above {most} are lost");
    }
    let page = (RAM_START + taken.info.raw()) as *mut BootInfo;
    // SAFETY: these two pages were taken in one piece for the boot information, are
    // mapped here, and are large enough and aligned. The program does not run yet.
    unsafe { page.write(info) };
    Ok((core, InfoPages(page)))
}
