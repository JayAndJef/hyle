//! What can be wrong in a file.

use core::fmt;

/// Something that does not count, and where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mistake {
    /// The number of the line. The first one is 1. `None` if the whole file is ignored.
    pub line: Option<u32>,
    /// What is wrong.
    pub reason: Reason,
}

/// Why a line or a file does not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The file has more than [`MAX_FILE`](crate::MAX_FILE) bytes.
    FileTooLong,
    /// The file is not UTF-8.
    NotUtf8,
    /// The line has more than [`MAX_LINE`](crate::MAX_LINE) bytes.
    LineTooLong,
    /// The line has no `=`, or something that is no name before it.
    NoSetting,
    /// There is no setting with this name in this file.
    UnknownName,
    /// The value makes no sense for this setting.
    WrongValue,
    /// All shares of the memory together are more than 1.
    TooManyShares,
    /// All amounts of the processor's time together are more than 920 thousandths.
    TooMuchTime,
    /// A program would not have a lower priority than a server that it uses.
    WrongOrder,
    /// An earlier line names another partition for the disk.
    OtherPartition,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::FileTooLong => "the file has more than 65,536 bytes",
            Self::NotUtf8 => "the file is not UTF-8",
            Self::LineTooLong => "the line has more than 1,024 bytes",
            Self::NoSetting => "this is no setting",
            Self::UnknownName => "unknown name",
            Self::WrongValue => "wrong value",
            Self::TooManyShares => "all shares of the memory together are more than 1",
            Self::TooMuchTime => "all amounts of the time together are more than 920 thousandths",
            Self::WrongOrder => "a program needs a lower priority than each server that it uses",
            Self::OtherPartition => "an earlier line names another partition",
        })
    }
}

impl Mistake {
    /// Returns the text for the log, which starts with the name of the file.
    ///
    /// # Examples
    /// ```
    /// use settings::{Mistake, Reason};
    ///
    /// let mistake = Mistake { line: Some(2), reason: Reason::WrongValue };
    /// assert_eq!(mistake.in_file("a.conf").to_string(), "a.conf, line 2: wrong value");
    /// ```
    #[must_use]
    pub const fn in_file(self, file: &str) -> InFile<'_> {
        InFile {
            file,
            mistake: self,
        }
    }
}

/// A [`Mistake`] with the name of its file, to be printed.
#[derive(Clone, Copy, Debug)]
pub struct InFile<'a> {
    /// The name of the file.
    file: &'a str,
    /// What is wrong in it.
    mistake: Mistake,
}

impl fmt::Display for InFile<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.file)?;
        if let Some(line) = self.mistake.line {
            write!(f, ", line {line}")?;
        }
        write!(f, ": {}", self.mistake.reason)
    }
}
