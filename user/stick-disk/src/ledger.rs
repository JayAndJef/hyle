//! What the next `flush` has to report.

use stick_common::Era;

/// The writes that can still be lost, and the errors that nobody has heard of.
///
/// **A write is stored for certain only if the cache was stored in the same [`Era`].** If something
/// has happened to the stick in between, its cache can be empty since then. If the stick does not
/// know the command for that, no write is ever stored for certain.
#[derive(Debug)]
pub(crate) struct Ledger {
    /// Whether a write has failed.
    has_failed: bool,
    /// The era of the oldest write that has worked and can still be lost.
    unstored: Option<Era>,
    /// How many errors about earlier commands there were at the last `flush`.
    late_errors: u64,
}

impl Ledger {
    /// Knows no write yet, and all `late_errors` until now.
    pub(crate) const fn new(late_errors: u64) -> Self {
        Self {
            has_failed: false,
            unstored: None,
            late_errors,
        }
    }

    /// Notes how a write has ended, and in which era.
    pub(crate) fn note_write(&mut self, has_worked: bool, era: Era) {
        if has_worked {
            self.unstored.get_or_insert(era);
        } else {
            self.has_failed = true;
        }
    }

    /// Ends a `flush`, and returns whether no write before it has failed or can be lost, apart from
    /// a failure of the `flush` itself. `stores` says whether it has sent the command for the cache.
    /// `era` and `late_errors` are the present ones.
    ///
    /// After a loss, the next `flush` counts only for writes that come later. Without the command,
    /// it counts for the older ones too as long as nothing was lost.
    pub(crate) fn end_flush(&mut self, stores: bool, era: Era, late_errors: u64) -> bool {
        let has_failed = core::mem::take(&mut self.has_failed);
        let is_late = core::mem::replace(&mut self.late_errors, late_errors) != late_errors;
        let is_lost = is_late || self.unstored.is_some_and(|written| written != era);
        if stores || is_lost {
            self.unstored = None;
        }
        !has_failed && !is_lost
    }
}
