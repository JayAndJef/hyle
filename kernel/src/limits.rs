//! Finds out at boot whether the IOMMUs can limit what devices reach, and prepares them.
//!
//! This happens in two parts. As long as the bootloader's page tables are in use, [`Plan`]
//! reads the firmware's table and takes and fills the RAM. After the clock has started,
//! [`Plan::switch_on`] does the rest. `docs/design/iommu.md` lists all steps.

use kcore::acpi::Controllers;
use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::{Block, BootError, FreeRam};
use kcore::iommu::areas::{AreaSets, FirstEntries, MAX_SETS};
use kcore::iommu::ivrs::Description;
use kcore::iommu::{
    CONNECTIONS, IommuFormat, MAX_PIECES, MAX_REFUSED, MAX_UNITS, PLACES, Unusable, amd,
};

use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::cpu::Features;
use crate::arch::x86_64::iommu::{
    Failure, Iommus, OWN_RAM, Part, REGISTER_PAGES, REGISTERS_SIZE, Registers, SharedRam,
};
use crate::arch::x86_64::paging::{AddressSpace, BootRam, PAGE};
use crate::arch::x86_64::serial::report;
use crate::bootloader::Answers;
use crate::firmware::IommuTables;

/// The size of the table of devices.
const DEVICE_TABLE: SizeBits = SizeBits::new(21).unwrap();

const _: () = assert!(DEVICE_TABLE.bytes() == amd::DEVICE_TABLE_SIZE);
const _: () = assert!(DEVICE_TABLE.bytes() == PLACES as u64 * 32);

/// The size of all tables of messages.
const MESSAGE_TABLES: SizeBits = SizeBits::new(14).unwrap();

const _: () = assert!(MESSAGE_TABLES.bytes() == CONNECTIONS as u64 * amd::MESSAGE_TABLE_SIZE);

// The kernel takes one piece of RAM for each of these.
const _: () = assert!(3 + MAX_UNITS + MAX_SETS <= MAX_PIECES);

/// What boot uses while the bootloader's page tables are in use.
pub struct Tools<'a, 'b> {
    /// What the bootloader has answered.
    pub answers: &'a Answers<'b>,
    /// The kernel's address space.
    pub space: AddressSpace,
    /// The way to the RAM.
    pub boot_ram: BootRam,
    /// The free RAM.
    pub ram: &'a mut FreeRam,
}

/// What the kernel wants to do with the IOMMUs.
pub struct Plan {
    /// The registers of each IOMMU that the firmware names, as far as they are mapped.
    registers: [Option<Registers>; MAX_UNITS],
    /// What is ready to be switched on, or why the kernel does not use the IOMMUs.
    ready: Result<Ready, Failure>,
}

/// IOMMUs with all that they need.
struct Ready {
    /// What the firmware says about them.
    description: Description,
    /// The IOMMUs.
    parts: [Option<Part>; MAX_UNITS],
    /// The RAM that they share.
    shared: SharedRam,
    /// What the core must know.
    format: IommuFormat,
}

impl Plan {
    /// Reads the firmware's table, maps the registers of the IOMMUs, and takes and fills the
    /// RAM for them. The IOMMUs themselves stay as they are.
    ///
    /// Whatever goes wrong here is no reason not to boot.
    pub fn new(
        tables: IommuTables<'_>,
        controllers: &Controllers,
        features: &Features,
        tools: &mut Tools<'_, '_>,
    ) -> Self {
        let mut registers = [None; MAX_UNITS];
        let ready = read(tables).and_then(|description| {
            // First of all, so that `switch_on` can switch the IOMMUs off after any failure.
            map_registers(&description, &mut registers, tools)?;
            if tables.has_other_groups {
                return Err(Unusable::SeveralGroups.into());
            }
            if !features.cmpxchg16b {
                return Err(Failure::Other("the CPU cannot write 16 bytes at once"));
            }
            description.check_controllers(controllers)?;
            fill(description, &registers, tools)
        });
        Self { registers, ready }
    }

    /// Switches the IOMMUs on, and writes a line about it. From then on, no device reaches
    /// more than the areas that the firmware needs.
    ///
    /// Returns `None` if the kernel does not use the IOMMUs. Then they are off.
    ///
    /// # Safety
    /// The kernel's own page tables must be in use, and nobody may have changed the RAM
    /// since [`Plan::new`].
    pub unsafe fn switch_on(
        self,
        processor: u8,
        clock: &mut KernelClock,
    ) -> Option<(Iommus, IommuFormat)> {
        let reason = match self.ready {
            Ok(ready) => {
                // SAFETY: `fill` has taken the RAM out of the free RAM, all of which the
                // kernel maps there, and has filled it. The registers are mapped by now.
                let iommus = unsafe { Iommus::start(&ready.parts, ready.shared, processor, clock) };
                match iommus {
                    Ok(iommus) => {
                        for area in ready.description.areas.iter().flatten() {
                            report!("locOS: the firmware needs {area}");
                        }
                        match iommus.count() {
                            1 => report!("locOS: 1 IOMMU of AMD limits devices"),
                            count => report!("locOS: {count} IOMMUs of AMD limit devices"),
                        }
                        return Some((iommus, ready.format));
                    }
                    Err(reason) => reason,
                }
            }
            Err(reason) => reason,
        };
        // The firmware can have left one on, or the kernel has switched on only some.
        for registers in self.registers.iter().flatten() {
            if let Err(reason) = registers.stop(clock) {
                report!("locOS: an IOMMU stays on: {reason}");
            }
        }
        report!("locOS: devices are not limited: {reason}");
        None
    }
}

