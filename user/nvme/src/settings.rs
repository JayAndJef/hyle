//! What `init` tells the server when it starts it.

use core::fmt;

use partitions::{Id, Wanted};

use crate::trouble::Trouble;

/// The settings of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The number of its interrupt, from 128 to 175.
    pub interrupt: u64,
    /// Whether it only resets the disk, and ends.
    pub reset: bool,
    /// Whether it only looks if there is a partition to use, and ends.
    pub look: bool,
    /// The number of the partition to use.
    pub partition: Number,
    /// The number of the disk from which Hyle has started.
    pub boot_disk: Number,
}

/// A setting that names a partition or a disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Number {
    /// The setting does not occur.
    #[default]
    Missing,
    /// Its value is no such number.
    Wrong,
    /// It is this one.
    Is(Id),
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interrupt: 128,
            reset: false,
            look: false,
            partition: Number::Missing,
            boot_disk: Number::Missing,
        }
    }
}

/// A word that is no setting. The server warns of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    /// There is no setting with this name.
    Unknown(&'a str),
    /// The value makes no sense. The built-in one counts, but a wrong number for a partition or a
    /// disk is [`Number::Wrong`].
    WrongValue(&'a str),
}

impl fmt::Display for Mistake<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "unknown setting `{word}`"),
            Self::WrongValue(word) => write!(f, "wrong value in `{word}`"),
        }
    }
}

impl Settings {
    /// Reads the words of the start page behind the name of the server. Passes each one that is
    /// wrong to `report`. If a setting comes twice, the last one counts.
    ///
    /// # Examples
    /// ```
    /// use nvme::{Mistake, Number, Settings};
    /// use partitions::Id;
    ///
    /// let mut mistakes = Vec::new();
    /// let id = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
    /// let words = ["interrupt=130", "look=yes", "reset=maybe", &format!("partition={id}")];
    /// let settings = Settings::read(words, |mistake| mistakes.push(mistake));
    /// let expected = Settings {
    ///     interrupt: 130,
    ///     look: true,
    ///     partition: Number::Is(Id::parse(id).unwrap()),
    ///     ..Settings::default()
    /// };
    /// assert_eq!(settings, expected);
    /// assert_eq!(mistakes, [Mistake::WrongValue("reset=maybe")]);
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut report: impl FnMut(Mistake<'a>),
    ) -> Self {
        let built_in = Self::default();
        let mut settings = built_in;
        for word in words {
            let is_right = match word.split_once('=') {
                Some(("interrupt", value)) => {
                    let number = read_interrupt(value);
                    settings.interrupt = number.unwrap_or(built_in.interrupt);
                    number.is_some()
                }
                Some(("reset", value)) => {
                    settings.reset = value == "yes";
                    matches!(value, "yes" | "no")
                }
                Some(("look", value)) => {
                    settings.look = value == "yes";
                    matches!(value, "yes" | "no")
                }
                Some(("partition", value)) => {
                    settings.partition = read_number(value);
                    settings.partition != Number::Wrong
                }
                Some(("boot-disk", value)) => {
                    settings.boot_disk = read_number(value);
                    settings.boot_disk != Number::Wrong
                }
                _ => {
                    report(Mistake::Unknown(word));
                    continue;
                }
            };
            if !is_right {
                report(Mistake::WrongValue(word));
            }
        }
        settings
    }

    /// Returns which partition is meant.
    ///
    /// # Errors
    /// [`Trouble::WrongNumber`] if one of the two settings is wrong, even if the other one would
    /// count: somebody has meant something else than what is written there.
    /// [`Trouble::NothingNamed`] if there is neither.
    pub const fn wanted(&self) -> Result<Wanted, Trouble> {
        match (self.partition, self.boot_disk) {
            (Number::Wrong, _) | (_, Number::Wrong) => Err(Trouble::WrongNumber),
            (Number::Is(id), _) => Ok(Wanted::Partition(id)),
            (Number::Missing, Number::Is(id)) => Ok(Wanted::BootDisk(id)),
            (Number::Missing, Number::Missing) => Err(Trouble::NothingNamed),
        }
    }
}

/// Reads the number of a partition or a disk.
fn read_number(value: &str) -> Number {
    Id::parse(value).map_or(Number::Wrong, Number::Is)
}

/// Reads the number of an interrupt that is a message. It consists only of digits.
fn read_interrupt(value: &str) -> Option<u64> {
    let is_plain = value.bytes().all(|byte| byte.is_ascii_digit());
    let number = value.parse().ok().filter(|_| is_plain);
    number.filter(|number| (128..=175).contains(number))
}
