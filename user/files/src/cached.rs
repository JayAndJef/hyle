//! The disk below RedoxFS. It keeps copies, and stores everything in the right order.

use core::ops::{Deref, DerefMut};

use redoxfs::{Disk, HEADER_RING};
use syscall::error::{EIO, EROFS, Error, Result};

use crate::blocks::{BLOCK, Blocks, Broken, DiskSize, MOST};
use crate::cache::Cache;
use crate::requests::{Begun, Kind, Requests};

/// How many blocks a [`Wanted`] can have.
const AT_ONCE: usize = 64;

/// With fewer blocks in the cache, nothing is read ahead. It would be gone before its turn.
const LEAST_FOR_AHEAD: usize = 256;

/// Blocks that somebody waits for.
struct Wanted<'a> {
    /// The number of the first one.
    first: u64,
    /// Where they go: at most [`AT_ONCE`] whole blocks.
    bytes: &'a mut [u8],
    /// Which ones are missing. The lowest bit stands for the first one.
    missing: u64,
    /// Whether one of them cannot be read.
    has_failed: bool,
}

/// Returns the bit in [`Wanted::missing`] for the block with this index.
fn bit(index: usize) -> u64 {
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    1_u64.checked_shl(index).unwrap_or(0)
}

impl<'a> Wanted<'a> {
    /// Nothing has arrived yet.
    fn new(first: u64, bytes: &'a mut [u8]) -> Self {
        let mut blocks = 0..bytes.len() / BLOCK;
        let missing = blocks.try_fold(0, |missing, index| Some(missing | bit(index)));
        Self {
            first,
            bytes,
            missing: missing.unwrap_or(0),
            has_failed: false,
        }
    }

    /// Nobody waits for anything.
    fn nothing() -> Self {
        Self::new(0, &mut [])
    }

    /// Returns the numbers of the blocks that are missing.
    fn missing(&self) -> impl Iterator<Item = u64> + use<> {
        let missing = self.missing;
        let blocks = (self.first..).zip(0..AT_ONCE);
        let blocks = blocks.filter(move |(_, index)| missing & bit(*index) != 0);
        blocks.map(|(block, _)| block)
    }

    /// Notes that a block does not have to come any more.
    fn has_come(&mut self, block: u64) {
        let index = block.checked_sub(self.first);
        let index = index.and_then(|index| usize::try_from(index).ok());
        self.missing &= !index.map_or(0, bit);
    }

    /// Takes a block if somebody waits for it.
    fn take(&mut self, block: u64, copy: &[u8]) {
        if !self.missing().any(|missing| missing == block) {
            return;
        }
        let mut own = (self.first..).zip(self.bytes.chunks_mut(BLOCK));
        if let Some((_, own)) = own.find(|(number, _)| *number == block)
            && own.len() == copy.len()
        {
            own.copy_from_slice(copy);
            self.has_come(block);
        }
    }
}

/// A disk with a cache, on which RedoxFS keeps its blocks.
///
/// **RedoxFS never asks for a flush,** so this does it. The library writes all new blocks of a
/// change to unused places, and then one header that points to them. So everything before a
/// header must be stored before it, and the header before anybody hears that the change is done:
///
/// ```text
/// blocks … ── flush ── header ── flush ── answer
/// ```
///
/// # Several requests at the same time
/// - **A write is only begun.** The `flush` before the header waits for all of them, and says
///   whether one has failed.
/// - **A long read** is begun in several pieces, and then this waits for all of them.
/// - **Reading ahead** is only begun. Its blocks go to the cache when somebody waits for them,
///   or when their place is needed. If it fails, nobody hears of it, and the blocks are read
///   once more when somebody wants them.
///
/// The disk has no order for requests in progress. So before this begins one, it finishes each
/// other one for the same block, if one of the two is a write.
///
/// # What it remembers about failures
/// - After a failed read, it writes nothing more until [`begin`](Self::begin). RedoxFS goes on
///   after some of them, as if a name did not exist.
/// - After a failed write, it first finishes everything in progress. An old write could
///   otherwise replace a block that is written later.
/// - [`is_unsure`](Self::is_unsure) says whether something was written that is not stored for
///   certain.
#[derive(Debug)]
pub struct CachedDisk<B> {
    /// The disk itself, and what is in progress there.
    requests: Requests<B>,
    /// How large it is.
    size: DiskSize,
    /// Blocks as they are on the disk, or will be when the writes in progress have ended.
    cache: Cache,
    /// The first of the blocks for headers.
    ring: u64,
    /// Whether a read has failed since the last [`begin`](Self::begin).
    has_failed: bool,
    /// Whether something was written since the last header that is stored for certain.
    is_unsure: bool,
    /// Whether something that was written since the last flush can be lost, and nobody has heard of
    /// it yet.
    has_lost: bool,
    /// Whether [`read_at`](Self::read_at) only begins to read.
    is_ahead: bool,
}

