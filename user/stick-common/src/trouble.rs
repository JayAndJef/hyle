//! What can be wrong with a stick, as text for the log.

use core::fmt;

use partitions::Reason;

/// Why a stick cannot be used, or not any more. No text comes from the stick itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It is something else than a disk, such as a printer.
    NoDisk,
    /// It answers nothing when it is asked what it is. The log calls that no disk too.
    NoKind,
    /// It has not become ready in time.
    NotReady,
    /// It is a reader without a card.
    NoCard,
    /// Its sectors have a size that Hyle cannot use.
    SectorSize,
    /// It has more than 2 TiB.
    TooLarge,
    /// It refuses a command without which nothing works.
    Refuses,
    /// A sector cannot be read that is needed to find the file system.
    Unreadable,
    /// Its table of partitions is of the kind GPT, and does not count.
    Table(Reason<()>),
    /// Two of its partitions share sectors.
    Shared,
    /// It has no file system of the kind FAT.
    NoFileSystem,
    /// The partition or the file system is larger than what contains it.
    Outside,
    /// The file system contradicts itself.
    Damaged,
    /// There are errors on the line, also at the second attempt.
    Line,
    /// It does not answer, also at the second attempt.
    NoAnswer,
    /// It refuses to take a command or to say how one has ended.
    Stalls,
    /// It says in a wrong form how a command has ended.
    WrongStatus,
    /// It has lost step with Hyle.
    LostStep,
    /// It cannot be reset.
    NoReset,
    /// Its driver does not answer.
    Driver,
    /// One request of the file server has taken too long.
    Late,
    /// Its card changes again and again.
    Changes,
    /// The server has not enough memory for it.
    Memory,
}

impl Trouble {
    /// Returns whether a device has refused a command in a way that needs a reset. An error on the
    /// line says nothing about the command, and neither does a status that could be of another one.
    #[must_use]
    pub const fn is_refusal(self) -> bool {
        matches!(self, Self::Stalls | Self::LostStep)
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoDisk | Self::NoKind => "it is no disk",
            Self::NotReady => "it does not get ready",
            Self::NoCard => "it has no card",
            Self::SectorSize => "its sectors have none of the sizes 512, 1,024, 2,048 and 4,096",
            Self::TooLarge => "it has more than 2 TiB",
            Self::Refuses => "it refuses a command that it must know",
            Self::Unreadable => "its first sectors cannot be read",
            Self::Table(reason) => return write!(formatter, "it has a wrong table: {reason}"),
            Self::Shared => "two of its partitions share sectors",
            Self::NoFileSystem => "it has no file system of the kind FAT",
            Self::Outside => "its file system or partition is larger than its place",
            Self::Damaged => "its file system is damaged",
            Self::Line => "there are errors on the line",
            Self::NoAnswer => "it does not answer",
            Self::Stalls => "it refuses to talk about commands",
            Self::WrongStatus => "it answers in a wrong form",
            Self::LostStep => "it has lost step",
            Self::NoReset => "it cannot be reset",
            Self::Driver => "its driver does not answer",
            Self::Late => "a request has taken too long",
            Self::Changes => "its card changes again and again",
            Self::Memory => "there is not enough memory for it",
        })
    }
}
