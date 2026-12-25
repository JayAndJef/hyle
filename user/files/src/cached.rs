//! The disk below RedoxFS. It keeps copies, and stores everything in the right order.

use core::ops::{Deref, DerefMut};

use redoxfs::{Disk, HEADER_RING};
use syscall::error::{EIO, EROFS, Error, Result};

use crate::blocks::{BLOCK, Blocks, Broken, DiskSize, MOST};
use crate::cache::Cache;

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
/// # What it remembers about failures
/// - After a failed read, it writes nothing more until [`begin`](Self::begin). RedoxFS goes on
///   after some of them, as if a name did not exist.
/// - [`is_unsure`](Self::is_unsure) says whether something was written that is not stored for
///   certain.
#[derive(Debug)]
pub struct CachedDisk<B> {
    /// The disk itself.
    blocks: B,
    /// How large it is.
    size: DiskSize,
    /// Blocks as they are on the disk.
    cache: Cache,
    /// The first of the blocks for headers.
    ring: u64,
    /// Whether a read has failed since the last [`begin`](Self::begin).
    has_failed: bool,
    /// Whether something was written since the last header that is stored for certain.
    is_unsure: bool,
}

impl<B: Blocks> CachedDisk<B> {
    /// Asks how large the disk is, and makes a cache for `places` blocks. The headers are at its start until [`set_ring`] says
    /// something else.
    ///
    /// [`set_ring`]: Self::set_ring
    ///
    /// # Errors
    /// [`Broken`].
    pub fn new(mut blocks: B, places: usize) -> Result<Self, Broken> {
        let size = blocks.size()?;
        Ok(Self {
            blocks,
            size,
            cache: Cache::new(places),
            ring: 0,
            has_failed: false,
            is_unsure: false,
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

    /// Reads blocks that the disk has. Asks the disk only for those that are not in the cache,
    /// for several in a row at once.
    fn read_blocks(&mut self, first: u64, bytes: &mut [u8]) -> core::result::Result<(), Broken> {
        let mut block = first;
        let mut rest = bytes;
        while !rest.is_empty() {
            let missing = (block..)
                .zip(rest.chunks(BLOCK).take(MOST))
                .take_while(|(block, _)| !self.cache.has(*block))
                .count();
            let count = missing.max(1);
            let (now, later) = rest.split_at_mut(rest.len().min(count.saturating_mul(BLOCK)));
            if missing > 0 {
                self.blocks.read(block, now)?;
                for (block, copy) in (block..).zip(now.chunks(BLOCK)) {
                    self.cache.put(block, copy);
                }
            } else if !self.cache.get(block, now) {
                self.blocks.read(block, now)?;
            }
            block = block.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
            rest = later;
        }
        Ok(())
    }

    /// Writes blocks that the disk has.
    fn write_blocks(&mut self, first: u64, bytes: &[u8]) -> core::result::Result<(), Broken> {
        self.is_unsure = true;
        let mut block = first;
        for part in bytes.chunks(MOST.saturating_mul(BLOCK)) {
            self.blocks.write(block, part).inspect_err(|_| {
                // Nobody knows what is there now.
                self.cache.clear();
            })?;
            for copy in part.chunks(BLOCK) {
                self.cache.put(block, copy);
                block = block.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Stores everything that was written.
    fn flush(&mut self) -> core::result::Result<(), Broken> {
        // If it fails, blocks can be lost that the disk had taken already.
        self.blocks.flush().inspect_err(|_| self.cache.clear())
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
    /// `EIO` if the disk does not have them, or cannot read them.
    pub fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        self.check(block, buffer.len())?;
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
