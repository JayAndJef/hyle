//! Finds out at boot whether the IOMMUs can limit what devices reach, and prepares them.
//!
//! This happens in two parts. As long as the bootloader's page tables are in use, [`Plan`]
//! reads the firmware's table and takes and fills the RAM. After the clock has started,
//! [`Plan::switch_on`] does the rest. `docs/design/iommu.md` lists all steps.
//!
//! [`amd`] and [`intel`] do what is different for the two kinds.

use kcore::acpi::Controllers;
use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::{Block, BootError, FreeRam};
use kcore::iommu::areas::{AreaSets, MAX_SETS};
use kcore::iommu::ivrs::Area;
use kcore::iommu::{IommuFormat, MAX_AREAS, MAX_PIECES, MAX_REFUSED, MAX_UNITS, Unusable};

use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::cpu::Features;
use crate::arch::x86_64::io_apic::IoApics;
use crate::arch::x86_64::iommu::{Failure, Iommus, Registers, address_of_registers};
use crate::arch::x86_64::paging::{AddressSpace, BootRam, PAGE};
use crate::arch::x86_64::serial::report;
use crate::bootloader::Answers;
use crate::firmware::IommuTables;

mod amd;
mod intel;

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

/// What is known about the computer besides the table about its IOMMUs.
struct Computer<'a> {
    /// The interrupt controllers for devices.
    controllers: &'a Controllers,
    /// What the CPU can do.
    features: &'a Features,
    /// Whether another table names several groups of PCI buses.
    has_other_groups: bool,
}

impl Computer<'_> {
    /// Checks what the kernel needs for the IOMMUs of both kinds.
    ///
    /// # Errors
    /// If something is missing.
    fn check(&self) -> Result<(), Failure> {
        if self.has_other_groups {
            return Err(Unusable::SeveralGroups.into());
        }
        if !self.features.cmpxchg16b {
            return Err(Failure::Other("the CPU cannot write 16 bytes at once"));
        }
        Ok(())
    }
}

/// What the kernel wants to do with the IOMMUs.
pub struct Plan {
    /// The registers of each IOMMU that the firmware names, as far as they are mapped.
    registers: [Option<Registers>; MAX_UNITS],
    /// What is ready to be switched on, or why the kernel does not use the IOMMUs.
    ready: Result<Ready, Failure>,
}

