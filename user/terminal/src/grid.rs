//! What is on the terminal: cells, a cursor, a second screen, and lines for scrolling back.
//!
//! It knows nothing of programs and of the screen server. Printed text arrives through
//! [`vte::Perform`], and typed text through [`Grid::echo`].

mod codes;
mod sheet;
#[cfg(test)]
mod tests;

use alloc::collections::TryReserveError;
use core::iter;
use core::mem;
use core::ops::Range;

use protocol::screen::Cell;
use protocol::terminal::MAX_LINE;

pub(crate) use codes::print_bytes;
pub(crate) use sheet::empty_cells;
use sheet::{History, Sheet};

/// Where the next character goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cursor {
    /// Its row.
    row: usize,
    /// Its column.
    column: usize,
    /// Whether the last column is full. The next character then goes to the next row.
    is_behind: bool,
}

/// How many columns each character of the typed line takes. A tab takes 1 to 8, or none at the
/// end of a row.
#[derive(Debug)]
struct Widths {
    /// The numbers. Only those before `count` mean something.
    widths: [u16; MAX_LINE],
    /// How many there are.
    count: usize,
}

/// The contents of the terminal.
#[derive(Debug)]
pub(crate) struct Grid {
    /// How many cells are in a row, at least 1.
    columns: usize,
    /// How many rows there are, at least 1.
    rows: usize,
    /// The screen that can be scrolled back.
    first: Sheet,
    /// The one for programs that use the whole screen.
    second: Sheet,
    /// The cursor and the look of the first screen, as long as the second one is used.
    left: Option<(Cursor, Cell)>,
    /// Lines that have left the first screen.
    history: History,
    /// How many lines somebody has scrolled back.
    back: usize,
    /// The cursor of the screen that is used.
    cursor: Cursor,
    /// Whether the cursor is shown.
    is_cursor_shown: bool,
    /// The look of new characters. Its own character is a space.
    look: Cell,
    /// The typed line, to remove characters from it.
    typed: Widths,
}

impl Grid {
    /// Makes an empty grid. Both screens get their memory now, so nothing can be missing later.
    ///
    /// # Errors
    /// If there is not enough memory.
    pub(crate) fn new(columns: usize, rows: usize) -> Result<Self, TryReserveError> {
        let (columns, rows) = (columns.max(1), rows.max(1));
        Ok(Self {
            columns,
            rows,
            first: Sheet::new(columns, rows)?,
            second: Sheet::new(columns, rows)?,
            left: None,
            history: History::default(),
            back: 0,
            cursor: Cursor::default(),
            is_cursor_shown: true,
            look: Cell::default(),
            typed: Widths {
                widths: [0; MAX_LINE],
                count: 0,
            },
        })
    }

    /// Returns how many cells a row has.
    pub(crate) const fn columns(&self) -> usize {
        self.columns
    }

    /// Returns all cells that a person sees, one row after the other.
    pub(crate) fn view(&self) -> impl Iterator<Item = Cell> {
        (0..self.rows).flat_map(|row| {
            let cells = self.visible_row(row).iter().copied();
            // A line of the history has no empty end.
            cells
                .chain(iter::repeat(Cell::default()))
                .take(self.columns)
        })
    }

    /// Returns a row that a person sees. After scrolling back, these are old lines and then the
    /// first screen, also while a program uses the second one.
    fn visible_row(&self, row: usize) -> &[Cell] {
        if self.back == 0 {
            return self.sheet().row(row);
        }
        let line = self.history.len() - self.back + row;
        match line.checked_sub(self.history.len()) {
            Some(row) => self.first.row(row),
            None => self.history.line(line),
        }
    }

    /// Returns row and column where a person sees the cursor, and whether that is anywhere.
    pub(crate) const fn visible_cursor(&self) -> (usize, usize, bool) {
        let Cursor { row, column, .. } = self.cursor;
        let moved = row + self.back;
        if self.back == 0 {
            (row, column, self.is_cursor_shown)
        } else if moved < self.rows && self.left.is_none() {
            (moved, column, self.is_cursor_shown)
        } else {
            (row, column, false)
        }
    }

    /// Scrolls one screen back, as far as there are lines. The second screen has none.
    pub(crate) fn scroll_back(&mut self) {
        if self.back > 0 || self.left.is_none() {
            self.back = (self.back + self.rows).min(self.history.len());
        }
    }

    /// Scrolls one screen towards the end.
    pub(crate) const fn scroll_forward(&mut self) {
        self.back = self.back.saturating_sub(self.rows);
    }

    /// Shows the end again.
    pub(crate) const fn scroll_to_end(&mut self) {
        self.back = 0;
    }

    /// Shows a typed character, which can be a tab.
    pub(crate) fn echo(&mut self, character: char) {
        let before = self.cursor.column;
        let width = if character == '\t' {
            self.tab();
            self.cursor.column - before
        } else {
            usize::from(self.put(character))
        };
        if let Some(place) = self.typed.widths.get_mut(self.typed.count) {
            *place = u16::try_from(width).unwrap_or(u16::MAX);
            self.typed.count += 1;
        }
    }