/// Reads the table about the IOMMUs of AMD.
///
/// # Errors
/// If there is none, or the kernel cannot use what it describes.
fn read(tables: IommuTables<'_>) -> Result<Description, Failure> {
    match tables {
        IommuTables {
            amd: Some(ivrs), ..
        } => Ok(Description::read(ivrs)?),
        IommuTables { intel: Some(_), .. } => Err(Failure::Other(
            "the kernel cannot use the IOMMUs of Intel yet",
        )),
        _ => Err(Failure::Other("the firmware describes no IOMMU")),
    }
}

/// Maps the registers of all IOMMUs for the kernel.
///
/// # Errors
/// If they lie in RAM, or there is no RAM left for a table.
fn map_registers(
    description: &Description,
    registers: &mut [Option<Registers>; MAX_UNITS],
    tools: &mut Tools<'_, '_>,
) -> Result<(), Failure> {
    let units = description.units.iter().flatten();
    for (index, (unit, mapped)) in units.zip(registers).enumerate() {
        let start = unit.registers.raw();
        if tools
            .is_kept(|base, len| base < start + REGISTERS_SIZE && start < base.saturating_add(len))
        {
            return Err(Failure::Other("the firmware puts an IOMMU into RAM"));
        }
        for page in REGISTER_PAGES {
            let address = Registers::address(index) + page;
            let page = PhysAddr::new(start + page);
            tools.space.map_device(tools.ram, address, page)?;
        }
        // SAFETY: only `Plan::switch_on` hands this out, when the kernel's page tables are
        // in use. `find_devices` keeps the registers from programs.
        *mapped = Some(unsafe { Registers::new(index) });
    }
    Ok(())
}

/// Takes all RAM that the IOMMUs need, and fills the tables in it.
///
/// # Errors
/// If the devices have areas in too many combinations, or there is not enough RAM.
fn fill(
    mut description: Description,
    registers: &[Option<Registers>; MAX_UNITS],
    tools: &mut Tools<'_, '_>,
) -> Result<Ready, Failure> {
    for place in &mut description.areas {
        if let Some(area) = place
            && tools.is_kept(|start, len| area.overlaps(start, len))
        {
            report!("locOS: the firmware needs {area}, but this RAM is in use");
            *place = None;
        }
    }
    let sets = AreaSets::new(&description.areas)?;

    // The core looks after this one itself, so it is not in the list.
    let table = tools.ram.take(SizeBits::CONNECTED_DEVICES)?;
    let mut pieces = [None; MAX_PIECES];
    let mut free = pieces.iter_mut();
    let mut take = |tools: &mut Tools<'_, '_>, size: SizeBits| {
        let start = tools.boot_ram.take(tools.ram, size)?;
        let place = free.next().ok_or(BootError::NotEnoughRam)?;
        let len = size.bytes();
        *place = Some(Block { start, len });
        Ok::<_, BootError>(start)
    };
    let devices = take(tools, DEVICE_TABLE)?;
    let messages = take(tools, MESSAGE_TABLES)?;
    let empty = take(tools, SizeBits::PAGE)?;
    let mut parts = [None; MAX_UNITS];
    let units = description.units.iter().zip(registers);
    for (part, unit) in parts.iter_mut().zip(units) {
        if let (Some(unit), Some(registers)) = unit {
            *part = Some(Part {
                registers: *registers,
                flags: unit.flags,
                ram: take(tools, OWN_RAM)?,
            });
        }
    }
    let mut tops = [empty; MAX_SETS];
    for (set, top) in (0..sets.count()).zip(&mut tops) {
        let tables = sets.tables(set);
        *top = take(tools, tables.size())?;
        for table in 0..tables.count() {
            for index in 0..512 {
                let entry = table as u64 * PAGE + u64::from(index) * 8;
                // SAFETY: the piece has room for all tables of the set.
                unsafe { tools.write(*top, entry, tables.entry(table, index, *top)) };
            }
        }
    }
    let entries = FirstEntries {
        sets: &sets,
        tops: &tops,
        description: &description,
        empty,
    };
    for place in 0..=u16::MAX {
        for (word, value) in (0..).zip(entries.of(place)) {
            // SAFETY: the table has 32 bytes for each place.
            unsafe { tools.write(devices, u64::from(place) * 32 + word * 8, value) };
        }
    }

    let units = description.units.iter().flatten().map(|unit| unit.place);
    let controllers = description.controllers.iter().flatten();
    let mut refused = [None; MAX_REFUSED];
    for (entry, place) in refused
        .iter_mut()
        .zip(units.chain(controllers.map(|(_, place)| *place)))
    {
        *entry = Some(place);
    }
    Ok(Ready {
        parts,
        shared: SharedRam {
            devices,
            messages,
            empty,
            areas: sets.count(),
        },
        format: IommuFormat {
            table,
            refused,
            ram: pieces,
        },
        description,
    })
}

impl Tools<'_, '_> {
    /// Reports whether something is true for any block of RAM that is free or in use, by its
    /// address and length.
    fn is_kept(&self, is_true: impl Fn(u64, u64) -> bool) -> bool {
        self.answers.kept().any(|(start, len)| is_true(start, len))
    }

    /// Writes to a table.
    ///
    /// # Safety
    /// The eight bytes `offset` behind `table` must lie in a piece that `fill` has taken, at
    /// a multiple of 8.
    unsafe fn write(&self, table: PhysAddr, offset: u64, value: u64) {
        let place = PhysAddr::new(table.raw() + offset);
        // SAFETY: the piece was free, so it is mapped here, and nothing else uses it. No IOMMU
        // reads it yet.
        unsafe { self.boot_ram.at(place).cast::<u64>().write(value) };
    }
}
