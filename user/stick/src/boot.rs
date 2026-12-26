//! The first sector of a file system of the kind FAT, checked.
//!
//! The library checks most of this too. But it does not know how large the place of the file
//! system is, and it accepts a table that is too short. So everything that decides where something
//! lies is checked here first. The fields are those of "FAT File System Specification", version
//! 1.03, by Microsoft.

use stick_common::Trouble;
use stick_common::number::{number_16, number_32};

/// How many bytes an entry of a folder has.
const ENTRY: u64 = 32;

/// With fewer clusters, an entry of the table has 12 bits.
const LEAST_FAT16: u64 = 4_085;

/// With fewer clusters, it has 16 bits, unless the file system has the form of FAT32.
const LEAST_FAT32: u64 = 65_525;

/// The most clusters. Higher numbers mean something else in the table.
const MOST_CLUSTERS: u64 = 0x0fff_fff4;

/// The kinds of FAT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 12 bits for each cluster.
    Fat12,
    /// 16 bits.
    Fat16,
    /// 32 bits.
    Fat32,
}

impl Kind {
    /// Returns the name for the log.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Fat12 => "FAT12",
            Self::Fat16 => "FAT16",
            Self::Fat32 => "FAT32",
        }
    }

    /// Returns which byte of the file system has the marks "not clean" and "a sector is damaged".
    pub(crate) const fn mark(self) -> u64 {
        match self {
            Self::Fat12 | Self::Fat16 => 0x25,
            Self::Fat32 => 0x41,
        }
    }

    /// Returns how many bits the table has for each cluster.
    const fn bits(self) -> u64 {
        match self {
            Self::Fat12 => 12,
            Self::Fat16 => 16,
            Self::Fat32 => 32,
        }
    }
}

/// The numbers of the first sector that say how the file system is divided. A sector of the file
/// system can be another unit than one of the stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Boot {
    /// How many bytes a sector has.
    sector: u64,
    /// How many sectors a cluster has.
    cluster: u64,
    /// How many sectors there are before the first table.
    reserved: u64,
    /// How many copies of the table there are.
    tables: u64,
    /// How many entries the top folder has room for. 0 for FAT32.
    top_entries: u64,
    /// How many sectors there are in all.
    sectors: u64,
    /// How many sectors a table has.
    table: u64,
    /// The first cluster of the top folder, for FAT32.
    top: Option<u64>,
}

/// What a file system is like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Its kind.
    pub(crate) kind: Kind,
    /// How many bytes it has.
    pub(crate) bytes: u64,
}

impl Boot {
    /// Reads the first sector. Returns `None` if no file system of the kind FAT begins with it.
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.get(510..512)? != [0x55, 0xaa] {
            return None;
        }
        let byte = |place: usize| bytes.get(place).copied().map(u64::from);
        let short = |place| number_16(bytes, place).map(u64::from);
        let long = |place| number_32(bytes, place).map(u64::from);
        // A field of 16 bits that is 0 stands in one of 32 bits.
        let either = |first: u64, second: u64| if first == 0 { second } else { first };

