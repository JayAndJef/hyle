//! What `init` tells the program when it starts it.

use core::fmt;

/// The settings of the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The number of its interrupt, from 128 to 175. Without one, it cannot start.
    pub interrupt: Option<u64>,
    /// Its own number, from 1 to 8, for the log.
    pub number: u8,
    /// Whether it only resets the controller, and ends.
    pub reset: bool,
    /// Whether it offers each stick to [`Service::Disks`](crate::Service::Disks) first.
    pub disks: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interrupt: None,
            number: 1,
            reset: false,
            disks: false,
        }
    }
}

/// A word that is no setting. The program warns of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    /// There is no setting with this name.
    Unknown(&'a str),
    /// The value makes no sense. The built-in one counts.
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
    /// Reads the words of the start page behind the name of the program. Passes each one that is
    /// wrong to `report`. If a setting comes twice, the last one counts.
    ///
    /// # Examples
    /// ```
    /// use usb::{Mistake, Settings};
    ///
    /// let mut mistakes = Vec::new();
    /// let words = ["interrupt=130", "number=9", "disks=yes"];
    /// let settings = Settings::read(words, |mistake| mistakes.push(mistake));
    /// let expected = Settings { interrupt: Some(130), number: 1, reset: false, disks: true };
    /// assert_eq!(settings, expected);
    /// assert_eq!(mistakes, [Mistake::WrongValue("number=9")]);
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
                    settings.interrupt = read_number(value, 128, 175);
                    settings.interrupt.is_some()
                }
                Some(("number", value)) => {
                    let number = read_number(value, 1, 8);
                    let number = number.and_then(|number| u8::try_from(number).ok());
                    settings.number = number.unwrap_or(built_in.number);
                    number.is_some()
                }
                Some(("reset", value)) => {
                    settings.reset = value == "yes";
                    matches!(value, "yes" | "no")
                }
                Some(("disks", value)) => {
                    settings.disks = value == "yes";
                    matches!(value, "yes" | "no")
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
}

/// Reads a number that consists only of digits, and is from `first` to `last`.
fn read_number(value: &str, first: u64, last: u64) -> Option<u64> {
    let is_plain = value.bytes().all(|byte| byte.is_ascii_digit());
    let number = value.parse().ok().filter(|_| is_plain);
    number.filter(|number| (first..=last).contains(number))
}
