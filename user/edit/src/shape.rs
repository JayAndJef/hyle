//! How many columns a character takes, and what the screen shows for it.
//!
//! The terminal gives a character one column or two, and [`protocol::terminal::width`] says which.
//! So the cursor stands where the terminal has it. Three kinds are special, because the terminal
//! would act on them or not show them. They never reach it:
//!
//! | Character | Appears as |
//! |---|---|
//! | Tab | Spaces up to the next multiple of 8 |
//! | 0 to 31, and 127 | `^` and a letter, such as `^M` for 13. Both colours are exchanged |
//! | Any other without a width, such as 128 to 159 and accents that join the character before | Its number, such as `<85>` or `<301>`, also with exchanged colours |
//!
//! **A wide character has two cells,** as in the terminal: the first one has the character, and the
//! second one a space with the same look. Both are always in the same row. Where only one of them
//! would be visible, such as at the edge of the screen, a space stands there instead. [`cut`] takes
//! care of that.

use alloc::vec::Vec;

use protocol::terminal;

/// The distance between two places to which a Tab leads.
const TAB: usize = 8;

/// One place on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// What it shows. The terminal can print it.
    pub character: char,
    /// Whether both colours are exchanged.
    pub is_marked: bool,
}

impl Cell {
    /// Shows nothing.
    pub const EMPTY: Self = Self {
        character: ' ',
        is_marked: false,
    };

    /// Returns whether it is the first half of a wide character.
    pub fn is_wide(self) -> bool {
        terminal::width(self.character) == 2
    }
}

/// Removes all cells behind the first `count`. If that leaves the first half of a wide character at
/// the end, it becomes a space.
pub fn cut(cells: &mut Vec<Cell>, count: usize) {
    cells.truncate(count);
    if let Some(last) = cells.last_mut()
        && last.is_wide()
    {
        last.character = ' ';
    }
}

/// Returns the column of the next place for a Tab.
const fn next_tab(column: usize) -> usize {
    (column / TAB + 1) * TAB
}

/// Returns how many columns a character takes that starts in this one. It is at least 1.
pub fn width(character: char, column: usize) -> usize {
    match character {
        '\t' => next_tab(column) - column,
        '\0'..='\x1f' | '\x7f' => 2,
        _ => match terminal::width(character) {
            0 => digits(character).count() + 2,
            width => width,
        },
    }
}

/// Returns the number of a character in hexadecimal digits.
fn digits(character: char) -> impl Iterator<Item = char> {
    let number = u32::from(character);
    let count = number.checked_ilog(16).unwrap_or(0) + 1;
    let digits = (0..count).rev();
    digits.map(move |place| char::from_digit(number >> (4 * place) & 0xf, 16).unwrap_or('?'))
}

/// Adds the cells of a character that starts in this column. There are as many as [`width`] says.
pub fn add_cells(character: char, column: usize, is_marked: bool, cells: &mut Vec<Cell>) {
    let mut add = |character, is_marked| {
        cells.push(Cell {
            character,
            is_marked,
        });
    };
    match character {
        '\t' => (0..width(character, column)).for_each(|_| add(' ', is_marked)),
        '\0'..='\x1f' | '\x7f' => {
            add('^', true);
            // 0 is `@`, 1 is `A`, and 127 is `?`.
            add(
                char::from_u32(u32::from(character) ^ 0x40).unwrap_or('?'),
                true,
            );
        }
        _ => match terminal::width(character) {
            0 => {
                add('<', true);
                digits(character).for_each(|digit| add(digit, true));
                add('>', true);
            }
            width => {
                add(character, is_marked);
                (1..width).for_each(|_| add(' ', is_marked));
            }
        },
    }
}

/// The columns of a piece of a line. They depend on the column in which it starts, but only up to
/// the first Tab. So two numbers are enough for a piece of any length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Width {
    /// The columns up to the first Tab.
    before: usize,
    /// The columns behind the first Tab, if there is one.
    behind: Option<usize>,
}

impl Width {
    /// Measures a piece without the end of a line.
    pub fn of(piece: &str) -> Self {
        let mut all = Self::default();
        for character in piece.chars() {
            match (&mut all.behind, character) {
                (None, '\t') => all.behind = Some(0),
                (None, _) => all.before += width(character, 0),
                (Some(behind), _) => *behind += width(character, *behind),
            }
        }
        all
    }

    /// Returns the column behind the piece, if it starts in this one.
    pub const fn end(self, column: usize) -> usize {
        let column = column + self.before;
        match self.behind {
            None => column,
            Some(behind) => next_tab(column) + behind,
        }
    }
}
