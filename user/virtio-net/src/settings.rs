//! What `init` tells the program when it starts it.

use core::fmt;

/// The settings of the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The number of its interrupt, from 128 to 175.
    pub interrupt: u64,
    /// Whether it only resets the card, and ends.
    pub reset: bool,
    /// Whether an IOMMU translates every address that the card uses.
    pub limited: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interrupt: 137,
            reset: false,
            limited: false,
        }
    }
}

/// A word that is no setting. The program goes on without it.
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
    /// Reads the words of the start page behind the name of the program. Passes each one that it
    /// ignores to `report`. If a setting comes twice, the last one counts.
    ///
    /// # Examples
    /// ```
    /// use virtio_net::{Mistake, Settings};
    ///
    /// let mut mistakes = Vec::new();
    /// let words = ["interrupt=130", "limited=yes", "reset=maybe", "colour=red"];
    /// let settings = Settings::read(words, |mistake| mistakes.push(mistake));
    /// assert_eq!(settings, Settings { interrupt: 130, reset: false, limited: true });
    /// assert_eq!(
    ///     mistakes,
    ///     [Mistake::WrongValue("reset=maybe"), Mistake::Unknown("colour=red")],
    /// );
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
                Some(("limited", value)) => {
                    settings.limited = value == "yes";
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

/// Reads the number of an interrupt that is a message. It consists only of digits.
fn read_interrupt(value: &str) -> Option<u64> {
    let is_plain = value.bytes().all(|byte| byte.is_ascii_digit());
    let number = value.parse().ok().filter(|_| is_plain);
    number.filter(|number| (128..=175).contains(number))
}
