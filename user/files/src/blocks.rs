//! What the server needs from a disk: numbered blocks of 4,096 bytes.

/// The size of a block in bytes, as the server `disk` and RedoxFS both have it.
pub const BLOCK: usize = 4096;

/// The most blocks in one call.
pub const MOST: usize = 16;

/// The disk does not work, or nobody answers for it. What was asked can have happened or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// How large a disk is, and what it allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSize {
    /// How many blocks it has.
    pub blocks: u64,
    /// Whether it can be written.
    pub is_writable: bool,
}

/// A disk. [`DiskService`](crate::DiskService) is the real one, and a test has one on paper.
///
/// The bytes in one call are those of 1 to [`MOST`] whole blocks. The caller has checked that
/// the disk has these blocks.
pub trait Blocks {
    /// Returns how large it is.
    ///
    /// # Errors
    /// [`Broken`].
    fn size(&mut self) -> Result<DiskSize, Broken>;

    /// Reads blocks, from the number `first` on.
    ///
    /// # Errors
    /// [`Broken`]. `bytes` can hold anything then.
    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Broken>;

    /// Writes blocks. If the power fails before the next [`flush`](Self::flush) has returned,
    /// each of them can be old, new or a mixture, whatever was written before or after it.
    ///
    /// # Errors
    /// [`Broken`]. The same goes for the blocks then.
    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Broken>;

    /// Makes sure that everything is stored that was written.
    ///
    /// # Errors
    /// [`Broken`], also if something that was written before may be lost. So an implementation
    /// that has lost its connection in between must fail here, or already in `write`.
    fn flush(&mut self) -> Result<(), Broken>;
}
