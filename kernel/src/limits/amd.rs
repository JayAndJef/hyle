//! What is different for the IOMMUs of AMD when the kernel [prepares](super) them.

use kcore::addr::SizeBits;
use kcore::iommu::areas::{AreaSets, FirstEntries, MAX_SETS};
use kcore::iommu::ivrs::Description;
use kcore::iommu::{CONNECTIONS, IommuFormat, Kind, MAX_PIECES, MAX_UNITS, PLACES, amd};

use super::{Computer, Pieces, Started, Tools, list_of};
use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::iommu::amd::{
    Iommus, OWN_RAM, Part, REGISTER_PAGES, REGISTERS_SIZE, Registers, SharedRam,
};
use crate::arch::x86_64::iommu::{self, Failure};

/// The size of the table of devices.
const DEVICE_TABLE: SizeBits = SizeBits::new(21).unwrap();

const _: () = assert!(DEVICE_TABLE.bytes() == amd::DEVICE_TABLE_SIZE);
const _: () = assert!(DEVICE_TABLE.bytes() == PLACES as u64 * 32);

/// The size of all tables of messages.
const MESSAGE_TABLES: SizeBits = SizeBits::new(14).unwrap();

const _: () = assert!(MESSAGE_TABLES.bytes() == CONNECTIONS as u64 * amd::MESSAGE_TABLE_SIZE);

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
    /// What the core must know.
    format: IommuFormat,
}

impl Ready {
    /// Does the work of [`Plan::new`](super::Plan::new).
    ///
    /// # Errors
    /// If the kernel cannot use what the table describes, or there is not enough RAM.
    pub fn new(
        ivrs: &[u8],
        computer: &Computer<'_>,
        registers: &mut [Option<iommu::Registers>; MAX_UNITS],
        tools: &mut Tools<'_, '_>,
    ) -> Result<Self, Failure> {
        let description = Description::read(ivrs)?;
        for (index, unit) in description.units.iter().flatten().enumerate() {
            let pages = REGISTER_PAGES.into_iter();
            tools.map_registers(index, unit.registers, REGISTERS_SIZE, pages)?;
            // SAFETY: only `Plan::switch_on` uses this, when the kernel's page tables are in
            // use. `find_devices` keeps the registers from programs.
            registers[index] = Some(iommu::Registers::Amd(unsafe { Registers::new(index) }));
        }
        computer.check()?;
        description.check_controllers(computer.controllers)?;
        Self::fill(description, tools)
    }

    /// Takes all RAM that the IOMMUs need, and fills the tables in it.
    ///
    /// # Errors
    /// If the devices have areas in too many combinations, or there is not enough RAM.
    fn fill(mut description: Description, tools: &mut Tools<'_, '_>) -> Result<Self, Failure> {
        tools.check_areas(&mut description.areas);
        let sets = AreaSets::new(&description.areas)?;

        // The core looks after this one itself, so it is not in the list.
        let table = tools.ram.take(SizeBits::CONNECTED_DEVICES)?;
        let mut pieces = Pieces::NONE;
        let devices = pieces.take(tools, DEVICE_TABLE)?;
        let messages = pieces.take(tools, MESSAGE_TABLES)?;
        let empty = pieces.take(tools, SizeBits::PAGE)?;
        let mut parts = [None; MAX_UNITS];
        let units = description.units.iter().flatten();
        for (index, (part, unit)) in parts.iter_mut().zip(units).enumerate() {
            *part = Some(Part {
                // SAFETY: as in `new`, which has mapped them.
                registers: unsafe { Registers::new(index) },
                flags: unit.flags,
                ram: pieces.take(tools, OWN_RAM)?,
            });
        }
        let tops = pieces.take_areas(tools, &sets)?;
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
        Ok(Self {
            parts,
            shared: SharedRam {
                devices,
                messages,
                empty,
                areas: sets.count(),
            },
            format: IommuFormat {
                table,
                refused: list_of(units.chain(controllers.map(|(_, place)| *place))),
                ram: pieces.list,
                kind: Kind::Amd,
            },
            description,
        })
    }

    /// Switches the IOMMUs on.
    ///
    /// # Safety
    /// As for [`Plan::switch_on`](super::Plan::switch_on).
    ///
    /// # Errors
    /// If an IOMMU cannot do what the kernel needs, or does not answer.
    pub unsafe fn switch_on(
        self,
        processor: u8,
        clock: &mut KernelClock,
    ) -> Result<Started, Failure> {
        // SAFETY: `fill` has taken the RAM out of the free RAM, all of which the kernel maps
        // there, and has filled it. The registers are mapped by now.
        let iommus = unsafe { Iommus::start(&self.parts, self.shared, processor, clock)? };
        let iommus = iommu::Iommus::Amd(iommus);
        Ok((iommus, self.format, self.description.areas))
    }
}
