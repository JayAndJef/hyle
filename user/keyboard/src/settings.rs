//! The settings on the start page.

use core::fmt;

/// Which characters the keys have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// The American one.
    #[default]
    Us,
    /// The British one.
    Uk,
    /// The German one.
    De,
    /// The French one.
    Fr,
    /// Dvorak, with the American signs.
    Dvorak,
    /// Colemak, with the American signs.
    Colemak,
}

impl Layout {
    /// All layouts.
    pub const ALL: [Self; 6] = [
        Self::Us,
        Self::Uk,
        Self::De,
        Self::Fr,
        Self::Dvorak,
        Self::Colemak,
    ];

    /// Returns its name in the settings.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Us => "us",
            Self::Uk => "uk",
            Self::De => "de",
            Self::Fr => "fr",
            Self::Dvorak => "dvorak",
            Self::Colemak => "colemak",
        }
    }
}

/// What the words of the start page say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Which characters the keys have.
    pub layout: Layout,
}

/// A word that the server does not use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ignored<'a> {
    /// It names no setting of this server.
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
    /// Reads all words, with the name of the server as the first one. `ignored` hears of each
    /// one that is not used, for the log. If a setting comes twice, the last one with a value
    /// that makes sense counts.
    pub fn read<'a>(
        words: impl IntoIterator<Item = &'a str>,
        mut ignored: impl FnMut(Ignored<'a>),
    ) -> Self {
        let mut settings = Self::default();
        for word in words.into_iter().skip(1) {
            match word.split_once('=') {
                Some(("layout", value)) => {
                    match Layout::ALL.into_iter().find(|one| one.name() == value) {
                        Some(layout) => settings.layout = layout,
                        None => ignored(Ignored::Senseless(word)),
                    }
                }
                _ => ignored(Ignored::Unknown(word)),
            }
        }
        settings
    }
}
