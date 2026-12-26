//! The borders of the partition, which no command for blocks may cross.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "a wrong number here can destroy what belongs to other systems"
    )
)]

use partitions::{Partition, Reason, Sectors, Wanted, find};

use crate::command::BLOCK;

/// Sectors in a row: the first one, and how many there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    /// The number of the first sector on the disk.
    pub(crate) first: u64,
    /// How many sectors there are.
    pub(crate) count: u64,
}

/// A partition that Hyle may use, and what it may do there.
///
/// **Whoever has this value has read the table of the partitions,** because
/// [`Borders::find`] is the only way to one. A command that reads or writes blocks, or
/// stores them, cannot be built without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Borders {
    /// The partition.
    partition: Partition,
    /// How many sectors a block has: 8 or 1.
    sectors: u64,
    /// Whether Hyle may write there.
    is_writable: bool,
}

impl Borders {
    /// Reads the table of the disk, and looks for the partition that is meant.
    ///
    /// # Errors
    /// Those of [`partitions::find`].
    pub(crate) fn find<S: Sectors>(
        disk: &mut S,
        wanted: Wanted,
        is_writable: bool,
    ) -> Result<Self, Reason<S::Error>> {
        let sectors = BLOCK.checked_div(disk.sector_size().into());
        let partition = find(disk, wanted)?;
        Ok(Self {
            partition,
            // `find` has refused every other size.
            sectors: sectors.filter(|count| *count > 0).unwrap_or(1),
            is_writable,
        })
    }

    /// The borders of any partition, for a test of the commands.
    #[cfg(test)]
    pub(crate) const fn of(partition: Partition, sectors: u64, is_writable: bool) -> Self {
        Self {
            partition,
            sectors,
            is_writable,
        }
    }

    /// Returns how many blocks the partition has.
    pub(crate) fn blocks(&self) -> u64 {
        let Partition {
            first_sector,
            last_sector,
            ..
        } = self.partition;
        let more = last_sector.checked_sub(first_sector);
        let count = more.and_then(|more| more.checked_add(1));
        count
            .and_then(|count| count.checked_div(self.sectors))
            .unwrap_or(0)
    }

    /// Returns whether Hyle may write there.
    pub(crate) const fn is_writable(&self) -> bool {
        self.is_writable
    }

    /// Returns whether this is the same partition of the same disk, with sectors of the same size.
    /// Whether Hyle may write there can change.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        self.partition == other.partition && self.sectors == other.sectors
    }

    /// Returns where `count` blocks of the partition lie on the disk. `None` if a number is too
    /// large to compute with. This does not check the borders. [`contains`](Self::contains) does.
    pub(crate) fn span(&self, first: u64, count: u64) -> Option<Span> {
        let inside = first.checked_mul(self.sectors)?;
        Some(Span {
            first: self.partition.first_sector.checked_add(inside)?,
            count: count.checked_mul(self.sectors)?,
        })
    }

    /// Returns whether there is at least one sector, and all of them lie in the partition.
    pub(crate) fn contains(&self, span: Span) -> bool {
        let more = span.count.checked_sub(1);
        let last = more.and_then(|more| span.first.checked_add(more));
        last.is_some_and(|last| {
            span.first >= self.partition.first_sector && last <= self.partition.last_sector
        })
    }
}
