//! The settings of the user.

use crate::MAX_PROMPT;
use crate::lines::read;
use crate::mistake::{Mistake, Reason};
use crate::number::with_radix;

/// What the user likes, from `/home/settings.conf`. The default is what is built in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct User<'a> {
    /// `keyboard`: which characters the keys have.
    pub layout: Layout,
    /// `font`: the size of the characters.
    pub font: Font,
    /// `colours`: whether text is light or dark.
    pub colours: Colours,
    /// `time-zone`: how many minutes the user is ahead of UTC, from -720 to 840.
    pub time_zone: i16,
    /// `prompt`: what the shell shows before each line, at most [`MAX_PROMPT`] bytes. The shell
    /// replaces `{folder}` itself.
    pub prompt: &'a str,
}

impl Default for User<'_> {
    fn default() -> Self {
        Self {
            layout: Layout::Us,
            font: Font::Auto,
            colours: Colours::Dark,
            time_zone: 0,
            prompt: "{folder}$ ",
        }
    }
}

/// A layout of the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// The American one.
    Us,
    /// The British one.
    Uk,
    /// The German one.
    De,
    /// The French one.
    Fr,
    /// Dvorak, with the most frequent letters in the middle row.
    Dvorak,
    /// Colemak, which moves fewer keys than Dvorak.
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

    /// Returns its name in the file, which is also the value of `layout` on the start page of
    /// the keyboard server.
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

/// The size of the characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Font {
    /// The largest one with at least 100 characters in a row.
    Auto,
    /// 8 × 16 pixels.
    Small,
    /// 12 × 24 pixels.
    Middle,
    /// 16 × 32 pixels.
    Large,
}

impl Font {
    /// All choices.
    pub const ALL: [Self; 4] = [Self::Auto, Self::Small, Self::Middle, Self::Large];

    /// Returns its name in the file.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Small => "8x16",
            Self::Middle => "12x24",
            Self::Large => "16x32",
        }
    }

    /// Returns the height in pixels, which is the value of `font` on the start page of the
    /// screen server. `None` means that this page has no such setting, and the server chooses.
    #[must_use]
    pub const fn height(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Small => Some(16),
            Self::Middle => Some(24),
            Self::Large => Some(32),
        }
    }
}

/// Whether text is light or dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colours {
    /// Light text on black.
    Dark,
    /// Black text on a light ground.
    Light,
}

impl Colours {
    /// Both choices.
    pub const ALL: [Self; 2] = [Self::Dark, Self::Light];

    /// Returns its name in the file, which is also the value of `colours` on the start page of
    /// the screen server.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Reads `/home/settings.conf`. If there is no such file, `User::default()` is right.
///
/// `report` hears of each mistake, in the order of the lines. If a name comes twice, the last
/// one with a right value counts.
///
/// # Examples
/// ```
/// let user = settings::user(b"time-zone = -03:30", |mistake| panic!("{mistake:?}"));
/// assert_eq!(user.time_zone, -210);
/// ```
pub fn user(file: &[u8], mut report: impl FnMut(Mistake)) -> User<'_> {
    let mut user = User::default();
    read(file, &mut report, |_, name, value| {
        match name {
            "keyboard" => {
                let layout = Layout::ALL.into_iter().find(|one| one.name() == value);
                user.layout = layout.ok_or(Reason::WrongValue)?;
            }
            "font" => {
                let font = Font::ALL.into_iter().find(|one| one.name() == value);
                user.font = font.ok_or(Reason::WrongValue)?;
            }
            "colours" => {
                let colours = Colours::ALL.into_iter().find(|one| one.name() == value);
                user.colours = colours.ok_or(Reason::WrongValue)?;
            }
            "time-zone" => user.time_zone = time_zone(value).ok_or(Reason::WrongValue)?,
            "prompt" if value.len() <= MAX_PROMPT => user.prompt = value,
            "prompt" => return Err(Reason::WrongValue),
            _ => return Err(Reason::UnknownName),
        }
        Ok(())
    });
    user
}

/// Reads a difference such as `+05:30`, and returns it in minutes.
fn time_zone(text: &str) -> Option<i16> {
    let (is_behind, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+')?),
    };
    let (hours, minutes) = rest.split_once(':')?;
    let two_digits = |text: &str| {
        let number = with_radix(text, 10).filter(|_| text.len() == 2)?;
        i16::try_from(number).ok()
    };
    let hours = two_digits(hours)?;
    let minutes = two_digits(minutes).filter(|minutes| *minutes < 60)?;
    let ahead = hours.checked_mul(60)?.checked_add(minutes)?;
    let ahead = if is_behind {
        ahead.checked_neg()?
    } else {
        ahead
    };
    (-720..=840).contains(&ahead).then_some(ahead)
}
