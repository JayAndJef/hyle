//! The settings on the start page.

use core::fmt;

use protocol::programs::Screen;

use crate::colours::Colours;
use crate::font::FontSize;

/// What the words of the start page say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// The screen. Without one, the server cannot run.
    pub screen: Option<Screen>,
    /// The size of the characters, if somebody has chosen one.
    pub font: Option<FontSize>,
    /// Whether text is light or dark.
    pub colours: Colours,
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
            let is_used = match word.split_once('=') {
                Some(("screen", value)) => {
                    let screen = read_screen(value);
                    settings.screen = screen.or(settings.screen);
                    screen.is_some()
                }
                Some(("font", value)) => {
                    let mut all = FontSize::ALL.into_iter();
                    let height = value.parse().ok();
                    let font = all.find(|font| Some(font.height()) == height);
                    settings.font = font.or(settings.font);
                    font.is_some()
                }
                Some(("colours", value)) => {
                    let mut all = Colours::ALL.into_iter();
                    let colours = all.find(|colours| colours.name() == value);
                    settings.colours = colours.unwrap_or(settings.colours);
                    colours.is_some()
                }
                _ => {
                    ignored(Ignored::Unknown(word));
                    continue;
                }
            };
            if !is_used {
                ignored(Ignored::Senseless(word));
            }
        }
        settings
    }
}

/// Reads four decimal numbers with a comma between two of them.
fn read_screen(value: &str) -> Option<Screen> {
    let mut numbers = value.split(',').map(str::parse);
    let mut next = || numbers.next()?.ok();
    let words = [next()?, next()?, next()?, next()?];
    if numbers.next().is_some() {
        return None;
    }
    Screen::from_words(words)
}
