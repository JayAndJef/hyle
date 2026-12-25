//! How many columns a character takes, and what the screen shows for it.
//!
//! The terminal gives every character one column, also those that take two on other systems, and
//! those that join the one before. So this does the same, and the cursor stands where the
//! terminal has it. Only three kinds are special, because the terminal would act on them or
//! ignore them. They never reach it:
//!
//! | Character | Appears as |
//! |---|---|
//! | Tab | Spaces up to the next multiple of 8 |
//! | 0 to 31, and 127 | `^` and a letter, such as `^M` for 13. Both colours are exchanged |
//! | 128 to 159 | Its number, such as `<85>`, also with exchanged colours |

use alloc::vec::Vec;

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
}

/// Returns the column of the next place for a Tab.
const fn next_tab(column: usize) -> usize {
    (column / TAB + 1) * TAB
}

/// Returns how many columns a character takes that starts in this one. It is at least 1.
pub const fn width(character: char, column: usize) -> usize {
    match character {
        '\t' => next_tab(column) - column,
        '\0'..='\x1f' | '\x7f' => 2,
        '\u{80}'..='\u{9f}' => 4,
        _ => 1,
    }
}

/// Adds the cells of a character that starts in this column. There are as many as [`width`] says.
pub fn add_cells(character: char, column: usize, is_marked: bool, cells: &mut Vec<Cell>) {
    let mut add = |character, is_marked| {
        cells.push(Cell {
            character,
            is_marked,
        });
    };
    let number = u32::from(character);
    match character {
        '\t' => (0..width(character, column)).for_each(|_| add(' ', is_marked)),
        '\0'..='\x1f' | '\x7f' => {
            add('^', true);
            // 0 is `@`, 1 is `A`, and 127 is `?`.
            add(char::from_u32(number ^ 0x40).unwrap_or('?'), true);
        }
        '\u{80}'..='\u{9f}' => {
            add('<', true);
            for digit in [number >> 4, number & 0xf] {
                add(char::from_digit(digit, 16).unwrap_or('?'), true);
            }
            add('>', true);
        }
        _ => add(character, is_marked),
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
