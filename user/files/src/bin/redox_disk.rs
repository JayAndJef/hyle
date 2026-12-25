//! The trait `Disk` of RedoxFS for the disk of the file server.
//!
//! The trait marks its functions as unsafe, although nothing about them is. The library of the
//! server allows no such word, so this stands here, and the tests use the same file.

use core::ops::{Deref, DerefMut};

use files::{Blocks, CachedDisk, RedoxDisk};
use redoxfs::Disk;
use syscall::error::Result;

/// The disk below RedoxFS. [`CachedDisk`] does all the work.
#[derive(Debug)]
pub(crate) struct ServerDisk<B: Blocks>(CachedDisk<B>);

impl<B: Blocks> Deref for ServerDisk<B> {
    type Target = CachedDisk<B>;

    fn deref(&self) -> &CachedDisk<B> {
        &self.0
    }
}

impl<B: Blocks> DerefMut for ServerDisk<B> {
    fn deref_mut(&mut self) -> &mut CachedDisk<B> {
        &mut self.0
    }
}

impl<B: Blocks> RedoxDisk for ServerDisk<B> {
    type Blocks = B;

    fn new(disk: CachedDisk<B>) -> Self {
        Self(disk)
    }
}

impl<B: Blocks> Disk for ServerDisk<B> {
    unsafe fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        self.0.read_at(block, buffer)
    }

    unsafe fn write_at(&mut self, block: u64, buffer: &[u8]) -> Result<usize> {
        self.0.write_at(block, buffer)
    }

    fn size(&mut self) -> Result<u64> {
        self.0.size()
    }
}