impl<B: Blocks> CachedDisk<B> {
    /// Asks how large the disk is, and makes a cache for `places` blocks. The headers are at its start until [`set_ring`] says
    /// something else.
    ///
    /// [`set_ring`]: Self::set_ring
    ///
    /// # Errors
    /// [`Broken`].
    pub fn new(blocks: B, places: usize) -> Result<Self, Broken> {
        let mut requests = Requests::new(blocks);
        let size = requests.size()?;
        Ok(Self {
            requests,
            size,
            cache: Cache::new(places),
            ring: 0,
            has_failed: false,
            is_unsure: false,
            has_lost: false,
            is_ahead: false,
        })
    }

    /// Returns how large the disk is.
    pub(crate) const fn disk_size(&self) -> DiskSize {
        self.size
    }

    /// Says where the headers are: in 256 blocks from this one on.
    pub(crate) const fn set_ring(&mut self, first: u64) {
        self.ring = first;
    }

    /// Forgets the failures of what was tried before.
    pub(crate) const fn begin(&mut self) {
        self.has_failed = false;
        self.is_unsure = false;
    }

    /// Returns whether a read has failed since [`begin`](Self::begin).
    pub(crate) const fn has_failed(&self) -> bool {
        self.has_failed
    }

    /// Returns whether something was written since [`begin`](Self::begin), and no header after
    /// it is stored for certain.
    pub(crate) const fn is_unsure(&self) -> bool {
        self.is_unsure
    }

    /// Checks that the disk has these blocks. A damaged file system can ask for others.
    fn check(&self, first: u64, bytes: usize) -> Result<()> {
        let count = u64::try_from(bytes / BLOCK).ok();
        let end = count.and_then(|count| first.checked_add(count));
        let fits = end.is_some_and(|end| end <= self.size.blocks);
        let is_whole = bytes.is_multiple_of(BLOCK);
        (fits && is_whole).then_some(()).ok_or(Error::new(EIO))
    }

    /// Copies blocks out, before RedoxFS knows the disk.
    ///
    /// # Errors
    /// [`Broken`], also if the disk does not have them.
    pub(crate) fn copy(
        &mut self,
        first: u64,
        bytes: &mut [u8],
    ) -> core::result::Result<(), Broken> {
        self.check(first, bytes.len()).map_err(|_| Broken)?;
        self.read_blocks(first, bytes)
    }

    /// Finishes the request at a place that is taken. The blocks of a read go to the cache, and
    /// to `wanted`.
    fn finish(&mut self, place: usize, begun: Begun, wanted: &mut Wanted<'_>) {
        if let Ok(bytes) = self.requests.finish(place) {
            for (block, copy) in (begun.first..).zip(bytes.chunks(BLOCK)) {
                self.cache.put(block, copy);
                wanted.take(block, copy);
            }
        } else {
            self.has_lost |= begun.kind == Kind::Write || self.requests.has_lost();
            // After a failed write, nobody knows what a read would bring.
            wanted.has_failed |= begun.kind != Kind::Ahead;
        }
    }

    /// Returns a free place. If there is none, the oldest request has to end first.
    fn take_place(&mut self, wanted: &mut Wanted<'_>) -> core::result::Result<usize, Broken> {
        if let Some(place) = self.requests.free() {
            return Ok(place);
        }
        let (place, begun) = self.requests.all().next().ok_or(Broken)?;
        self.finish(place, begun, wanted);
        Ok(place)
    }

    /// Returns the first blocks in a row that are missing in `wanted` and not on their way:
    /// their first number, and how many there are.
    fn next_row(&self, wanted: &Wanted<'_>) -> Option<(u64, usize)> {
        let missing = wanted.missing();
        let mut missing = missing.filter(|block| self.requests.at(*block, 1).is_none());
        let first = missing.next()?;
        let next = (first..).skip(1).zip(missing);
        let more = next.take_while(|(expected, block)| expected == block);
        let more = more.take(MOST.saturating_sub(1)).count();
        Some((first, more.saturating_add(1)))
    }

