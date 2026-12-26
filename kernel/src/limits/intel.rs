//! What is different for the IOMMUs of Intel when the kernel [prepares](super) them.

use kcore::addr::{PhysAddr, SizeBits};
use kcore::iommu::areas::{AreaSets, MAX_SETS};
use kcore::iommu::dmar::{Bridges, Description, Problem, Search};
use kcore::iommu::intel::{self, FirstInterrupts, MOST_REGISTERS};
use kcore::iommu::{IommuFormat, Kind, MAX_PIECES, MAX_UNITS, PLACES, Unusable};

use super::{Computer, Pieces, Started, Tools, list_of};
use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::io_apic::IoApics;
use crate::arch::x86_64::iommu::intel::{Iommus, OWN_RAM, Part, Registers, SharedRam, Team};
use crate::arch::x86_64::iommu::{self, Failure};
use crate::arch::x86_64::paging::PAGE;
use crate::arch::x86_64::{apic, port};

/// The size of the tables of devices for all buses.
const DEVICE_TABLES: SizeBits = SizeBits::new(20).unwrap();

const _: () = assert!(DEVICE_TABLES.bytes() == intel::DEVICE_TABLES_SIZE);
const _: () = assert!(DEVICE_TABLES.bytes() == PLACES as u64 * 16);
const _: () = assert!(intel::INTERRUPTS as u64 * 16 == PAGE);

// The kernel takes one piece of RAM for each of these.
const _: () = assert!(3 + MAX_UNITS + MAX_SETS <= MAX_PIECES);

/// IOMMUs with all that they need.
pub struct Ready {
    /// What the firmware says about them.
    description: Description,
    /// The IOMMUs.
    parts: [Option<Part>; MAX_UNITS],
    /// The RAM that they share.
    shared: SharedRam,
    /// Whether the tables for areas have entries that not every IOMMU can read.
    has_large_entries: bool,
    /// The kernel's table of connected devices.
    table: PhysAddr,
    /// All RAM besides that.
    pieces: Pieces,
}

impl Ready {
    /// Does the work of [`Plan::new`](super::Plan::new).
    ///
    /// # Errors
    /// If the kernel cannot use what the table describes, or there is not enough RAM.
    pub fn new(
        dmar: &[u8],
        computer: &Computer<'_>,
        registers: &mut [Option<iommu::Registers>; MAX_UNITS],
        tools: &mut Tools<'_, '_>,
    ) -> Result<Self, Failure> {
        let description = read(dmar)?;
        let mut parts = [None; MAX_UNITS];
        for (index, unit) in description.units.iter().flatten().enumerate() {
            let len = unit.size.min(MOST_REGISTERS);
            let pages = (0..len).step_by(PAGE as usize);
            tools.map_registers(index, unit.registers, unit.size, pages)?;
            // SAFETY: only `Plan::switch_on` uses this, when the kernel's page tables are in
            // use. `find_devices` keeps the registers from programs.
            let mapped = unsafe { Registers::new(index, len) };
            registers[index] = Some(iommu::Registers::Intel(mapped));
            parts[index] = Some(mapped);
        }
        description.check_flags()?;
        computer.check()?;
        if !computer.features.clflush {
            return Err(Failure::Other("the CPU cannot write its caches back"));
        }
        description.check_controllers(computer.controllers)?;
        if !description.has_unit_for_rest() {
            check_devices(&description)?;
        }
        Self::fill(description, &parts, tools)
    }

    /// Takes all RAM that the IOMMUs need, and fills the tables in it that depend only on the
    /// firmware.
    ///
    /// # Errors
    /// If the areas are too large or have too many combinations, or there is not enough RAM.
    fn fill(
        mut description: Description,
        registers: &[Option<Registers>; MAX_UNITS],
        tools: &mut Tools<'_, '_>,
    ) -> Result<Self, Failure> {
        tools.check_areas(&mut description.areas);
        let sets = AreaSets::with_format(&description.areas, intel::AREAS)?;

        // The core looks after this one itself, so it is not among the pieces.
        let table = tools.ram.take(SizeBits::CONNECTED_DEVICES)?;
        let mut pieces = Pieces::NONE;
        let shared = SharedRam {
            devices: pieces.take(tools, DEVICE_TABLES)?,
            root: pieces.take(tools, SizeBits::PAGE)?,
            interrupts: pieces.take(tools, SizeBits::PAGE)?,
        };
        let mut parts = [None; MAX_UNITS];
        for (part, registers) in parts.iter_mut().zip(registers.iter().flatten()) {
            *part = Some(Part {
                registers: *registers,
                ram: pieces.take(tools, OWN_RAM)?,
            });
        }
        let tops = pieces.take_areas(tools, &sets)?;
        for bus in 0..=u8::MAX {
            let words = intel::root_entry(shared.devices, bus);
            for (word, value) in (0..).zip(words) {
                // SAFETY: the table has 16 bytes for each bus.
                unsafe { tools.write(shared.root, u64::from(bus) * 16 + word * 8, value) };
            }
        }
        for place in 0..=u16::MAX {
            let words = intel::first_device(&sets, &tops, place);
            for (word, value) in (0..).zip(words) {
                // SAFETY: the tables have 16 bytes for each place.
                unsafe { tools.write(shared.devices, u64::from(place) * 16 + word * 8, value) };
            }
        }
        Ok(Self {
            description,
            parts,
            shared,
            has_large_entries: sets.has_large_entries(),
            table,
            pieces,
        })
    }