/// IOMMUs with all that they need.
#[expect(
    clippy::large_enum_variant,
    reason = "there is only one, and the kernel has no heap"
)]
enum Ready {
    /// Those of AMD.
    Amd(amd::Ready),
    /// Those of Intel.
    Intel(intel::Ready),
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
        let computer = Computer {
            controllers,
            features,
            has_other_groups: tables.has_other_groups,
        };
        // Both functions fill this as early as they can, so that `switch_on` can switch the
        // IOMMUs off after any failure.
        let mut registers = [None; MAX_UNITS];
        let ready = match (tables.amd, tables.intel) {
            (Some(ivrs), _) => {
                amd::Ready::new(ivrs, &computer, &mut registers, tools).map(Ready::Amd)
            }
            (None, Some(dmar)) => {
                intel::Ready::new(dmar, &computer, &mut registers, tools).map(Ready::Intel)
            }
            (None, None) => Err(Failure::Other("the firmware describes no IOMMU")),
        };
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
        io_apics: &mut IoApics,
        clock: &mut KernelClock,
    ) -> Option<(Iommus, IommuFormat)> {
        let started = match self.ready {
            // SAFETY: the caller promises what both need.
            Ok(Ready::Amd(ready)) => unsafe { ready.switch_on(processor, clock) },
            // SAFETY: as above.
            Ok(Ready::Intel(ready)) => unsafe { ready.switch_on(processor, io_apics, clock) },
            Err(reason) => Err(reason),
        };
        let reason = match started {
            Ok((iommus, format, areas)) => {
                for area in areas.iter().flatten() {
                    report!("locOS: the firmware needs {area}");
                }
                match iommus.count() {
                    (1, maker) => report!("locOS: 1 IOMMU of {maker} limits devices"),
                    (count, maker) => report!("locOS: {count} IOMMUs of {maker} limit devices"),
                }
                return Some((iommus, format));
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

/// The areas that the firmware needs for devices.
type Areas = [Option<Area>; MAX_AREAS];

/// IOMMUs that run, with what the core must know, and the areas that devices reach already.
type Started = (Iommus, IommuFormat, Areas);

/// The RAM that the kernel has taken for the IOMMUs.
struct Pieces {
    /// Each piece.
    list: [Option<Block>; MAX_PIECES],
}

impl Pieces {
    /// Nothing yet.
    const NONE: Self = Self {
        list: [None; MAX_PIECES],
    };

    /// Takes a piece, and fills it with zeros.
    ///
    /// # Errors
    /// `NotEnoughRam`.
    fn take(&mut self, tools: &mut Tools<'_, '_>, size: SizeBits) -> Result<PhysAddr, BootError> {
        let place = self.list.iter_mut().find(|place| place.is_none());
        let place = place.ok_or(BootError::NotEnoughRam)?;
        let start = tools.boot_ram.take(tools.ram, size)?;
        *place = Some(Block {
            start,
            len: size.bytes(),
        });
        Ok(start)
    }

    /// Takes RAM for the page tables of all sets of areas, and fills them. Returns the top
    /// table of each set.
    ///
    /// # Errors
    /// `NotEnoughRam`.
    fn take_areas(
        &mut self,
        tools: &mut Tools<'_, '_>,
        sets: &AreaSets,
    ) -> Result<[PhysAddr; MAX_SETS], BootError> {
        // Nobody asks for the others.
        let mut tops = [PhysAddr::new(0); MAX_SETS];
        for (set, top) in (0..sets.count()).zip(&mut tops) {
            let tables = sets.tables(set);
            *top = self.take(tools, tables.size())?;
            for table in 0..tables.count() {
                for index in 0..512 {
                    let entry = table as u64 * PAGE + u64::from(index) * 8;
                    // SAFETY: the piece has room for all tables of the set.
                    unsafe { tools.write(*top, entry, tables.entry(table, index, *top)) };
                }
            }
        }
        Ok(tops)
    }
}

/// Puts places into the list of those that nobody can connect.
fn list_of(places: impl Iterator<Item = u16>) -> [Option<u16>; MAX_REFUSED] {
    let mut refused = [None; MAX_REFUSED];
    for (entry, place) in refused.iter_mut().zip(places) {
        *entry = Some(place);
    }
    refused
}

impl Tools<'_, '_> {
    /// Reports whether something is true for any block of RAM that is free or in use, by its
    /// address and length.
    fn is_kept(&self, is_true: impl Fn(u64, u64) -> bool) -> bool {
        self.answers.kept().any(|(start, len)| is_true(start, len))
    }

    /// Removes the areas that overlap RAM which is free or in use, and writes a line for each.
    fn check_areas(&self, areas: &mut Areas) {
        for place in areas {
            if let Some(area) = place
                && self.is_kept(|start, len| area.overlaps(start, len))
            {
                report!("locOS: the firmware needs {area}, but this RAM is in use");
                *place = None;
            }
        }
    }

    /// Maps pages with the registers of IOMMU number `index` for the kernel. `len` is how
    /// many bytes of registers it has, and `pages` says which of them the kernel needs, by
    /// their distance from the first.
    ///
    /// # Errors
    /// If they lie in RAM, or there is no RAM left for a table.
    fn map_registers(
        &mut self,
        index: usize,
        start: PhysAddr,
        len: u64,
        pages: impl Iterator<Item = u64>,
    ) -> Result<(), Failure> {
        let start = start.raw();
        if self.is_kept(|base, size| base < start + len && start < base.saturating_add(size)) {
            return Err(Failure::Other("the firmware puts an IOMMU into RAM"));
        }
        for page in pages {
            let address = address_of_registers(index) + page;
            let page = PhysAddr::new(start + page);
            self.space.map_device(self.ram, address, page)?;
        }
        Ok(())
    }

    /// Writes to a table.
    ///
    /// # Safety
    /// The eight bytes `offset` behind `table` must lie in a piece that [`Pieces`] has taken,
    /// at a multiple of 8.
    unsafe fn write(&self, table: PhysAddr, offset: u64, value: u64) {
        let place = PhysAddr::new(table.raw() + offset);
        // SAFETY: the piece was free, so it is mapped here, and nothing else uses it. No IOMMU
        // reads it yet.
        unsafe { self.boot_ram.at(place).cast::<u64>().write(value) };
    }
}
