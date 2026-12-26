//! What the server needs from a disk: numbered blocks of 4,096 bytes, and several requests at
//! the same time.

/// The size of a block in bytes, as the server `disk` and RedoxFS both have it.
pub const BLOCK: usize = 4096;

/// The most blocks in one request.
pub const MOST: usize = 16;

/// How many requests can be in progress. Each one has a place, with a number below this.
pub const PLACES: usize = 8;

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
/// # What the caller promises
/// - A request is for 1 to [`MOST`] whole blocks, and the disk has these blocks.
/// - A place that is taken is used only in [`finish`](Self::finish), and that only for a place
///   that is taken. A place is taken from a begin that has succeeded until `finish`, also if that
///   fails.
/// - **While a block is written, no other request in progress names it.** The disk carries them
///   out in any order. So the result would be random.
///
/// # What an error means for the writes before it
/// If a write fails, or [`flush`](Self::flush) does, everything that was written since the last
/// `flush` can be lost. After a failed read, [`has_lost`](Self::has_lost) says whether that is so.
/// The next `flush` does not have to.
pub trait Blocks {
    /// Returns how large it is.
    ///
    /// # Errors
    /// [`Broken`].
    fn size(&mut self) -> Result<DiskSize, Broken>;

    /// Begins to read `count` blocks at a free place, from the number `first` on.
    ///
    /// # Errors
    /// [`Broken`]. The place is still free then.
    fn begin_read(&mut self, place: usize, first: u64, count: usize) -> Result<(), Broken>;

    /// Begins to write these blocks at a free place. If the power fails before the next
    /// [`flush`](Self::flush) has returned, each of them can be old, new or a mixture, whatever
    /// was written before or after it.
    ///
    /// # Errors
    /// [`Broken`]. The place is still free then, but the same goes for the blocks.
    fn begin_write(&mut self, place: usize, first: u64, bytes: &[u8]) -> Result<(), Broken>;

    /// Waits for the request at a place, and frees it. After a read, its blocks are in `bytes`,
    /// which is as long as they are. After a write, `bytes` is empty.
    ///
    /// # Errors
    /// [`Broken`] if the request has failed. The place is free then too, and `bytes` can hold
    /// anything.
    fn finish(&mut self, place: usize, bytes: &mut [u8]) -> Result<(), Broken>;

    /// Waits for all writes that have begun, and makes sure that they are stored. Their places
    /// stay taken.
    ///
    /// # Errors
    /// [`Broken`], also if any write since the last call has failed. The next call counts only
    /// for what is written from now on.
    fn flush(&mut self) -> Result<(), Broken>;

    /// Returns whether a call since the last question has failed because everything in progress is
    /// lost, together with what was written since the last [`flush`](Self::flush).
    fn has_lost(&mut self) -> bool;
}