    /// Begins to read all blocks that are missing in `wanted` and not on their way.
    fn begin_missing(
        &mut self,
        wanted: &mut Wanted<'_>,
        kind: Kind,
    ) -> core::result::Result<(), Broken> {
        while self.next_row(wanted).is_some() {
            let place = self.take_place(wanted)?;
            // What has ended for this place can have brought some of them.
            let Some((first, count)) = self.next_row(wanted) else {
                break;
            };
            let result = self.requests.begin_read(place, first, count, kind);
            if result.is_err() {
                self.has_lost |= self.requests.has_lost();
                return result;
            }
        }
        Ok(())
    }

    /// Reads blocks that the disk has. Asks the disk only for those that are not in the cache.
    fn read_blocks(&mut self, first: u64, bytes: &mut [u8]) -> core::result::Result<(), Broken> {
        let mut block = first;
        for part in bytes.chunks_mut(AT_ONCE.saturating_mul(BLOCK)) {
            let count = u64::try_from(part.len() / BLOCK).unwrap_or(u64::MAX);
            self.read_part(&mut Wanted::new(block, part))?;
            block = block.saturating_add(count);
        }
        Ok(())
    }

    /// Does the same with at most [`AT_ONCE`] blocks.
    fn read_part(&mut self, wanted: &mut Wanted<'_>) -> core::result::Result<(), Broken> {
        // This comes first, before new blocks can drive these out of the cache.
        for block in wanted.missing() {
            let mut own = (wanted.first..).zip(wanted.bytes.chunks_mut(BLOCK));
            if let Some((_, copy)) = own.find(|(number, _)| *number == block)
                && self.cache.get(block, copy)
            {
                wanted.has_come(block);
            }
        }
        // It takes two rounds if something was read ahead, and that has failed.
        while wanted.missing != 0 {
            for block in wanted.missing() {
                // A small cache can have lost a block that is still being written.
                while let Some((place, begun)) = self.requests.at(block, 1)
                    && begun.kind == Kind::Write
                {
                    self.finish(place, begun, wanted);
                }
            }
            let result = self.begin_missing(wanted, Kind::Read);
            // Also after a failure, so that no such request outlasts this function.
            for (place, begun) in self.requests.all() {
                let is_wanted = wanted.missing().any(|block| begun.touches(block, 1));
                if begun.kind == Kind::Read || (begun.kind == Kind::Ahead && is_wanted) {
                    self.finish(place, begun, wanted);
                }
            }
            result?;
            if wanted.has_failed {
                return Err(Broken);
            }
        }
        Ok(())
    }

    /// Lets [`read_at`](Self::read_at) only begin to read, and never wait, until this is called
    /// with `false`. A small cache has no room for that, and then this does nothing.
    pub(crate) const fn look_ahead(&mut self, is_on: bool) {
        self.is_ahead = is_on && self.cache.room() >= LEAST_FOR_AHEAD;
    }

    /// Returns whether [`read_at`](Self::read_at) only begins to read. That also ends when the
    /// disk fails.
    pub(crate) const fn is_ahead(&self) -> bool {
        self.is_ahead
    }

    /// Copies one block from the cache, or begins to read what is missing.
    ///
    /// # Errors
    /// `EIO`, so that the library stops here, unless there is the one block. Several blocks
    /// always are the contents of a file, and nobody wants to see them yet.
    fn read_ahead(&mut self, first: u64, buffer: &mut [u8]) -> Result<()> {
        if buffer.len() == BLOCK && self.cache.get(first, buffer) {
            return Ok(());
        }
        let mut block = first;
        for part in buffer.chunks_mut(AT_ONCE.saturating_mul(BLOCK)) {
            let mut wanted = Wanted::new(block, part);
            for known in wanted.missing().filter(|block| self.cache.has(*block)) {
                wanted.has_come(known);
            }
            if self.begin_missing(&mut wanted, Kind::Ahead).is_err() {
                self.is_ahead = false;
                break;
            }
            block = (block..).nth(AT_ONCE).unwrap_or(block);
        }
        Err(Error::new(EIO))
    }

