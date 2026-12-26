//! The rules for the whole table: "When the table counts" on the page.

use crate::checksum::Checksum;
use crate::id::Id;
use crate::{PIECE, Reason, Sectors};

/// Where the four entries of the older kind of table begin in sector 0.
const OLD_ENTRIES: usize = 446;

/// How many bytes each of them has.
const OLD_ENTRY: usize = 16;

/// Where the type is in such an entry.
const OLD_TYPE: usize = 4;

/// The type that says "this disk has a GPT".
const HAS_GPT: u8 = 0xee;

/// The sector with the header.
const HEADER: u64 = 1;

/// How the header begins.
const SIGNATURE: [u8; 8] = *b"EFI PART";

/// The only version so far.
const VERSION: u32 = 0x0001_0000;

/// How many bytes the header has at least.
const LEAST_HEADER: usize = 92;

/// Where its own checksum is in the header. It counts as 0 there.
const OWN_CHECKSUM: usize = 16;

/// The first sector that the list can use.
const LEAST_LIST: u64 = 2;

/// The most entries of a list.
const MOST_ENTRIES: u32 = 1_024;

/// What the header of a good table says.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Table {
    /// The number of the disk.
    pub(crate) disk: Id,
    /// The first sector that partitions can use.
    pub(crate) first_usable: u64,
    /// The last one.
    pub(crate) last_usable: u64,
    /// The size of a sector in bytes, 512 or 4,096.
    pub(crate) sector: usize,
    /// The first sector of the list.
    list: u64,
    /// How many bytes the list has, at most 512 KiB.
    list_size: usize,
    /// The size of an entry in bytes: 128, 256 or 512.
    entry: usize,
    /// The checksum of the list.
    checksum: u32,
}

impl Table {
    /// Reads the first two sectors and checks every rule but the checksum of the list. That one
    /// is up to [`Table::entries`].
    ///
    /// # Errors
    /// The first rule that is broken.
    pub(crate) fn read<S: Sectors>(
        disk: &mut S,
        buffer: &mut [u8; PIECE],
    ) -> Result<Self, Reason<S::Error>> {
        let sector = match disk.sector_size() {
            512 => 512,
            4_096 => 4_096,
            _ => return Err(Reason::SectorSize),
        };
        let count = disk.count();
        if count <= HEADER {
            return Err(Reason::TooSmall);
        }
        // Both sizes fit into the buffer.
        let bytes = buffer.get_mut(..sector).ok_or(Reason::SectorSize)?;
        disk.read(0, bytes).map_err(Reason::Read)?;
        check_first(bytes)?;
        disk.read(HEADER, bytes).map_err(Reason::Read)?;
        Self::from_header(bytes, count)
    }

    /// Checks the sector with the header, of a disk with `count` sectors.
    fn from_header<E>(bytes: &[u8], count: u64) -> Result<Self, Reason<E>> {
        // Every field lies in the first 92 bytes, so none is missing.
        let short = || Reason::HeaderSize;
        if !bytes.starts_with(&SIGNATURE) {
            return Err(Reason::NoHeader);
        }
        if number(bytes, 8).ok_or_else(short)? != VERSION {
            return Err(Reason::Version);
        }
        let size = number(bytes, 12).and_then(|size| usize::try_from(size).ok());
        let header = size.filter(|size| *size >= LEAST_HEADER);
        let header = header
            .and_then(|size| bytes.get(..size))
            .ok_or_else(short)?;
        if number(header, OWN_CHECKSUM).ok_or_else(short)? != checksum_of(header) {
            return Err(Reason::HeaderChecksum);
        }
        if long(header, 24).ok_or_else(short)? != HEADER {
            return Err(Reason::HeaderPlace);
        }
        let second = long(header, 32).ok_or_else(short)?;
        let first_usable = long(header, 40).ok_or_else(short)?;
        let last_usable = long(header, 48).ok_or_else(short)?;
        let disk = Id::from_bytes(*bytes_at(header, 56).ok_or_else(short)?);
        let list = long(header, 72).ok_or_else(short)?;
        let entries = number(header, 80).ok_or_else(short)?;
        let entry = number(header, 84).ok_or_else(short)?;
        let checksum = number(header, 88).ok_or_else(short)?;

        if !(1..=MOST_ENTRIES).contains(&entries) || ![128, 256, 512].contains(&entry) {
            return Err(Reason::ListSize);
        }
        let list_size = usize::try_from(entries).ok();
        let entry = usize::try_from(entry).map_err(|_| Reason::ListSize)?;
        let list_size = list_size.and_then(|entries| entries.checked_mul(entry));
        let list_size = list_size.ok_or(Reason::ListSize)?;
        let sector = bytes.len();
        let list_sectors = u64::try_from(list_size.div_ceil(sector));
        let list_sectors = list_sectors.map_err(|_| Reason::ListSize)?;
        let end = list.checked_add(list_sectors);
        if list < LEAST_LIST || end.is_none_or(|end| end > first_usable) {
            return Err(Reason::ListPlace);
        }
        if last_usable < first_usable {
            return Err(Reason::NothingUsable);
        }
        // The second list lies between the last usable sector and the second header.
        let room = second.checked_sub(last_usable);
        let has_room = room.is_some_and(|room| room > list_sectors);
        if second >= count || !has_room {
            return Err(Reason::SecondTable);
        }
        Ok(Self {
            disk,
            first_usable,
            last_usable,
            sector,
            list,
            list_size,
            entry,
            checksum,
        })
    }

