//! What `init` tells the server when it starts it.

use core::fmt;

use partitions::{Id, Wanted};
use protocol::usb_devices::MAX_CLIENTS;

use crate::work::End;

/// The settings of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Which partition is meant.
    pub wanted: Wanted,
    /// How many drivers for USB there are, from 1 to 8.
    pub drivers: usize,
}

/// A word that is no setting. The server warns of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    /// There is no setting with this name.
    Unknown(&'a str),
    /// The value makes no sense.
    WrongValue(&'a str),
}

impl fmt::Display for Mistake<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(formatter, "unknown setting `{word}`"),
            Self::WrongValue(word) => write!(formatter, "wrong value in `{word}`"),
        }
    }
}

/// Why the server cannot do anything with its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Useless {
    /// Neither the partition nor the disk has a number.
    NothingNamed,
    /// The number of the partition or of the disk is none. The other one does not count then
    /// either: somebody has meant something else than what is written there.
    WrongNumber,
    /// Nobody has said how many drivers there are.
    NoDrivers,
}

impl Useless {
    /// Returns how the program ends.
    #[must_use]
    pub const fn end(self) -> End {
        match self {
            Self::NothingNamed | Self::WrongNumber => End::NoStick,
            Self::NoDrivers => End::CannotStart,
        }
    }
}

impl fmt::Display for Useless {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NothingNamed => "nobody has said which partition to use",
            Self::WrongNumber => "the number of the partition or the disk is wrong",
            Self::NoDrivers => "nobody has said how many drivers for USB there are",
        })
    }
}

impl Settings {
    /// Reads the words of the start page behind the name of the server. Passes each one that is
    /// wrong to `report`. If a setting comes twice, the last one counts.
    ///
    /// # Errors
    /// Why the server must not start.
    ///
    /// # Examples
    /// ```
    /// use partitions::{Id, Wanted};
    /// use stick_disk::{Mistake, Settings, Useless};
    ///
    /// let id = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
    /// let disk = format!("boot-disk={id}");
    /// let settings = Settings::read(["drivers=2", &disk], |_| {});
    /// let expected = Settings {
    ///     wanted: Wanted::BootDisk(Id::parse(id).unwrap()),
    ///     drivers: 2,
    /// };
    /// assert_eq!(settings, Ok(expected));
    ///
    /// let mut mistakes = Vec::new();
    /// let settings = Settings::read(["drivers=9", &disk], |mistake| mistakes.push(mistake));
    /// assert_eq!(settings, Err(Useless::NoDrivers));
    /// assert_eq!(mistakes, [Mistake::WrongValue("drivers=9")]);
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut report: impl FnMut(Mistake<'a>),
    ) -> Result<Self, Useless> {
        // The outer `None` says that the setting does not occur, and the inner one that its value is
        // wrong.
        let (mut partition, mut disk, mut drivers) = (None, None, None);
        for word in words {
            let is_right = match word.split_once('=') {
                Some(("partition", value)) => partition.insert(Id::parse(value)).is_some(),
                Some(("boot-disk", value)) => disk.insert(Id::parse(value)).is_some(),
                Some(("drivers", value)) => {
                    drivers = read_count(value);
                    drivers.is_some()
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
        let wanted = match (partition, disk) {
            (Some(None), _) | (_, Some(None)) => return Err(Useless::WrongNumber),
            (Some(Some(id)), _) => Wanted::Partition(id),
            (None, Some(Some(id))) => Wanted::BootDisk(id),
            (None, None) => return Err(Useless::NothingNamed),
        };
        let drivers = drivers.ok_or(Useless::NoDrivers)?;
        Ok(Self { wanted, drivers })
    }
}

/// Reads how many drivers there are. The value consists only of digits.
fn read_count(value: &str) -> Option<usize> {
    let is_plain = value.bytes().all(|byte| byte.is_ascii_digit());
    let count = value.parse().ok().filter(|_| is_plain);
    count.filter(|count| (1..=MAX_CLIENTS).contains(count))
}