    /// Switches the IOMMUs on, and lets the interrupt controllers use them.
    ///
    /// # Safety
    /// As for [`Plan::switch_on`](super::Plan::switch_on).
    ///
    /// # Errors
    /// If an IOMMU cannot do what the kernel needs, or does not answer.
    pub unsafe fn switch_on(
        self,
        processor: u8,
        io_apics: &mut IoApics,
        clock: &mut KernelClock,
    ) -> Result<Started, Failure> {
        if io_apics.has_firmware_lines() {
            return Err(Failure::Other(
                "the firmware uses an interrupt that the IOMMUs would block",
            ));
        }
        let description = self.description;
        let areas = description.areas.iter().flatten();
        let end_of_areas = areas.map(|area| area.start.raw() + area.len).max();
        let end_of_areas = end_of_areas.unwrap_or(0);
        let team = Team::check(&self.parts, self.has_large_entries, end_of_areas)?;
        let ram = self.pieces.list;
        let interrupts = FirstInterrupts {
            wiring: io_apics.wiring(),
            places: &description.controllers,
            processor,
            first_vector: apic::FIRST_DEVICE as u8,
        };
        // SAFETY: `fill` has taken the RAM out of the free RAM, all of which the kernel maps
        // there, and has filled the tables. The registers are mapped by now, and `new` has
        // checked the CPU.
        let iommus =
            unsafe { Iommus::start(&self.parts, self.shared, &ram, &team, &interrupts, clock)? };
        io_apics.use_table();
        let controllers = description.controllers.iter().flatten();
        let format = IommuFormat {
            table: self.table,
            refused: list_of(controllers.map(|(_, place)| *place)),
            ram,
            kind: Kind::Intel {
                reads_past_caches: team.reads_past_caches,
                unlimited: description.unlimited(&team.can_force),
            },
        };
        Ok((iommu::Iommus::Intel(iommus), format, description.areas))
    }
}

/// Reads the firmware's table, and the settings of the bridges that it leads over.
///
/// # Errors
/// If the kernel cannot use what it describes.
fn read(dmar: &[u8]) -> Result<Description, Failure> {
    let mut bridges = Bridges::NONE;
    // Each time, there is one bridge more, until there is no room for another one.
    loop {
        match Description::read(dmar, &bridges) {
            Ok(description) => return Ok(description),
            Err(Problem::Unusable(reason)) => return Err(reason.into()),
            Err(Problem::Bridge(place)) => {
                let kind = read_pci(place, Bridges::KIND_REGISTER);
                let buses = read_pci(place, Bridges::BUSES_REGISTER);
                if !bridges.add(place, kind, buses) {
                    return Err(Unusable::TooManyDevices.into());
                }
            }
        }
    }
}

/// Looks for all PCI devices, and fails if the table names no IOMMU for one of them. Nothing
/// would limit it.
///
/// # Errors
/// `HiddenDevice` with the first one.
fn check_devices(description: &Description) -> Result<(), Failure> {
    let mut search = Search::ALL;
    while let Some(place) = search.place() {
        let name = read_pci(place, 0);
        // Most places are empty, and each access takes about a thousandth of a millisecond.
        let kind = if name == u32::MAX {
            0
        } else {
            read_pci(place, Bridges::KIND_REGISTER)
        };
        if search.next(name, kind) {
            description.check_device(place)?;
        }
    }
    Ok(())
}

/// Reads the settings of a PCI device.
fn read_pci(place: u16, register: u8) -> u32 {
    // SAFETY: no program runs yet, and nothing else in the kernel uses these ports.
    unsafe { port::read_pci(place, register) }
}