    /// Reads the whole list and passes each entry that is in use to `each`, with its number in
    /// the list. What `each` has seen counts only if this succeeds.
    ///
    /// # Errors
    /// [`Reason::Read`], and [`Reason::ListChecksum`] if the checksum is wrong.
    pub(crate) fn entries<S: Sectors>(
        &self,
        disk: &mut S,
        buffer: &mut [u8; PIECE],
        mut each: impl FnMut(usize, Entry),
    ) -> Result<(), Reason<S::Error>> {
        let mut checksum = Checksum::new();
        let mut left = self.list_size;
        let mut sector = self.list;
        let mut index = 0_usize;
        while left > 0 {
            let used = left.min(PIECE);
            let sectors = used.div_ceil(self.sector);
            // The buffer is a multiple of a sector long. So this is at most the whole buffer.
            let size = sectors.checked_mul(self.sector);
            let bytes = size.and_then(|size| buffer.get_mut(..size));
            let bytes = bytes.ok_or(Reason::ListSize)?;
            disk.read(sector, bytes).map_err(Reason::Read)?;
            let bytes = bytes.get(..used).ok_or(Reason::ListSize)?;
            checksum.add(bytes);
            // Each size of an entry divides 4,096, so no entry lies in two pieces.
            for bytes in bytes.chunks_exact(self.entry) {
                let entry = Entry::read(bytes).ok_or(Reason::ListSize)?;
                if entry.kind != Id::NOTHING {
                    each(index, entry);
                }
                index = index.saturating_add(1);
            }
            left = left.saturating_sub(used);
            // The list ends before the first usable sector, so nothing overflows.
            let sectors = u64::try_from(sectors).map_err(|_| Reason::ListSize)?;
            sector = sector.checked_add(sectors).ok_or(Reason::ListPlace)?;
        }
        if checksum.finish() == self.checksum {
            Ok(())
        } else {
            Err(Reason::ListChecksum)
        }
    }
}

/// One partition in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Its type.
    pub(crate) kind: Id,
    /// Its number.
    pub(crate) id: Id,
    /// Its first sector.
    pub(crate) first: u64,
    /// Its last sector.
    pub(crate) last: u64,
}

impl Entry {
    /// Reads an entry. Returns `None` if there are fewer than 48 bytes.
    fn read(bytes: &[u8]) -> Option<Self> {
        Some(Self {
            kind: Id::from_bytes(*bytes_at(bytes, 0)?),
            id: Id::from_bytes(*bytes_at(bytes, 16)?),
            first: long(bytes, 32)?,
            last: long(bytes, 40)?,
        })
    }
}

/// Checks sector 0, which older systems read. Only its first 512 bytes count.
fn check_first<E>(bytes: &[u8]) -> Result<(), Reason<E>> {
    if bytes.get(510..512) != Some(&[0x55, 0xaa]) {
        return Err(Reason::NoTable);
    }
    let entries = bytes.get(OLD_ENTRIES..510).unwrap_or_default();
    let kinds = || {
        let (entries, _) = entries.as_chunks::<OLD_ENTRY>();
        entries
            .iter()
            .filter_map(|entry| entry.get(OLD_TYPE).copied())
    };
    if kinds().any(|kind| kind != HAS_GPT && kind != 0) {
        return Err(Reason::OlderEntries);
    }
    if !kinds().any(|kind| kind == HAS_GPT) {
        return Err(Reason::NoGpt);
    }
    Ok(())
}

/// Returns the checksum of a header, in which the checksum itself counts as 0.
fn checksum_of(header: &[u8]) -> u32 {
    let mut checksum = Checksum::new();
    // It has at least 92 bytes.
    let (before, rest) = header.split_at_checked(OWN_CHECKSUM).unwrap_or_default();
    checksum.add(before);
    checksum.add(&[0; 4]);
    checksum.add(rest.get(4..).unwrap_or_default());
    checksum.finish()
}

/// Returns the bytes from `start` on, or `None` if they are too few.
fn bytes_at<const N: usize>(bytes: &[u8], start: usize) -> Option<&[u8; N]> {
    bytes.get(start..)?.first_chunk()
}

/// Reads a number of 32 bits.
fn number(bytes: &[u8], start: usize) -> Option<u32> {
    bytes_at(bytes, start).map(|bytes| u32::from_le_bytes(*bytes))
}

/// Reads a number of 64 bits.
fn long(bytes: &[u8], start: usize) -> Option<u64> {
    bytes_at(bytes, start).map(|bytes| u64::from_le_bytes(*bytes))
}
