//! The rules for a partition, and the search for the one that is meant.

use crate::id::{HYLE, Id};
use crate::table::{Entry, Table};
use crate::{PIECE, Reason, Sectors};

/// How many bytes a block of Hyle has.
const BLOCK: usize = 4_096;

/// Which partition is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// The one with this number, if it has the type of Hyle.
    Partition(Id),
    /// The only one with the type of Hyle, if the disk has this number.
    BootDisk(Id),
}

/// A partition that Hyle may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    /// The number of the disk.
    pub disk: Id,
    /// The number of the partition.
    pub id: Id,
    /// Its first sector.
    pub first_sector: u64,
    /// Its last sector. The partition contains it, and it lies on the disk.
    pub last_sector: u64,
}

/// Returns the partition that is meant, if every rule in `docs/spec/partitions.md` allows Hyle
/// to use it. Writes nothing, because it cannot.
///
/// It never panics. If the contents of the disk change meanwhile, the answer can be wrong, but
/// the partition lies on the disk all the same.
///
/// # Errors
/// Why Hyle must not use any partition of this disk. If several reasons fit, it is one of them.
pub fn find<S: Sectors>(disk: &mut S, wanted: Wanted) -> Result<Partition, Reason<S::Error>> {
    let mut buffer = [0; PIECE];
    let table = Table::read(disk, &mut buffer)?;

    // First, how many partitions are meant? A broken one counts too.
    let mut found = None;
    let mut count = 0_u32;
    table.entries(disk, &mut buffer, |index, entry| {
        let is_meant = match wanted {
            // The number 0 names nothing.
            Wanted::Partition(id) => entry.id == id && id != Id::NOTHING,
            Wanted::BootDisk(_) => entry.kind == HYLE,
        };
        if is_meant {
            count = count.saturating_add(1);
            found = Some((index, entry));
        }
    })?;
    if let Wanted::BootDisk(id) = wanted {
        // The bootloader says 0 if it does not know the disk.
        if id == Id::NOTHING {
            return Err(Reason::UnknownDisk);
        }
        if id != table.disk {
            return Err(Reason::OtherDisk);
        }
    }
    let (own_index, own) = match (wanted, found) {
        (_, Some(found)) if count == 1 => found,
        (Wanted::Partition(_), None) => return Err(Reason::NotFound),
        (Wanted::Partition(_), Some(_)) => return Err(Reason::SeveralFound),
        (Wanted::BootDisk(_), None) => return Err(Reason::NoneMarked),
        (Wanted::BootDisk(_), Some(_)) => return Err(Reason::SeveralMarked),
    };
    if own.kind != HYLE {
        return Err(Reason::NotMarked);
    }
    check(&own, &table)?;

    // Then, does any other one touch it?
    let mut is_backwards = false;
    let mut is_shared = false;
    let mut is_same = false;
    table.entries(disk, &mut buffer, |index, entry| {
        if index == own_index {
            is_same = entry == own;
        } else if entry.last < entry.first {
            is_backwards = true;
        } else if entry.first <= own.last && own.first <= entry.last {
            is_shared = true;
        }
    })?;
    if is_backwards {
        return Err(Reason::Backwards);
    }
    if is_shared {
        return Err(Reason::Shared);
    }
    // Only a disk that changes meanwhile, with the same checksum, gets here with another one.
    if !is_same {
        return Err(Reason::ListChecksum);
    }
    Ok(Partition {
        disk: table.disk,
        id: own.id,
        first_sector: own.first,
        last_sector: own.last,
    })
}

/// Checks every rule for the partition alone.
fn check<E>(own: &Entry, table: &Table) -> Result<(), Reason<E>> {
    if own.last < own.first {
        return Err(Reason::Backwards);
    }
    if own.first < table.first_usable || own.last > table.last_usable {
        return Err(Reason::NotUsable);
    }
    // A sector is not larger than a block, so this is at least 1.
    let sectors = BLOCK.checked_div(table.sector);
    let sectors = sectors.and_then(|sectors| u64::try_from(sectors).ok());
    let sectors = sectors.ok_or(Reason::SectorSize)?;
    if !own.first.is_multiple_of(sectors) {
        return Err(Reason::WrongStart);
    }
    // It has `last - first + 1` sectors.
    if own
        .last
        .checked_sub(own.first)
        .is_none_or(|more| more < sectors.saturating_sub(1))
    {
        return Err(Reason::NoBlock);
    }
    Ok(())
}
