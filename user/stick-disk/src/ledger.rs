//! What the next `flush` has to report.

use stick_common::Era;

/// The writes since the last `flush`, as far as they matter for the next one.
///
/// **A write is stored for certain only if the cache was stored in the same [`Era`].** If something
/// has happened to the stick in between, its cache can be empty since then.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    /// Whether a write has failed.
    has_failed: bool,
    /// The era of the oldest write that has worked.
    unstored: Option<Era>,
}

impl Ledger {
    /// Notes how a write has ended, and in which era.
    pub(crate) fn note_write(&mut self, has_worked: bool, era: Era) {
        if has_worked {
            self.unstored.get_or_insert(era);
        } else {
            self.has_failed = true;
        }
    }

    /// Ends a `flush`, and returns whether everything before it is stored. `is_stored` says whether
    /// the stick has stored its cache, and `era` is the one in which that has ended. The next
    /// `flush` counts only for writes that come later.
    pub(crate) fn end_flush(&mut self, is_stored: bool, era: Era) -> bool {
        let Self {
            has_failed,
            unstored,
        } = core::mem::take(self);
        is_stored && !has_failed && unstored.is_none_or(|written| written == era)
    }
}