    /// Begins to write blocks that the disk has.
    fn write_blocks(&mut self, first: u64, bytes: &[u8]) -> core::result::Result<(), Broken> {
        self.is_unsure = true;
        let mut block = first;
        for part in bytes.chunks(MOST.saturating_mul(BLOCK)) {
            let nobody = &mut Wanted::nothing();
            while let Some((place, begun)) = self.requests.at(block, part.len() / BLOCK) {
                self.finish(place, begun, nobody);
            }
            let place = self.take_place(nobody)?;
            if self.has_lost {
                return Err(self.give_up(true));
            }
            if self.requests.begin_write(place, block, part).is_err() {
                return Err(self.give_up(true));
            }
            for copy in part.chunks(BLOCK) {
                self.cache.put(block, copy);
                block = block.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Clears up when a write can be lost. After that, nothing is in progress, and the next
    /// flush counts only for what is written from now on.
    fn give_up(&mut self, needs_flush: bool) -> Broken {
        for (place, _) in self.requests.all() {
            // What a read brings now can be gone from the disk already.
            let _ = self.requests.finish(place);
        }
        if needs_flush {
            // The disk still has to report the failure. Otherwise it would do so when the next
            // change is made.
            let _ = self.requests.flush();
        }
        self.cache.clear();
        // The calls before can say it once more.
        let _ = self.requests.has_lost();
        self.has_lost = false;
        Broken
    }

    /// Waits for everything that was written, and stores it.
    fn flush(&mut self) -> core::result::Result<(), Broken> {
        if self.has_lost {
            return Err(self.give_up(true));
        }
        // If it fails, blocks can be lost that the disk had taken already.
        if self.requests.flush().is_err() {
            return Err(self.give_up(false));
        }
        for (place, begun) in self.requests.all() {
            if begun.kind == Kind::Write {
                self.finish(place, begun, &mut Wanted::nothing());
            }
        }
        if self.has_lost {
            return Err(self.give_up(true));
        }
        Ok(())
    }

    /// Stores everything, then this header, and returns when that is stored too.
    ///
    /// # Errors
    /// [`Broken`]. The header can be on the disk or not. Everything before it is there if it is.
    pub(crate) fn write_header(
        &mut self,
        block: u64,
        header: &[u8],
    ) -> core::result::Result<(), Broken> {
        self.is_unsure = true;
        self.flush()?;
        self.write_blocks(block, header)?;
        self.flush()?;
        self.is_unsure = false;
        Ok(())
    }
}

/// What the trait [`Disk`] of the library asks for.
impl<B: Blocks> CachedDisk<B> {
    /// Reads blocks for the library. Returns how many bytes that are.
    ///
    /// # Errors
    /// `EIO` if the disk does not have them, or cannot read them. While the server only looks
    /// ahead, also if they are not in the cache.
    pub fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        self.check(block, buffer.len())?;
        if self.is_ahead {
            self.read_ahead(block, buffer)?;
            return Ok(buffer.len());
        }
        self.read_blocks(block, buffer).map_err(|Broken| {
            self.has_failed = true;
            Error::new(EIO)
        })?;
        Ok(buffer.len())
    }

    /// Writes blocks for the library. Returns how many bytes that are.
    ///
    /// # Errors
    /// `EROFS` if the disk can only be read. `EIO` if it does not have the blocks, if it cannot
    /// write them, or if a read has failed in the same transaction.
    pub fn write_at(&mut self, block: u64, buffer: &[u8]) -> Result<usize> {
        self.check(block, buffer.len())?;
        if !self.size.is_writable {
            return Err(Error::new(EROFS));
        }
        if self.has_failed {
            return Err(Error::new(EIO));
        }
        let is_header = block
            .checked_sub(self.ring)
            .is_some_and(|place| place < HEADER_RING);
        let result = if is_header {
            self.write_header(block, buffer)
        } else {
            self.write_blocks(block, buffer)
        };
        result.map_err(|Broken| Error::new(EIO))?;
        Ok(buffer.len())
    }

    /// Returns the size of the disk in bytes.
    ///
    /// # Errors
    /// `EIO` if there is no such number.
    pub fn size(&self) -> Result<u64> {
        let bytes = self.size.blocks.checked_mul(redoxfs::BLOCK_SIZE);
        bytes.ok_or(Error::new(EIO))
    }
}

/// A [`CachedDisk`] with the trait [`Disk`] of the library, which passes each call on.
///
/// The functions of that trait are marked as unsafe, "to discourage use". This library has no
/// unsafe code, so the program brings the type: see `src/bin/redox_disk.rs`.
pub trait RedoxDisk: Disk + Deref<Target = CachedDisk<Self::Blocks>> + DerefMut {
    /// The disk below the cache.
    type Blocks: Blocks;

    /// Adds the trait to a disk.
    fn new(disk: CachedDisk<Self::Blocks>) -> Self;
}
