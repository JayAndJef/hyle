//! What `init` can choose when it starts the server.

use protocol::files::DEFAULT_LIMIT;

/// How many Pages the folders take that always exist and count: the top of the tree and `/home`.
const FIRST_FOLDERS: u64 = 2;

/// The settings of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How many Pages there are for files in RAM.
    pub limit: u64,
    /// How many Pages `/tmp` has.
    pub tmp: u64,
    /// Whether the server uses the disk.
    pub disk: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            limit: DEFAULT_LIMIT,
            tmp: DEFAULT_LIMIT,
            disk: false,
        }
    }
}

/// Why a word is no setting. The server then goes on without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake {
    /// There is no setting with this name.
    Unknown,
    /// The value makes no sense: it is neither `yes` nor `no`, or no number, or too small for
    /// the folders that always exist.
    WrongValue,
}

impl Settings {
    /// Reads words such as `limit=16384`. Passes each one that it ignores to `report`. If a
    /// setting comes twice, the last one counts.
    ///
    /// # Examples
    /// ```
    /// use files::{Mistake, Settings};
    ///
    /// let mut mistakes = Vec::new();
    /// let words = ["limit=16384", "disk=yes", "limit=many", "colour=red"];
    /// let settings = Settings::read(words, |word, mistake| mistakes.push((word, mistake)));
    /// assert_eq!((settings.limit, settings.disk), (16_384, true));
    /// assert_eq!(
    ///     mistakes,
    ///     [("limit=many", Mistake::WrongValue), ("colour=red", Mistake::Unknown)],
    /// );
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut report: impl FnMut(&'a str, Mistake),
    ) -> Self {
        let mut settings = Self::default();
        for word in words {
            match word.split_once('=') {
                Some(("limit", value)) => match number(value) {
                    Some(limit) if limit >= FIRST_FOLDERS => settings.limit = limit,
                    _ => report(word, Mistake::WrongValue),
                },
                Some(("tmp", value)) => match number(value) {
                    // The folder itself takes one.
                    Some(tmp) if tmp > 0 => settings.tmp = tmp,
                    _ => report(word, Mistake::WrongValue),
                },
                Some(("disk", "yes")) => settings.disk = true,
                Some(("disk", "no")) => settings.disk = false,
                Some(("disk", _)) => report(word, Mistake::WrongValue),
                _ => report(word, Mistake::Unknown),
            }
        }
        settings
    }
}

/// Reads a number that consists only of digits.
fn number(text: &str) -> Option<u64> {
    let is_plain = text.bytes().all(|byte| byte.is_ascii_digit());
    is_plain.then(|| text.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;

    #[test]
    fn a_wrong_value_changes_nothing() {
        let limits = ["", "-1", "+9", "9 ", "0x10", "1", "18446744073709551616"];
        let limits = limits.map(|value| std::format!("limit={value}"));
        let rooms = ["", "0", "-1", "9 "].map(|value| std::format!("tmp={value}"));
        let disks = ["", "Yes", "1", "yes "].map(|value| std::format!("disk={value}"));
        for word in limits.into_iter().chain(disks).chain(rooms) {
            let mut mistakes = Vec::new();
            let settings = Settings::read([&*word], |_, mistake| mistakes.push(mistake));
            assert_eq!(settings, Settings::default(), "{word}");
            assert_eq!(mistakes, [Mistake::WrongValue], "{word}");
        }
    }

    #[test]
    fn every_other_word_is_unknown() {
        for word in ["", "limit", "=", "Limit=9", " limit=9", "disk"] {
            let mut mistakes = Vec::new();
            let settings = Settings::read([word], |_, mistake| mistakes.push(mistake));
            assert_eq!(settings, Settings::default(), "{word}");
            assert_eq!(mistakes, [Mistake::Unknown], "{word}");
        }
        let words = ["limit=2", "limit=9", "tmp=1"];
        let settings = Settings::read(words, |word, _| panic!("{word}"));
        assert_eq!((settings.limit, settings.tmp), (9, 1));
        let settings = Settings::read(["disk=yes", "disk=no"], |word, _| panic!("{word}"));
        assert!(!settings.disk);
    }
}
