//! Keys, as the keyboard, the screen and the terminals name them.

/// The first code that belongs to no character of Unicode.
const FIRST_SPECIAL: u32 = 0x11_0000;

/// The bit for Shift.
const SHIFT: u64 = 1 << 32;
/// The bit for Ctrl.
const CTRL: u64 = 1 << 33;
/// The bit for Alt.
const ALT: u64 = 1 << 34;

/// A key without a character. Its number is the distance to `0x11_0000`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Special {
    /// The arrow up.
    Up,
    /// The arrow down.
    Down,
    /// The arrow to the left.
    Left,
    /// The arrow to the right.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Insert.
    Insert,
    /// Delete, which is not Backspace.
    Delete,
    /// F1.
    F1,
    /// F2.
    F2,
    /// F3.
    F3,
    /// F4.
    F4,
    /// F5.
    F5,
    /// F6.
    F6,
    /// F7.
    F7,
    /// F8.
    F8,
    /// F9.
    F9,
    /// F10.
    F10,
    /// F11.
    F11,
    /// F12.
    F12,
}

impl Special {
    /// All of them, with their numbers.
    const ALL: [(Self, u32); 22] = [
        (Self::Up, 0x01),
        (Self::Down, 0x02),
        (Self::Left, 0x03),
        (Self::Right, 0x04),
        (Self::Home, 0x05),
        (Self::End, 0x06),
        (Self::PageUp, 0x07),
        (Self::PageDown, 0x08),
        (Self::Insert, 0x09),
        (Self::Delete, 0x0a),
        (Self::F1, 0x11),
        (Self::F2, 0x12),
        (Self::F3, 0x13),
        (Self::F4, 0x14),
        (Self::F5, 0x15),
        (Self::F6, 0x16),
        (Self::F7, 0x17),
        (Self::F8, 0x18),
        (Self::F9, 0x19),
        (Self::F10, 0x1a),
        (Self::F11, 0x1b),
        (Self::F12, 0x1c),
    ];
}

/// What a key means, without Shift, Ctrl and Alt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// A character, with Shift and Caps Lock already in it. Backspace is 8, Tab 9, Enter 10
    /// and Escape 27. Never the character 0.
    Character(char),
    /// Any other key.
    Special(Special),
}

/// A key that somebody has pressed, with those that were held down.
///
/// # Examples
/// ```
/// use protocol::keyboard::{Key, KeyCode, Special};
///
/// let copy = Key { ctrl: true, ..Key::new(KeyCode::Character('c')) };
/// assert_eq!(copy.number(), 0x2_0000_0063);
/// assert_eq!(Key::from_number(0x2_0000_0063), Some(copy));
///
/// let up = Key::new(KeyCode::Special(Special::Up));
/// assert_eq!(up.number(), 0x11_0001);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// Which key.
    pub code: KeyCode,
    /// Whether Shift was held down.
    pub shift: bool,
    /// Whether Ctrl was held down.
    pub ctrl: bool,
    /// Whether Alt was held down.
    pub alt: bool,
}

impl Key {
    /// The key alone.
    #[must_use]
    pub const fn new(code: KeyCode) -> Self {
        Self {
            code,
            shift: false,
            ctrl: false,
            alt: false,
        }
    }

    /// Returns the number that goes into a message.
    #[must_use]
    pub fn number(self) -> u64 {
        let code = match self.code {
            KeyCode::Character(character) => u32::from(character),
            KeyCode::Special(special) => {
                let mut all = Special::ALL.iter();
                // The list has all of them, so this never uses the default.
                let number = all.find(|(other, _)| *other == special);
                FIRST_SPECIAL | number.map_or(0, |(_, number)| *number)
            }
        };
        u64::from(code)
            | if self.shift { SHIFT } else { 0 }
            | if self.ctrl { CTRL } else { 0 }
            | if self.alt { ALT } else { 0 }
    }

    /// Undoes [`Key::number`]. Returns `None` for every other number, also for 0.
    #[must_use]
    pub fn from_number(number: u64) -> Option<Self> {
        let code = u32::try_from(number & !(SHIFT | CTRL | ALT)).ok()?;
        let code = match code.checked_sub(FIRST_SPECIAL) {
            Some(special) => {
                let mut all = Special::ALL.iter();
                let (special, _) = all.find(|(_, number)| *number == special)?;
                KeyCode::Special(*special)
            }
            None => KeyCode::Character(char::from_u32(code).filter(|code| *code != '\0')?),
        };
        Some(Self {
            code,
            shift: number & SHIFT != 0,
            ctrl: number & CTRL != 0,
            alt: number & ALT != 0,
        })
    }

    /// Returns the word of an answer that may hold no key.
    pub(crate) fn encode(key: Option<Self>) -> u64 {
        key.map_or(0, Self::number)
    }

    /// Undoes [`Key::encode`]. Returns `None` for a number that is neither 0 nor a key.
    pub(crate) fn decode(number: u64) -> Option<Option<Self>> {
        match number {
            0 => Some(None),
            _ => Self::from_number(number).map(Some),
        }
    }
}
