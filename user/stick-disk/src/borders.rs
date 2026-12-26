//! Finding the partition for `/home`, and its borders, which no write may cross.

use partitions::{Id, Partition, Reason, Sectors, Wanted, find};
use protocol::disk::BLOCK_SIZE;
use stick_common::number::wide;
use stick_common::{
    Attempts, Era, Failed, Line, MOST_RESETS, NotDone, OwnSectors, READY_LIMIT, READY_STEP, Span,
};

/// Where the number of the disk is in the header of a GPT.
const DISK_ID: usize = 56;

/// The sector of that header.
const HEADER: u64 = 1;

/// Each entry in the list of partitions has a multiple of this size.
const ENTRY: usize = 128;

/// Where the number of the partition is in its entry.
const PARTITION_ID: usize = 16;

/// The partition for `/home` on a stick.
///
/// **Whoever has this value has read the table of the partitions,** because [`Borders::find`] is
/// the only way to one, and all rules of `docs/spec/partitions.md` hold. This is the only type in
/// this program with the trait [`OwnSectors`]. So without it, no command that writes can be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Borders {
    /// The partition.
    partition: Partition,
    /// How many bytes a sector has: 512 or 4,096.
    sector_size: u32,
}

/// Why there is no partition for Hyle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotFound {
    /// The table could not be read.
    Failed(Failed),
    /// A rule is broken, or it is another disk.
    Rule {
        /// The rule.
        reason: Reason<()>,
        /// Whether the number that is meant is there.
        is_meant: bool,
    },
    /// The partition is there, but nobody knows how many sectors the stick has. Hyle could not use
    /// all of them.
    TooLarge,
}

impl Borders {
    /// Reads the table, and looks for the partition that is meant. Returns the era too in which all
    /// of it was read. If the era ends meanwhile, this begins anew: the first half could come from
    /// another card than the second one.
    ///
    /// After an error on the line, it resets the stick and tries once more.
    pub(crate) fn find(
        disk: &mut Attempts<impl Line>,
        wanted: Wanted,
    ) -> Result<(Self, Era), NotFound> {
        let mut has_recovered = false;
        let mut starts = 0_u32;
        loop {
            let era = disk.era();
            let mut reader = Reader {
                disk,
                wanted,
                failed: None,
                is_meant: false,
            };
            let result = find(&mut reader, wanted);
            let (failed, is_meant) = (reader.failed, reader.is_meant);
            match failed {
                Some(Failed::Broken(_)) if !has_recovered => {
                    has_recovered = true;
                    disk.recover().map_err(NotFound::Failed)?;
                }
                // Only these say for certain that it makes no sense to go on.
                Some(
                    failed @ (Failed::Broken(_)
                    | Failed::Lost(_)
                    | Failed::Changed
                    | Failed::NoCard),
                ) => return Err(NotFound::Failed(failed)),
                _ if disk.era() != era => {
                    starts = starts.saturating_add(1);
                    if starts > MOST_RESETS {
                        return Err(NotFound::Failed(failed.unwrap_or(Failed::Command)));
                    }
                }
                Some(failed) => return Err(NotFound::Failed(failed)),
                None => {
                    let sector_size = disk.sector_size();
                    let found = result.map(|partition| Self {
                        partition,
                        sector_size,
                    });
                    let found = found.map_err(|reason| NotFound::Rule { reason, is_meant });
                    return found.map(|borders| (borders, era));
                }
            }
        }
    }

    /// Returns how many sectors a block has: 8 or 1.
    fn sectors_of_a_block(&self) -> Option<u64> {
        BLOCK_SIZE.checked_div(self.sector_size.into())
    }

    /// Returns how many blocks the partition has.
    pub(crate) fn blocks(&self) -> u64 {
        let sectors = self.sectors_of_a_block();
        let blocks = sectors.and_then(|sectors| self.count().checked_div(sectors));
        blocks.unwrap_or(0)
    }

    /// Returns where `count` blocks lie on the stick. This does not check the borders.
    /// [`Command::write`](stick_common::Command::write) does.
    pub(crate) fn span(&self, first: u64, count: u64) -> Option<Span> {
        let sectors = self.sectors_of_a_block()?;
        let inside = first.checked_mul(sectors)?;
        Some(Span {
            first: self.partition.first_sector.checked_add(inside)?,
            count: count.checked_mul(sectors)?.try_into().ok()?,
        })
    }
}

impl OwnSectors for Borders {
    fn first(&self) -> u64 {
        self.partition.first_sector
    }

    fn count(&self) -> u64 {
        let Partition {
            first_sector,
            last_sector,
            ..
        } = self.partition;
        let more = last_sector.checked_sub(first_sector);
        more.and_then(|more| more.checked_add(1)).unwrap_or(0)
    }

    fn sector_size(&self) -> u32 {
        self.sector_size
    }
}

/// Reads a stick for the crate `partitions`.
struct Reader<'a, L> {
    /// The stick.
    disk: &'a mut Attempts<L>,
    /// Which number to watch for.
    wanted: Wanted,
    /// Why a sector could not be read. `None` also if the era has ended.
    failed: Option<Failed>,
    /// Whether the number that is meant has occurred at its place.
    is_meant: bool,
}

impl<L: Line> Reader<'_, L> {
    /// Reads sectors. If the stick needs more time, it gets that.
    fn try_read(&mut self, span: Span, bytes: &mut [u8]) -> Result<(), NotDone> {
        let mut until = None;
        loop {
            match self.disk.read(span, bytes) {
                Err(NotDone::GettingReady) => wait_for_ready(self.disk, &mut until)?,
                result => return result,
            }
        }
    }

    /// Notes if the number that is meant is in these sectors. Only the log needs this, so it does
    /// not matter whether the table counts.
    fn watch(&mut self, first: u64, bytes: &[u8]) {
        let is_at = |bytes: &[u8], place: usize, id: Id| {
            let bytes = bytes.get(place..).and_then(<[u8]>::first_chunk);
            bytes == Some(&id.bytes())
        };
        self.is_meant |= match self.wanted {
            Wanted::BootDisk(id) => first == HEADER && is_at(bytes, DISK_ID, id),
            Wanted::Partition(id) => {
                let mut entries = bytes.chunks(ENTRY);
                first > HEADER && entries.any(|entry| is_at(entry, PARTITION_ID, id))
            }
        };
    }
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
        match self.try_read(span, bytes) {
            Ok(()) => {
                self.watch(first, bytes);
                Ok(())
            }
            Err(NotDone::Failed(failed) | NotDone::Unexplained(failed)) => {
                self.failed = Some(failed);
                Err(())
            }
            // The era has ended, which says enough.
            Err(NotDone::Reset | NotDone::Event | NotDone::Earlier(_) | NotDone::GettingReady) => {
                Err(())
            }
        }
    }
}

/// Waits a moment, because the stick needs more time. `until` is when it has had enough of that. It
/// begins with the first call.
pub(crate) fn wait_for_ready(
    disk: &mut Attempts<impl Line>,
    until: &mut Option<u64>,
) -> Result<(), NotDone> {
    let now = disk.line().now();
    if now >= *until.get_or_insert(now.saturating_add(READY_LIMIT)) {
        return Err(NotDone::Failed(Failed::NotReady));
    }
    let paused = disk.line().pause(READY_STEP);
    paused.map_err(|lost| NotDone::Failed(Failed::Lost(lost)))
}
