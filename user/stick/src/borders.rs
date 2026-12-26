//! Finding the file system on a stick, and its borders, which no write may cross.

use alloc::vec::Vec;

use partitions::{Id, Listed, Sectors, list};

use crate::boot::{Boot, Shape};
use crate::command::Span;
use crate::disk::{Disk, Failed};
use crate::line::Line;
use crate::number::{number_32, wide};
use crate::trouble::Trouble;

/// The largest sector in bytes.
const LARGEST_SECTOR: usize = 4_096;

/// Where the four entries begin in a table of the kind MBR.
const ENTRIES: usize = 446;

/// How many bytes each of them has.
const ENTRY: usize = 16;

/// With what an entry begins: "start from here", or not. Anything else is no table.
const STARTS: [u8; 2] = [0, 0x80];

/// The type in an MBR that means "this disk has a GPT".
const HAS_GPT: u8 = 0xee;

/// The type in an MBR that means "this entry is empty", whatever else it holds.
const EMPTY: u8 = 0;

/// The types in an MBR that can hold a file system for Hyle. `0x83` means Linux, and `fdisk` gives
/// it to every new partition.
const KINDS: [u8; 7] = [0x01, 0x04, 0x06, 0x0b, 0x0c, 0x0e, 0x83];

/// The types in a GPT that can: "basic data" and "Linux filesystem".
const LONG_KINDS: [Id; 2] = [
    Id::from_bytes([
        0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99,
        0xc7,
    ]),
    Id::from_bytes([
        0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d,
        0xe4,
    ]),
];

/// The sectors of a file system that Hyle has found.
///
/// **Whoever has this value has read the first sector of the file system,** because
/// [`Borders::find`] is the only way to one. A command that writes cannot be built without it, see
/// [`Command::write`](crate::command::Command::write).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Borders {
    /// The first sector on the device.
    first: u64,
    /// How many sectors there are. A part of one counts as none.
    count: u64,
    /// How many bytes a sector of the device has.
    sector_size: u32,
}

/// Why there is no file system for Hyle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotFound {
    /// The stick could not be read.
    Failed(Failed),
    /// It could be read, but there is none.
    Trouble(Trouble),
}

impl From<Failed> for NotFound {
    fn from(failed: Failed) -> Self {
        Self::Failed(failed)
    }
}

/// A place on the stick that can hold a file system.
#[derive(Clone, Copy, Debug)]
struct Place {
    /// Its first sector.
    first: u64,
    /// How many sectors it has.
    count: u64,
}

/// The table of partitions, as far as it matters here.
#[derive(Debug, Default)]
struct Partitions {
    /// Those that can hold a file system for Hyle, in the order of the table.
    places: Vec<Place>,
    /// The first and the last sector of each partition, whatever it is for.
    ranges: Vec<(u64, u64)>,
}

impl Partitions {
    /// Returns whether any two of them share a sector.
    fn share_sectors(&mut self) -> bool {
        self.ranges.sort_unstable();
        // If one reaches into any later one, it reaches into the next one too.
        let nexts = self.ranges.iter().skip(1);
        let mut pairs = self.ranges.iter().zip(nexts);
        pairs.any(|((_, last), (next, _))| next <= last)
    }
}

impl Borders {
    /// Looks for a file system: at the start of the stick, and then in the partitions, in the order
    /// of the table. The first one counts, also if it turns out to be damaged. If two partitions
    /// share sectors, there is none, because writing to one could destroy the other. The same goes
    /// for a partition and a file system at the start of the stick.
    pub(crate) fn find(disk: &mut Disk<impl Line>) -> Result<(Self, Shape), NotFound> {
        let mut buffer = [0; LARGEST_SECTOR];
        let sector_size = usize::try_from(disk.sector_size()).unwrap_or(0);
        let sector = buffer.get_mut(..sector_size);
        let sector = sector.ok_or(NotFound::Trouble(Trouble::SectorSize))?;
        let read = |disk: &mut Disk<_>, sector: &mut [u8], first| {
            disk.read(Span { first, count: 1 }, sector)
        };

        read(disk, sector, 0)?;
        let all = Place {
            first: 0,
            count: disk.count(),
        };
        if let Some(boot) = Boot::read(sector) {
            let (borders, shape) = Self::around(disk, all, &boot).map_err(NotFound::Trouble)?;
            // Somebody can have formatted the whole stick first, and made partitions later.
            if has_partition_within(sector, borders.count) {
                return Err(NotFound::Trouble(Trouble::Shared));
            }
            return Ok((borders, shape));
        }
        // Nothing but another reason if nothing else is found.
        let mut trouble = Trouble::NoFileSystem;
        let mut partitions = Partitions::read(disk, sector)?;
        let share_sectors = partitions.share_sectors();
        for place in partitions.places {
            // A partition that is not on the stick could belong to another one, of which this is a
            // copy.
            let end = place.first.checked_add(place.count);
            if place.count == 0 || end.is_none_or(|end| end > disk.count()) {
                trouble = Trouble::Outside;
                continue;
            }
            read(disk, sector, place.first)?;
            if let Some(boot) = Boot::read(sector) {
                // This comes so late for the sake of the reason in the log: the first sector of
                // another file system can look like a table without sense.
                if share_sectors {
                    return Err(NotFound::Trouble(Trouble::Shared));
                }
                return Self::around(disk, place, &boot).map_err(NotFound::Trouble);
            }
        }
        Err(NotFound::Trouble(trouble))
    }

