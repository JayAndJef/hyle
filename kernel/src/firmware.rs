//! Finding the firmware's tables in RAM. `kcore::acpi` reads them.
//!
//! All of this happens while the bootloader's page tables are in use. It maps the
//! tables at their physical address plus a fixed offset.

use core::fmt;

use kcore::acpi::{self, Controllers, PciArea, Root};
use kcore::addr::PhysAddr;
use kcore::boot::BootError;

use crate::bootloader::Answers;

/// The length of the longest header: that of the root.
const HEADER: usize = 36;

/// What the kernel learns from the firmware.
pub struct Firmware {
    /// The physical address of its root table.
    pub root: PhysAddr,
    /// The interrupt controllers for devices.
    pub controllers: Controllers,
    /// Where the settings of the PCI devices are, if it says that.
    pub pci: Option<PciArea>,
}

/// Why the kernel cannot use the firmware's tables.
#[derive(Debug)]
pub enum Problem {
    /// There is no root table, or no table about interrupt controllers.
    Missing(&'static str),
    /// A table makes no sense.
    Damaged(BootError),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(reason) => f.write_str(reason),
            Self::Damaged(reason) => write!(f, "a table of the firmware is damaged: {reason:?}"),
        }
    }
}

impl From<BootError> for Problem {
    fn from(reason: BootError) -> Self {
        Self::Damaged(reason)
    }
}

/// Reads the firmware's tables.
///
/// # Errors
/// If a table that the kernel needs is missing or damaged.
pub fn read(answers: &Answers<'_>) -> Result<Firmware, Problem> {
    let missing = Problem::Missing;
    let root = answers
        .firmware
        .ok_or(missing("the firmware has no ACPI tables"))?;
    // The old form of the root has 20 bytes, but lies in the same area of the
    // firmware as what follows it.
    let bytes = answers
        .firmware_bytes(root, HEADER)
        .ok_or(missing("the firmware's root table is not in its RAM"))?;
    let root_table = Root::new(bytes)?;
    let list = table(answers, root_table.list)?;
    root_table.check_list(list)?;
    let mut index = 0;
    let (mut controllers, mut pci) = (None, None);
    while let Some(address) = acpi::list_entry(list, root_table.is_wide, index) {
        index += 1;
        // Real firmware has empty and wrong entries in this list. They are no reason
        // not to start, as long as the one that the kernel needs is there.
        let Ok(table) = table(answers, address) else {
            continue;
        };
        if controllers.is_none() && acpi::is_madt(table) {
            controllers = Some(Controllers::new(table)?);
        }
        if pci.is_none() && acpi::is_mcfg(table) {
            pci = PciArea::new(table);
        }
    }
    let controllers = controllers.ok_or(missing(
        "the firmware does not describe the interrupt controllers",
    ))?;
    Ok(Firmware {
        root,
        controllers,
        pci,
    })
}

/// Returns the bytes of the table at this address, header included.
///
/// # Errors
/// If it does not lie in the firmware's RAM, or its length makes no sense.
fn table<'a>(answers: &Answers<'a>, address: PhysAddr) -> Result<&'a [u8], Problem> {
    let outside = Problem::Missing("a table of the firmware is not in its RAM");
    let Some(header) = answers.firmware_bytes(address, HEADER) else {
        return Err(outside);
    };
    let length = acpi::table_length(header)?;
    answers.firmware_bytes(address, length).ok_or(outside)
}
