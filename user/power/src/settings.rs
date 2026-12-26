//! What `init` tells the server when it starts it.

use core::fmt;

use protocol::programs::PowerOff;

/// The settings of the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// How to switch the computer off. `None` if nobody knows it.
    pub power_off: Option<PowerOff>,
}

/// Settings that make no sense. The server goes on without them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    /// There is no setting with this name.
    Unknown(&'a str),
    /// The value is no decimal number.
    WrongValue(&'a str),
    /// The numbers of `off_a`, `off_b` and `command` cannot be right.
    Impossible([u64; 3]),
}

impl fmt::Display for Mistake<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "unknown setting `{word}`"),
            Self::WrongValue(word) => write!(f, "wrong value in `{word}`"),
            Self::Impossible([a, b, command]) => write!(
                f,
                "off_a={a}, off_b={b} and command={command} cannot be right, so nobody can \
                 switch the computer off"
            ),
        }
    }
}

impl Settings {
    /// Reads the words of the start page behind the name of the server. Passes each one that it
    /// ignores to `report`. If a setting comes twice, the last one that is a number counts.
    ///
    /// `off_a=`, `off_b=` and `command=` have the words that
    /// [`power_off`](runtime::root::Root::power_off) returns, as decimal numbers. One that is
    /// missing counts as 0.
    ///
    /// # Examples
    /// ```
    /// use power::Settings;
    ///
    /// let words = ["off_a=1540", "off_b=0", "command=131250"];
    /// let settings = Settings::read(words, |mistake| panic!("{mistake}"));
    /// let power_off = settings.power_off.unwrap();
    /// assert_eq!((power_off.control_a, power_off.kind_a), (0x604, 0));
    /// assert_eq!((power_off.command, power_off.enable), (0xb2, 2));
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut report: impl FnMut(Mistake<'a>),
    ) -> Self {
        let [mut first, mut second, mut command] = [0; 3];
        for word in words {
            let Some((name, value)) = word.split_once('=') else {
                report(Mistake::Unknown(word));
                continue;
            };
            let target = match name {
                "off_a" => &mut first,
                "off_b" => &mut second,
                "command" => &mut command,
                _ => {
                    report(Mistake::Unknown(word));
                    continue;
                }
            };
            match value.parse() {
                Ok(number) => *target = number,
                Err(_) => report(Mistake::WrongValue(word)),
            }
        }
        let power_off = PowerOff::from_words([first, second, command, 0]);
        // Without the first port, nobody knows how, and that is no mistake.
        if power_off.is_none() && first != 0 {
            report(Mistake::Impossible([first, second, command]));
        }
        Self { power_off }
    }
}