        let is_fat32 = short(22)? == 0;
        let boot = Self {
            sector: short(11)?,
            cluster: byte(13)?,
            reserved: short(14)?,
            tables: byte(16)?,
            top_entries: short(17)?,
            sectors: either(short(19)?, long(32)?),
            table: either(short(22)?, long(36)?),
            top: if is_fat32 { Some(long(44)?) } else { None },
        };
        let medium = byte(21)?;
        // NTFS has 0 reserved sectors, and exFAT has 0 for all of these numbers.
        let is_fat = matches!(boot.sector, 512 | 1_024 | 2_048 | 4_096)
            && boot.cluster.is_power_of_two()
            && boot.reserved > 0
            && (1..=2).contains(&boot.tables)
            && (medium == 0xf0 || medium >= 0xf8)
            && boot.sectors > 0
            && boot.table > 0
            && (boot.top_entries == 0) == is_fat32;
        is_fat.then_some(boot)
    }

    /// Checks that all parts fit into the file system, and this into a place with so many bytes.
    ///
    /// # Errors
    /// [`Trouble::Outside`] or [`Trouble::Damaged`].
    pub(crate) fn check(&self, place: u64) -> Result<Shape, Trouble> {
        let shape = self.shape().ok_or(Trouble::Damaged)?;
        if shape.bytes > place {
            return Err(Trouble::Outside);
        }
        Ok(shape)
    }

    /// Computes the shape. `None` if the numbers contradict each other. None of them can overflow,
    /// because they have at most 32 bits here, and only two are ever multiplied.
    fn shape(&self) -> Option<Shape> {
        let top = self.top_entries.checked_mul(ENTRY)?.div_ceil(self.sector);
        let tables = self.tables.checked_mul(self.table)?;
        let before = self.reserved.checked_add(tables)?.checked_add(top)?;
        let data = self.sectors.checked_sub(before)?;
        let clusters = data.checked_div(self.cluster)?;
        let kind = match self.top {
            Some(_) => Kind::Fat32,
            None if clusters < LEAST_FAT16 => Kind::Fat12,
            None if clusters < LEAST_FAT32 => Kind::Fat16,
            None => return None,
        };
        // The first two entries of the table belong to no cluster. So the last cluster has the
        // number `clusters + 1`.
        let numbers = clusters.checked_add(2)?;
        let room = self.table.checked_mul(self.sector)?.checked_mul(8)?;
        let is_right = (1..=MOST_CLUSTERS).contains(&clusters)
            && room.checked_div(kind.bits())? >= numbers
            && self.top.is_none_or(|top| (2..numbers).contains(&top));
        is_right.then_some(Shape {
            kind,
            bytes: self.sectors.checked_mul(self.sector)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A first sector as `mkfs.fat -F 32` writes it for 64 MiB, with a cluster of 1 sector.
    fn fat32() -> [u8; 512] {
        let mut bytes = [0; 512];
        bytes[..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
        bytes[11..13].copy_from_slice(&512_u16.to_le_bytes());
        bytes[13] = 1;
        bytes[14..16].copy_from_slice(&32_u16.to_le_bytes());
        bytes[16] = 2;
        bytes[21] = 0xf8;
        bytes[32..36].copy_from_slice(&131_072_u32.to_le_bytes());
        bytes[36..40].copy_from_slice(&1_009_u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&2_u32.to_le_bytes());
        bytes[510..].copy_from_slice(&[0x55, 0xaa]);
        bytes
    }

    /// Changes some bytes, and returns what comes out for a place of 64 MiB.
    fn with(place: usize, bytes: &[u8]) -> Option<Result<Shape, Trouble>> {
        let mut sector = fat32();
        sector[place..place + bytes.len()].copy_from_slice(bytes);
        Boot::read(&sector).map(|boot| boot.check(64 << 20))
    }

    #[test]
    fn a_right_one_is_accepted() {
        let shape = Shape {
            kind: Kind::Fat32,
            bytes: 64 << 20,
        };
        assert_eq!(with(0, &[]), Some(Ok(shape)));
        // One sector less is too small.
        let boot = Boot::read(&fat32());
        let small = boot.map(|boot| boot.check((64 << 20) - 512));
        assert_eq!(small, Some(Err(Trouble::Outside)));
    }

    #[test]
    fn other_sectors_are_no_file_system() {
        for (place, bytes) in [
            (510, &[0_u8, 0][..]),
            (11, &[0, 0]),
            (11, &[0, 1]),
            (11, &[1, 2]),
            (11, &[0, 0x20]),
            (13, &[0]),
            (13, &[3]),
            (14, &[0, 0]),
            (16, &[0]),
            (16, &[3]),
            (17, &[1, 0]),
            (21, &[0xf7]),
            (32, &[0; 4]),
            (36, &[0; 4]),
        ] {
            assert_eq!(with(place, bytes), None, "{place} {bytes:?}");
        }
        assert_eq!(Boot::read(&[0; 512]), None);
        assert_eq!(Boot::read(&[0; 100]), None);
        assert_eq!(Boot::read(&[0xff; 512]), None);
    }

    #[test]
    fn numbers_that_contradict_each_other_are_refused() {
        for (place, bytes) in [
            // The tables are larger than everything.
            (36, u32::MAX.to_le_bytes()),
            // One table is too short for all clusters.
            (36, 900_u32.to_le_bytes()),
            // The top folder is outside.
            (44, 0_u32.to_le_bytes()),
            (44, 1_u32.to_le_bytes()),
            (44, 200_000_u32.to_le_bytes()),
            // No room for a cluster.
            (32, 2_050_u32.to_le_bytes()),
        ] {
            let result = with(place, &bytes);
            assert_eq!(result, Some(Err(Trouble::Damaged)), "{place} {bytes:?}");
        }
    }
}
