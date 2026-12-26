//! Why Hyle uses no partition of a disk.

use core::fmt;

/// Why there is none. As text, it is meant for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason<E> {
    /// The disk has not returned a sector.
    Read(E),
    /// Its sectors have neither 512 nor 4,096 bytes.
    SectorSize,
    /// It has fewer than two sectors, so there is no room for a table.
    TooSmall,
    /// Sector 0 does not end with `0x55` and `0xaa`.
    NoTable,
    /// No entry in sector 0 says that the disk has a GPT.
    NoGpt,
    /// Sector 0 has entries of the older kind too.
    OlderEntries,
    /// Sector 1 does not begin with `EFI PART`.
    NoHeader,
    /// The header names another version than `0x0001_0000`.
    Version,
    /// The header has fewer than 92 bytes, or more than a sector.
    HeaderSize,
    /// The checksum of the header is wrong.
    HeaderChecksum,
    /// The header names another place than sector 1 as its own.
    HeaderPlace,
    /// The list does not have 1 to 1,024 entries of 128, 256 or 512 bytes.
    ListSize,
    /// The list does not lie between the header and the first usable sector.
    ListPlace,
    /// The checksum of the list is wrong.
    ListChecksum,
    /// The last usable sector is before the first one.
    NothingUsable,
    /// The place of the second header is not on the disk, or there is no room before it for a
    /// second list.
    SecondTable,
    /// The disk is not the one from which Hyle has started.
    OtherDisk,
    /// Nobody knows from which disk Hyle has started: all bytes of its number are 0.
    UnknownDisk,
    /// No partition has the number.
    NotFound,
    /// Several partitions have the number.
    SeveralFound,
    /// The partition with the number does not have the type of Hyle.
    NotMarked,
    /// No partition has the type of Hyle.
    NoneMarked,
    /// Several partitions have the type of Hyle.
    SeveralMarked,
    /// A partition ends before it begins, so nobody knows what it covers.
    Backwards,
    /// The partition is not completely between the first and the last usable sector.
    NotUsable,
    /// The partition shares sectors with another one.
    Shared,
    /// The partition does not begin at a multiple of 4,096 bytes.
    WrongStart,
    /// The partition has fewer than 4,096 bytes.
    NoBlock,
}

impl<E> fmt::Display for Reason<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Read(_) => "the disk does not return its table",
            Self::SectorSize => "its sectors have neither 512 nor 4,096 bytes",
            Self::TooSmall => "it is too small for a table",
            Self::NoTable => "sector 0 has no table",
            Self::NoGpt => "it has no GPT",
            Self::OlderEntries => "sector 0 has partitions of the older kind (MBR)",
            Self::NoHeader => "sector 1 has no header of a GPT",
            Self::Version => "the GPT has an unknown version",
            Self::HeaderSize => "the header of the GPT has a wrong size",
            Self::HeaderChecksum => "the header of the GPT is damaged",
            Self::HeaderPlace => "the header of the GPT belongs somewhere else",
            Self::ListSize => "the list of partitions has a wrong size",
            Self::ListPlace => "the list of partitions is in a wrong place",
            Self::ListChecksum => "the list of partitions is damaged",
            Self::NothingUsable => "the GPT leaves no sectors for partitions",
            Self::SecondTable => "the second GPT is in a wrong place",
            Self::OtherDisk => "Hyle has not started from it",
            Self::UnknownDisk => "nobody knows from which disk Hyle has started",
            Self::NotFound => "no partition has this number",
            Self::SeveralFound => "several partitions have this number",
            Self::NotMarked => "the partition with this number does not have the type of Hyle",
            Self::NoneMarked => "no partition has the type of Hyle",
            Self::SeveralMarked => "several partitions have the type of Hyle",
            Self::Backwards => "a partition ends before it begins",
            Self::NotUsable => "the partition lies outside of what the GPT calls usable",
            Self::Shared => "the partition shares sectors with another one",
            Self::WrongStart => "the partition does not begin at a multiple of 4,096 bytes",
            Self::NoBlock => "the partition has fewer than 4,096 bytes",
        })
    }
}
