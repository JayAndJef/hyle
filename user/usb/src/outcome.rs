//! How the program ends.

/// Why it ends. The log has the reason already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// `reset=yes` has succeeded. The controller does not write to RAM any more.
    Done,
    /// The controller has not stopped or not answered in time, says that it is broken, or is gone.
    Broken,
    /// The driver cannot use this controller, and has never switched it on.
    Unusable,
    /// The computer does not give the program what it needs.
    CannotStart,
}

impl End {
    /// Returns the code for the end of the program, as `docs/spec/usb.md` lists them.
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
