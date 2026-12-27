//! What the terminal shows, so that only changes are printed.
//!
//! Each request to the terminal costs time, and so does each character. So all of a picture goes
//! out at once, and of each row only the part from the first to the last cell that differs. If
//! nothing differs, nothing is printed.
//!
//! **Such a part never begins or ends within a wide character.** Its second cell is always a space
//! with the same look as the first one. So if the first cells of two pictures are the same, the
//! second ones are too, and a part begins with a whole character in both. The terminal writes the
//! second cell by itself, and that is why it is skipped here. If a part ends with a first cell, the
//! terminal has the space behind it already, or gets it now.
//!
//! If something narrow replaces the first cell, the terminal keeps the space of the second one with
//! its old look. The picture before has the same there.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write as _;

use protocol::terminal::Size;

use crate::session::Picture;
use crate::shape::Cell;

/// What is on the screen.
#[derive(Debug)]
pub struct View {
    /// How many cells a row has.
    columns: usize,
    /// The cells, one row after the other.
    cells: Vec<Cell>,
    /// Row and column of the cursor. `None` if nobody knows.
    cursor: Option<(usize, usize)>,
}

impl View {
    /// Takes over the second screen of the terminal, which is empty.
    #[must_use]
    pub fn begin(size: Size, out: &mut String) -> Self {
        let number = |number: u64| usize::try_from(number).unwrap_or(usize::MAX).max(1);
        let (columns, rows) = (number(size.columns), number(size.rows));
        // The look can still be that of the last program.
        out.push_str("\x1b[?1049h\x1b[m\x1b[2J\x1b[?25h");
        Self {
            columns,
            cells: vec![Cell::EMPTY; columns.saturating_mul(rows)],
            cursor: None,
        }
    }

    /// Returns to the first screen, as it was before.
    pub fn end(out: &mut String) {
        out.push_str("\x1b[m\x1b[?1049l");
    }

    /// Prints what differs from the picture before. `picture` has the size of the screen.
    pub fn show(&mut self, picture: &Picture, out: &mut String) {
        let before = out.len();
        let mut is_marked = false;
        let olds = self.cells.chunks_mut(self.columns);
        for (row, (old, new)) in olds.zip(picture.cells.chunks(self.columns)).enumerate() {
            let differs = |(old, new): (&Cell, &Cell)| old != new;
            let Some(first) = old.iter().zip(new).position(differs) else {
                continue;
            };
            let last = old.iter().zip(new).rposition(differs).unwrap_or(first);
            // Behind this, everything is empty.
            let filled = new.iter().rposition(|cell| *cell != Cell::EMPTY);
            let filled = filled.map_or(0, |last| last + cells_of(new.get(last)));
            // `write!` into a `String` never fails.
            let _ = write!(out, "\x1b[{};{}H", row + 1, first + 1);
            let mut place = first;
            while let Some(cell) = new.get(place)
                && place < filled.min(last + 1)
            {
                mark(&mut is_marked, cell.is_marked, out);
                out.push(cell.character);
                place += cells_of(Some(cell));
            }
            if filled <= last {
                // The row is not full, so the cursor has moved on to the first empty place.
                mark(&mut is_marked, false, out);
                out.push_str("\x1b[K");
            }
            old.copy_from_slice(new);
        }
        mark(&mut is_marked, false, out);
        if out.len() > before || self.cursor != Some(picture.cursor) {
            let (row, column) = picture.cursor;
            let _ = write!(out, "\x1b[{};{}H", row + 1, column + 1);
            self.cursor = Some(picture.cursor);
        }
    }
}

/// Returns how many cells belong to a character that begins in this one.
fn cells_of(first: Option<&Cell>) -> usize {
    if first.is_some_and(|cell| cell.is_wide()) {
        2
    } else {
        1
    }
}

/// Changes whether both colours are exchanged, if they are not right already.
fn mark(is_marked: &mut bool, wanted: bool, out: &mut String) {
    if *is_marked != wanted {
        out.push_str(if wanted { "\x1b[7m" } else { "\x1b[m" });
        *is_marked = wanted;
    }
}
