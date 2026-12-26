//! How the program ends.

/// Why it ends. The log has the reason already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// `reset=yes` has succeeded. The card does not write to RAM any more.
    Done,
    /// The card is broken, or has not answered in time.
    Broken,
    /// The driver cannot use this card, which does not write to RAM.
    Unusable,
    /// The computer does not give the program what it needs.
    CannotStart,
}

impl End {
    /// Returns the code for the end of the program, as `docs/spec/network-cards.md` lists them.
    #[must_use]
    pub const fn code(self) -> u64 {
        match self {
            Self::Done => 0,
            Self::Broken => 1,
            Self::Unusable => 2,
            Self::CannotStart => 3,
        }
    }
}
