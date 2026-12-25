//! The settings on the start page.

use alloc::string::String;
use core::fmt;

/// The most bytes that the prompt can have, as in `docs/spec/settings.md`.
const MAX_PROMPT: usize = 100;

/// What stands for the current folder.
const FOLDER: &str = "{folder}";

/// What the words of the start page say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// What the shell shows before each line, with `{folder}` for the current folder.
    prompt: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            prompt: "{folder}$ ".into(),
        }
    }
}

/// A word that the shell does not use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ignored<'a> {
    /// It names no setting of the shell.
    Unknown(&'a str),
    /// Its value makes no sense.
    Senseless(&'a str),
}

impl fmt::Display for Ignored<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "there is no such setting: {word}"),
            Self::Senseless(word) => write!(f, "the value makes no sense: {word}"),
        }
    }
}

impl Settings {
    /// Reads all words, with the name of the shell as the first one. `ignored` hears of each one
    /// that is not used, for the log. If a setting comes twice, the last one with a value that
    /// makes sense counts.
    ///
    /// # Examples
    /// ```
    /// use shell::Settings;
    ///
    /// let settings = Settings::read(["shell", "prompt=[{folder}] "], |word| panic!("{word}"));
    /// assert_eq!(settings.prompt("/home"), "[/home] ");
    /// ```
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut ignored: impl FnMut(Ignored<'a>),
    ) -> Self {
        let mut settings = Self::default();
        for word in words.into_iter().skip(1) {
            match word.split_once('=') {
                Some(("prompt", value)) if value.len() <= MAX_PROMPT => {
                    settings.prompt = value.into();
                }
                Some(("prompt", _)) => ignored(Ignored::Senseless(word)),
                _ => ignored(Ignored::Unknown(word)),
            }
        }
        settings
    }

    /// Returns the prompt in this folder. A `{folder}` in the name of the folder stays as it is.
    #[must_use]
    pub fn prompt(&self, folder: &str) -> String {
        self.prompt.replace(FOLDER, folder)
    }
}