    /// Draws the borders around the file system that begins at a place.
    fn around(disk: &Disk<impl Line>, place: Place, boot: &Boot) -> Result<(Self, Shape), Trouble> {
        let sector_size = disk.sector_size();
        let size = u64::from(sector_size);
        let bytes = place.count.checked_mul(size).ok_or(Trouble::Outside)?;
        let shape = boot.check(bytes)?;
        let count = shape.bytes.checked_div(size).ok_or(Trouble::SectorSize)?;
        let borders = Self {
            first: place.first,
            count,
            sector_size,
        };
        Ok((borders, shape))
    }

    /// Any borders, for a test.
    #[cfg(test)]
    pub(crate) const fn of(first: u64, count: u64, sector_size: u32) -> Self {
        Self {
            first,
            count,
            sector_size,
        }
    }

    /// Returns how many bytes a sector of the device has.
    pub(crate) const fn sector_size(&self) -> u32 {
        self.sector_size
    }

    /// Returns how many sectors the file system has.
    pub(crate) const fn count(&self) -> u64 {
        self.count
    }

    /// Returns where `count` sectors lie on the device that begin at sector `first` of the file
    /// system. This does not check the borders. [`contains`](Self::contains) does.
    pub(crate) fn span(&self, first: u64, count: u32) -> Option<Span> {
        let first = self.first.checked_add(first)?;
        Some(Span { first, count })
    }

    /// Returns whether there is at least one sector, and all of them belong to the file system.
    pub(crate) fn contains(&self, span: Span) -> bool {
        let end = span.first.checked_add(span.count.into());
        let own_end = self.first.checked_add(self.count);
        span.count > 0
            && span.first >= self.first
            && end.zip(own_end).is_some_and(|(end, own)| end <= own)
    }
}

/// Returns the type and the place of each entry in a table of the kind MBR. `sector` is the first
/// one of the stick. Without the mark of a table, there are none.
fn entries(sector: &[u8]) -> impl Iterator<Item = (&[u8; ENTRY], u8, Place)> + Clone {
    let has_mark = sector.get(510..512) == Some(&[0x55, 0xaa]);
    let entries = sector.get(ENTRIES..510).filter(|_| has_mark);
    let (entries, _) = entries.unwrap_or_default().as_chunks::<ENTRY>();
    entries.iter().filter_map(|entry| {
        let place = Place {
            first: number_32(entry, 8)?.into(),
            count: number_32(entry, 12)?.into(),
        };
        Some((entry, *entry.get(4)?, place))
    })
}

/// Returns whether the first sector also has a table with a partition that begins in the first
/// `count` sectors, but not at the first one. That one would be the file system itself.
fn has_partition_within(sector: &[u8], count: u64) -> bool {
    let mut all = entries(sector);
    let is_table = all.clone().all(|(entry, ..)| STARTS.contains(&entry[0]));
    is_table
        && all.any(|(_, kind, place)| {
            kind != EMPTY && place.count > 0 && (1..count).contains(&place.first)
        })
}

impl Partitions {
    /// Reads the table. `sector` is the first one of the stick.
    fn read(disk: &mut Disk<impl Line>, sector: &[u8]) -> Result<Self, NotFound> {
        let entries = entries(sector);
        if entries.clone().any(|(_, kind, _)| kind == HAS_GPT) {
            return Self::read_long(disk);
        }
        let mut partitions = Self::default();
        for (_, kind, place) in entries {
            // One without sectors covers nothing. An extended one counts as a whole: it contains
            // others, and Hyle uses none of them.
            let Some(more) = place.count.checked_sub(1).filter(|_| kind != EMPTY) else {
                continue;
            };
            let last = place.first.saturating_add(more);
            partitions.ranges.push((place.first, last));
            // One that begins at sector 0 would contain the table.
            if KINDS.contains(&kind) && place.first > 0 {
                partitions.places.push(place);
            }
        }
        Ok(partitions)
    }

    /// Reads a GPT. It has at most 1,024 partitions.
    fn read_long(disk: &mut Disk<impl Line>) -> Result<Self, NotFound> {
        let mut reader = Reader { disk, failed: None };
        let mut partitions = Self::default();
        let result = list(&mut reader, |partition: Listed| {
            let (first, last) = (partition.first_sector, partition.last_sector);
            partitions.ranges.push((first, last));
            if partition.is_usable && LONG_KINDS.contains(&partition.kind) {
                // The last one is not before the first one.
                let count = last.saturating_sub(first).saturating_add(1);
                partitions.places.push(Place { first, count });
            }
        });
        match (result, reader.failed) {
            (Ok(()), _) => Ok(partitions),
            (Err(_), Some(failed)) => Err(NotFound::Failed(failed)),
            (Err(reason), None) => Err(NotFound::Trouble(Trouble::Table(reason))),
        }
    }
}

/// Reads a stick for the crate `partitions`.
struct Reader<'a, L> {
    /// The stick.
    disk: &'a mut Disk<L>,
    /// Why a sector could not be read.
    failed: Option<Failed>,
}

impl<L: Line> Sectors for Reader<'_, L> {
    type Error = ();

    fn sector_size(&self) -> u32 {
        self.disk.sector_size()
    }

    fn count(&self) -> u64 {
        self.disk.count()
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), ()> {
        let count = wide(bytes.len()).checked_div(self.disk.sector_size().into());
        let count = count.and_then(|count| u32::try_from(count).ok());
        let span = Span {
            first,
            count: count.unwrap_or(0),
        };
        self.disk.read(span, bytes).map_err(|failed| {
            self.failed = Some(failed);
        })
    }
}
