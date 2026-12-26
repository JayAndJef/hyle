//! How long something may take, or has to wait.

/// A time that has begun.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timer {
    /// When it has begun, in millionths of a second.
    since: u64,
    /// How long it is, in millionths of a second.
    length: u64,
}

impl Timer {
    /// Begins now.
    pub(crate) fn new(now: u64, milliseconds: u32) -> Self {
        Self {
            since: now,
            length: u64::from(milliseconds) * 1_000,
        }
    }

    /// Returns when it is over.
    pub(crate) const fn end(self) -> u64 {
        self.since.saturating_add(self.length)
    }

    /// Returns whether it is over.
    pub(crate) const fn is_over(self, now: u64) -> bool {
        self.end() <= now
    }

    /// Begins again, for the full time. That happens when a new clock takes the place of the old
    /// one.
    pub(crate) const fn restart(&mut self, now: u64) {
        self.since = now;
    }
}
