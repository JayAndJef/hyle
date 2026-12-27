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
use core::str;

use protocol::screen::Cell;
use protocol::terminal::MAX_LINE;

pub(crate) use codes::print_bytes;
use protocol::terminal::width;
pub(crate) use sheet::empty_cells;
use sheet::{History, Sheet};

use crate::bytes::Bytes;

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

/// The rows that move when the cursor goes on after the last one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    /// The first one.
    first: usize,
    /// The last one, which is never before the first.
    last: usize,
}

impl Region {
    /// Returns all rows from the first to the last one.
    const fn rows(self) -> Range<usize> {
        self.first..self.last + 1
    }
}

/// By how many cells each character of the typed line has moved the cursor. A tab takes 1 to 8, or
/// none at the end of a row. A wide character takes 2, or 3 if it did not fit into the last column.
/// One that is not shown takes none.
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
    /// Whether a character behind the last column goes to the next row. Otherwise it replaces the
    /// last one.
    goes_on: bool,
    /// The look of new characters. Its own character is a space.
    look: Cell,
    /// The rows that move.
    region: Region,
    /// The cursor and the look that a program wants to return to.
    saved: Option<(Cursor, Cell)>,
    /// What the terminal answers to the last code, until somebody [takes](Self::take_answer) it.
    answer: Option<Bytes>,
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
            goes_on: true,
            look: Cell::default(),
            region: Region {
                first: 0,
                last: rows - 1,
            },
            saved: None,
            answer: None,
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

    /// Returns the answer to a code that was printed a moment ago, once.
    pub(crate) const fn take_answer(&mut self) -> Option<Bytes> {
        self.answer.take()
    }

    /// Shows a typed character of a line, which can be a tab.
    pub(crate) fn echo(&mut self, character: char) {
        let before = self.cursor.column;
        let width = match character {
            '\t' => {
                self.tab();
                self.cursor.column - before
            }
            // Enter and Ctrl+C, if the mode makes characters of them.
            '\r' | '\u{3}' => self.put_control(character),
            _ => self.put(character),
        };
        self.note_typed(width);
    }

    /// Notes a typed character of a line that is not shown.
    pub(crate) fn hide(&mut self) {
        self.note_typed(0);
    }

    /// Notes by how many cells a typed character has moved the cursor.
    fn note_typed(&mut self, width: usize) {
        if let Some(place) = self.typed.widths.get_mut(self.typed.count) {
            *place = u16::try_from(width).unwrap_or(u16::MAX);
            self.typed.count += 1;
        }
    }

    /// Shows what was typed while the terminal reads as bytes. Nothing removes it later.
    pub(crate) fn echo_bytes(&mut self, bytes: &[u8]) {
        for character in str::from_utf8(bytes).unwrap_or_default().chars() {
            match character {
                '\n' | '\r' => self.end_row(),
                '\0'..' ' | '\u{7f}' => {
                    self.put_control(character);
                }
                _ => {
                    self.put(character);
                }
            }
        }
    }

    /// Shows a character below 32 as `^` and a letter, and 127 as `^?`. Returns the same as
    /// [`put`](Self::put).
    fn put_control(&mut self, character: char) -> usize {
        let letter = u8::try_from(character).map_or(character, |byte| char::from(byte ^ 64));
        self.put('^') + self.put(letter)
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

    /// Forgets the last characters of the typed line, but leaves them on the screen.
    pub(crate) const fn skip(&mut self, count: usize) {
        self.typed.count = self.typed.count.saturating_sub(count);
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
        let width: usize = text.chars().map(|character| self.put(character)).sum();
        let width = u16::try_from(width).unwrap_or(u16::MAX);
        let line = self.typed.widths.get_mut(..self.typed.count);
        if let Some(last) = line.and_then(<[u16]>::last_mut) {
            *last = last.saturating_add(width);
        }
    }

    /// Returns to the normal state of the page. So it undoes what a program can leave behind that
    /// uses the whole screen. The text of the first screen and the cursor there stay.
    pub(crate) fn tidy_up(&mut self) {
        self.leave_second();
        self.is_cursor_shown = true;
        self.goes_on = true;
        self.look = Cell::default();
        self.region = self.whole();
        self.saved = None;
    }

    /// Returns the region that has all rows.
    const fn whole(&self) -> Region {
        Region {
            first: 0,
            last: self.rows - 1,
        }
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

    /// Puts a character at the cursor. Returns by how many cells the cursor has moved, with those
    /// that it has skipped. That is 0 for a character without a width, which is not shown.
    fn put(&mut self, character: char) -> usize {
        let width = width(character);
        // The second one never fits. No real screen is so narrow.
        if width == 0 || width > self.columns {
            return 0;
        }
        let mut skipped = 0;
        if self.cursor.is_behind && self.goes_on {
            self.end_row();
        } else if self.cursor.column + width > self.columns {
            // A wide one in the last column.
            if !self.goes_on {
                return 0;
            }
            skipped = 1;
            self.end_row();
        }
        let Cursor { row, column, .. } = self.cursor;
        let look = self.look;
        self.split(row, column);
        let cells = self.sheet_mut().row_mut(row);
        if let Some([first, rest @ ..]) = cells.get_mut(column..column + width) {
            *first = Cell { character, ..look };
            // The font has no wide ones, so the second column of one stays empty.
            rest.fill(look);
        }
        let next = column + width;
        self.cursor.is_behind = next >= self.columns && self.goes_on;
        self.cursor.column = next.min(self.columns - 1);
        if self.cursor.is_behind {
            skipped + width
        } else {
            skipped + self.cursor.column - column
        }
    }

    /// Prepares a change of the cells from this column on. If it is the second half of a wide
    /// character, the first half becomes a space. The second half is always a space already, so
    /// the other way round, nothing has to be done.
    fn split(&mut self, row: usize, column: usize) {
        let before = column.checked_sub(1);
        let sheet = self.sheet();
        let first = before.and_then(|before| sheet.row(row).get(before));
        if first.is_some_and(|cell| width(cell.character) == 2)
            && let Some(first) =
                before.and_then(|before| self.sheet_mut().row_mut(row).get_mut(before))
        {
            first.character = ' ';
        }
    }

    /// Moves the cursor to the next multiple of 8, but not to the next row.
    fn tab(&mut self) {
        let next = (self.cursor.column / 8 + 1) * 8;
        // Behind the last column, it stays there: otherwise the next character would replace
        // the last one.
        self.cursor.column = next.min(self.columns - 1);
    }

    /// Goes to the start of the next row.
    fn end_row(&mut self) {
        self.cursor.column = 0;
        self.row_down();
    }

    /// Goes one row down. In the last row of the region, the region moves up instead. In the last
    /// row of the screen below it, nothing moves.
    fn row_down(&mut self) {
        self.cursor.is_behind = false;
        if self.cursor.row == self.region.last {
            self.move_up(1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    /// Goes one row up. In the first row of the region, the region moves down instead.
    fn row_up(&mut self) {
        self.cursor.is_behind = false;
        if self.cursor.row == self.region.first {
            self.move_down(1);
        } else {
            self.cursor.row = self.cursor.row.saturating_sub(1);
        }
    }

    /// Moves the region up. What leaves the first screen can be scrolled back, unless some rows
    /// stay where they are.
    fn move_up(&mut self, count: usize) {
        let rows = self.region.rows();
        if self.left.is_none() && self.region == self.whole() {
            for row in 0..count.min(self.rows) {
                self.history.add(self.first.row(row));
                if self.back > 0 {
                    // The person goes on seeing the same lines, as long as they exist.
                    self.back = (self.back + 1).min(self.history.len());
                }
            }
        }
        let empty = self.empty();
        self.sheet_mut().move_up(rows, count, empty);
    }

    /// Moves the region down.
    fn move_down(&mut self, count: usize) {
        let (rows, empty) = (self.region.rows(), self.empty());
        self.sheet_mut().move_down(rows, count, empty);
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

    /// Returns an empty cell. It has the chosen colour behind, as on other systems.
    fn empty(&self) -> Cell {
        Cell {
            behind: self.look.behind,
            ..Cell::default()
        }
    }

    /// Empties cells of a row.
    fn clear(&mut self, row: usize, columns: Range<usize>) {
        let empty = self.empty();
        if columns == (0..self.columns) {
            self.sheet_mut().fill(row, empty);
            return;
        }
        self.split(row, columns.start);
        if let Some(cells) = self.sheet_mut().row_mut(row).get_mut(columns) {
            cells.fill(empty);
        }
    }

    /// Inserts empty places at the cursor. The rest of the row moves to the right, and its end is
    /// lost.
    fn insert_places(&mut self, count: usize) {
        let Cursor { row, column, .. } = self.cursor;
        self.split(row, column);
        let count = count.min(self.columns - column);
        let empty = self.empty();
        if let Some(cells) = self.sheet_mut().row_mut(row).get_mut(column..) {
            cells.rotate_right(count);
            cells.iter_mut().take(count).for_each(|cell| *cell = empty);
        }
        // A wide character can have lost its second half.
        if let Some(last) = self.sheet_mut().row_mut(row).last_mut()
            && width(last.character) == 2
        {
            last.character = ' ';
        }
    }

    /// Removes places at the cursor. The rest of the row moves to the left.
    fn remove_places(&mut self, count: usize) {
        let Cursor { row, column, .. } = self.cursor;
        self.split(row, column);
        let count = count.min(self.columns - column);
        let empty = self.empty();
        if let Some(cells) = self.sheet_mut().row_mut(row).get_mut(column..) {
            cells.rotate_left(count);
            let end = cells.iter_mut().rev().take(count);
            end.for_each(|cell| *cell = empty);
        }
    }

    /// Forgets the lines for scrolling back.
    fn forget_history(&mut self) {
        self.history.clear();
        self.back = 0;
    }

    /// Remembers the place and the look of the cursor.
    const fn save_cursor(&mut self) {
        self.saved = Some((self.cursor, self.look));
    }

    /// Returns to what [`save_cursor`](Self::save_cursor) has remembered last, if there is
    /// something.
    const fn restore_cursor(&mut self) {
        if let Some((cursor, look)) = self.saved {
            self.cursor = cursor;
            self.look = look;
        }
    }

    /// Empties the screen, and returns to the normal state, with the cursor at the start.
    fn reset(&mut self) {
        self.tidy_up();
        self.first.clear();
        self.move_to(0, 0);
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
