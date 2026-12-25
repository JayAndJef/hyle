//! One place in a grid of characters.

/// The bit for bold.
const BOLD: u8 = 1;
/// The bit for underlined.
const UNDERLINED: u8 = 1 << 1;
/// The bit for exchanging both colours.
const EXCHANGED: u8 = 1 << 2;

/// A character with its look.
///
/// # Examples
/// ```
/// use protocol::screen::Cell;
///
/// let cell = Cell { bold: true, ..Cell::new('é') };
/// assert_eq!(cell.to_bytes(), [0xe9, 0, 0, 0, 7, 0, 1, 0]);
/// assert_eq!(Cell::from_bytes(cell.to_bytes()), Some(cell));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// The character.
    pub character: char,
    /// The number of its colour.
    pub colour: u8,
    /// The number of the colour behind it.
    pub behind: u8,
    /// Whether it is bold.
    pub bold: bool,
    /// Whether it is underlined.
    pub underlined: bool,
    /// Whether both colours are exchanged.
    pub exchanged: bool,
}

impl Cell {
    /// How many bytes a cell has in the buffer.
    pub const SIZE: usize = 8;

    /// The colour of a character if nobody has chosen one.
    pub const COLOUR: u8 = 7;

    /// The colour behind it if nobody has chosen one.
    pub const BEHIND: u8 = 0;

    /// A character with the usual look.
    #[must_use]
    pub const fn new(character: char) -> Self {
        Self {
            character,
            colour: Self::COLOUR,
            behind: Self::BEHIND,
            bold: false,
            underlined: false,
            exchanged: false,
        }
    }

    /// Returns the bytes for the buffer.
    #[must_use]
    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let [a, b, c, d] = u32::from(self.character).to_le_bytes();
        let look = if self.bold { BOLD } else { 0 }
            | if self.underlined { UNDERLINED } else { 0 }
            | if self.exchanged { EXCHANGED } else { 0 };
        [a, b, c, d, self.colour, self.behind, look, 0]
    }

    /// Undoes [`Cell::to_bytes`]. Returns `None` if the number is no character, or if a bit is
    /// set that must be 0.
    #[must_use]
    pub fn from_bytes(bytes: [u8; Self::SIZE]) -> Option<Self> {
        let [a, b, c, d, colour, behind, look, 0] = bytes else {
            return None;
        };
        if look & !(BOLD | UNDERLINED | EXCHANGED) != 0 {
            return None;
        }
        Some(Self {
            character: char::from_u32(u32::from_le_bytes([a, b, c, d]))?,
            colour,
            behind,
            bold: look & BOLD != 0,
            underlined: look & UNDERLINED != 0,
            exchanged: look & EXCHANGED != 0,
        })
    }
}

/// An empty place.
impl Default for Cell {
    fn default() -> Self {
        Self::new(' ')
    }
}
