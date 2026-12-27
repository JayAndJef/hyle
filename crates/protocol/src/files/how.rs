//! What a file is opened for, and what a program may do with files.

/// The bit for reading.
const READ: u64 = 1;
/// The bit for writing.
const WRITE: u64 = 1 << 1;
/// The bit for writing at the end.
const APPEND: u64 = 1 << 2;
/// The bit for making a file that does not exist.
const CREATE: u64 = 1 << 3;
/// The bit for making the file empty.
const EMPTY: u64 = 1 << 4;
/// The bit for failing if the file exists.
const NEW: u64 = 1 << 5;
/// Making a file if it is missing, only to read it.
const READ_OR_MAKE: u64 = READ | CREATE;
/// Making a new file only to read it.
const READ_NEW: u64 = READ | CREATE | NEW;

/// What a file is opened for.
///
/// # Examples
/// ```
/// use protocol::files::{Create, How};
///
/// // What the shell does for `>` and for `>>`.
/// let replace = How::Write {
///     also_read: false,
///     append: false,
///     create: Create::IfMissing,
///     empty: true,
/// };
/// let add = How::Write {
///     also_read: false,
///     append: true,
///     create: Create::IfMissing,
///     empty: false,
/// };
/// assert_eq!((How::Read.number(), replace.number(), add.number()), (1, 26, 14));
/// assert_eq!(How::from_number(14), Some(add));
///
/// // Whoever only reads a file can make it, but not make it empty.
/// let only_read = How::MakeAndRead { must_be_new: false };
/// assert_eq!(How::from_number(9), Some(only_read));
/// assert_eq!(How::from_number(17), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum How {
    /// Only for reading. It must exist.
    Read,
    /// Only for reading, but the file is made if it does not exist.
    MakeAndRead {
        /// It must not exist yet.
        must_be_new: bool,
    },
    /// For writing.
    Write {
        /// Also for reading.
        also_read: bool,
        /// Every write goes to the end of the file.
        append: bool,
        /// Whether to make the file.
        create: Create,
        /// The file loses its old contents.
        empty: bool,
    },
}

/// Whether opening a file makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Create {
    /// It must exist.
    Never,
    /// It is made if it does not exist.
    IfMissing,
    /// It is made, and must not exist yet.
    MustBeNew,
}

impl How {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Read => READ,
            Self::MakeAndRead { must_be_new } => READ | CREATE | if must_be_new { NEW } else { 0 },
            Self::Write {
                also_read,
                append,
                create,
                empty,
            } => {
                let create = match create {
                    Create::Never => 0,
                    Create::IfMissing => CREATE,
                    Create::MustBeNew => CREATE | NEW,
                };
                WRITE
                    | create
                    | if also_read { READ } else { 0 }
                    | if append { APPEND } else { 0 }
                    | if empty { EMPTY } else { 0 }
            }
        }
    }

    /// Undoes [`How::number`]. Returns `None` for every sum that the protocol forbids.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            READ => return Some(Self::Read),
            READ_OR_MAKE => return Some(Self::MakeAndRead { must_be_new: false }),
            READ_NEW => return Some(Self::MakeAndRead { must_be_new: true }),
            _ => {}
        }
        let known = READ | WRITE | APPEND | CREATE | EMPTY | NEW;
        if number & !known != 0 || number & WRITE == 0 {
            return None;
        }
        let create = match (number & CREATE != 0, number & NEW != 0) {
            (false, false) => Create::Never,
            (true, false) => Create::IfMissing,
            (true, true) => Create::MustBeNew,
            (false, true) => return None,
        };
        Some(Self::Write {
            also_read: number & READ != 0,
            append: number & APPEND != 0,
            create,
            empty: number & EMPTY != 0,
        })
    }

    /// Reports whether a program can read from the stream.
    #[must_use]
    pub const fn can_read(self) -> bool {
        matches!(
            self,
            Self::Read
                | Self::MakeAndRead { .. }
                | Self::Write {
                    also_read: true,
                    ..
                }
        )
    }

    /// Returns whether opening makes the file.
    #[must_use]
    pub const fn create(self) -> Create {
        match self {
            Self::Read => Create::Never,
            Self::MakeAndRead { must_be_new: false } => Create::IfMissing,
            Self::MakeAndRead { must_be_new: true } => Create::MustBeNew,
            Self::Write { create, .. } => create,
        }
    }

    /// Reports whether the file loses its old contents.
    #[must_use]
    pub const fn empties(self) -> bool {
        matches!(self, Self::Write { empty: true, .. })
    }

    /// Reports whether a program can write to the stream.
    #[must_use]
    pub const fn can_write(self) -> bool {
        matches!(self, Self::Write { .. })
    }
}

/// What a program may do with the files that it sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rights {
    /// Only reading.
    Read,
    /// Reading and changing.
    ReadWrite,
}

impl Rights {
    /// Returns the number that goes into a message.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::Read => 1,
            Self::ReadWrite => 3,
        }
    }

    /// Undoes [`Rights::number`]. Returns `None` for every other number.
    #[must_use]
    pub const fn from_number(number: u64) -> Option<Self> {
        match number {
            1 => Some(Self::Read),
            3 => Some(Self::ReadWrite),
            _ => None,
        }
    }
}