    /// Removes the last characters of the typed line from the screen.
    ///
    /// It goes back from the cursor. So if a program has printed in between, some of that goes
    /// instead, as on other systems.
    pub(crate) fn erase(&mut self, count: usize) {
        for _ in 0..count {
            let Some(last) = self.typed.count.checked_sub(1) else {
                return;
            };
            self.typed.count = last;
            for _ in 0..self.typed.widths.get(last).copied().unwrap_or(0) {
                self.erase_cell();
            }
        }
    }

    /// Ends the typed line. With Enter, the cursor goes to the next row.
    pub(crate) fn end_line(&mut self, is_enter: bool) {
        self.typed.count = 0;
        if is_enter {
            self.end_row();
        }
    }

    /// Shows `^C` or `^\`. Within a typed line, it goes together with the character before it.
    pub(crate) fn mark(&mut self, text: &str) {
        let mut width = 0_u16;
        for character in text.chars() {
            width = width.saturating_add(u16::from(self.put(character)));
        }
        let line = self.typed.widths.get_mut(..self.typed.count);
        if let Some(last) = line.and_then(<[u16]>::last_mut) {
            *last = last.saturating_add(width);
        }
    }

    /// Undoes what a program can leave behind that uses the whole screen: it returns to the
    /// first screen, shows the cursor, and takes the normal look.
    pub(crate) fn tidy_up(&mut self) {
        self.leave_second();
        self.is_cursor_shown = true;
        self.look = Cell::default();
    }

    /// Returns the screen that is used.
    const fn sheet(&self) -> &Sheet {
        if self.left.is_some() {
            &self.second
        } else {
            &self.first
        }
    }

    /// Returns the screen that is used, to change it.
    const fn sheet_mut(&mut self) -> &mut Sheet {
        if self.left.is_some() {
            &mut self.second
        } else {
            &mut self.first
        }
    }

    /// Puts a character at the cursor. Returns `false` for one that shows nothing: 0 to 31 and
    /// 127 to 159.
    fn put(&mut self, character: char) -> bool {
        if character.is_control() {
            return false;
        }
        if self.cursor.is_behind {
            self.end_row();
        }
        let Cursor { row, column, .. } = self.cursor;
        let cell = Cell {
            character,
            ..self.look
        };
        if let Some(place) = self.sheet_mut().row_mut(row).get_mut(column) {
            *place = cell;
        }
        if column + 1 < self.columns {
            self.cursor.column += 1;
        } else {
            self.cursor.is_behind = true;
        }
        true
    }

    /// Moves the cursor to the next multiple of 8, but not to the next row.
    fn tab(&mut self) {
        let next = (self.cursor.column / 8 + 1) * 8;
        // Behind the last column, it stays there: otherwise the next character would replace
        // the last one.
        self.cursor.column = next.min(self.columns - 1);
    }

    /// Goes to the start of the next row. In the last one, everything moves up.
    fn end_row(&mut self) {
        self.cursor.column = 0;
        self.cursor.is_behind = false;
        if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
            return;
        }
        if self.left.is_none() {
            self.history.add(self.first.row(0));
            if self.back > 0 {
                // The person goes on seeing the same lines, as long as they exist.
                self.back = (self.back + 1).min(self.history.len());
            }
        }
        self.sheet_mut().move_up();
    }

    /// Moves the cursor to this place, or to the nearest one on the screen.
    fn move_to(&mut self, row: usize, column: usize) {
        self.cursor = Cursor {
            row: row.min(self.rows - 1),
            column: column.min(self.columns - 1),
            is_behind: false,
        };
    }

    /// Goes one cell back, also to the row above, and empties it.
    fn erase_cell(&mut self) {
        let Cursor {
            row,
            column,
            is_behind,
        } = self.cursor;
        match (is_behind, column.checked_sub(1), row.checked_sub(1)) {
            // The last character is where the cursor is.
            (true, _, _) => self.cursor.is_behind = false,
            (false, Some(column), _) => self.cursor.column = column,
            (false, None, Some(row)) => self.move_to(row, self.columns - 1),
            // The character has left the screen.
            (false, None, None) => return,
        }
        let Cursor { row, column, .. } = self.cursor;
        self.clear(row, column..column + 1);
    }

    /// Empties cells of a row. They keep the chosen colour behind, as on other systems.
    fn clear(&mut self, row: usize, columns: Range<usize>) {
        let empty = Cell {
            behind: self.look.behind,
            ..Cell::default()
        };
        if let Some(cells) = self.sheet_mut().row_mut(row).get_mut(columns) {
            cells.fill(empty);
        }
    }

    /// Forgets the lines for scrolling back.
    fn forget_history(&mut self) {
        self.history.clear();
        self.back = 0;
    }

    /// Changes to the second screen, and empties it. The cursor stays where it is.
    fn enter_second(&mut self) {
        self.left.get_or_insert((self.cursor, self.look));
        self.second.clear();
    }

    /// Returns to the first screen, with the cursor and the look that it had.
    fn leave_second(&mut self) {
        if let Some((cursor, look)) = mem::take(&mut self.left) {
            self.cursor = cursor;
            self.look = look;
        }
    }
}
