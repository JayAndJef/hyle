//! Draws the prompt and the line that is typed, also over several rows.
//!
//! The shell cannot ask where the cursor is. So everything starts in the first column, and all
//! movements are relative to the place where the last drawing has left the cursor.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use protocol::terminal::Size;

/// What the terminal shows of the prompt and the line, together called the text.
#[derive(Debug)]
pub struct View {
    /// How many characters a row has.
    columns: usize,
    /// How many rows the screen has.
    rows: usize,
    /// The text that is on the screen.
    shown: Vec<char>,
    /// Before which character of the text the cursor stands.
    cursor: usize,
    /// If the text is larger than the screen, the first row of the text that is visible. The
    /// text then begins in the first row of the screen.
    window: Option<usize>,
}

impl View {
    /// Shows nothing yet.
    #[must_use]
    pub fn new(size: Size) -> Self {
        let number = |number: u64| usize::try_from(number).unwrap_or(usize::MAX).max(1);
        Self {
            columns: number(size.columns),
            rows: number(size.rows),
            shown: Vec::new(),
            cursor: 0,
            window: None,
        }
    }

    /// Returns how many characters a row has.
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Starts in the first column of an empty row, wherever the last program has left the
    /// cursor. To be written before the first [`draw`](Self::draw) of a line.
    ///
    /// It writes as many spaces as a row has. From the first column, they fill this row, and the
    /// cursor stays in it. From any other column, the last of them are in the next row.
    pub fn begin(&mut self, out: &mut String) {
        out.push_str("\x1b[m");
        out.extend(core::iter::repeat_n(' ', self.columns));
        out.push_str("\r\x1b[J");
        self.forget();
    }

    /// Clears the screen. The next [`draw`](Self::draw) begins in its first row.
    pub fn clear(&mut self, out: &mut String) {
        out.push_str("\x1b[H\x1b[2J");
        self.forget();
    }

    /// Moves the cursor to the first column of the row after the text.
    pub fn end(&mut self, text: &[char], out: &mut String) {
        self.draw(text, text.len(), out);
        // Otherwise it is there already.
        if self.column(text.len()) != 0 || text.is_empty() {
            out.push('\n');
        }
        self.forget();
    }

    /// Changes what is shown into `text`, with the cursor before the character `cursor`.
    /// `text` has no characters that a terminal does not show.
    pub fn draw(&mut self, text: &[char], cursor: usize, out: &mut String) {
        if self.shown == text && self.cursor == cursor {
            return;
        }
        if self.row(text.len()) >= self.rows {
            self.draw_window(text, cursor, out);
        } else {
            self.draw_whole(text, cursor, out);
        }
        self.shown.clear();
        self.shown.extend(text);
        self.cursor = cursor;
    }

    /// Draws a text that fits on the screen.
    fn draw_whole(&mut self, text: &[char], cursor: usize, out: &mut String) {
        let same = if self.window.take().is_some() {
            out.push_str("\x1b[H");
            0
        } else {
            let pairs = self.shown.iter().zip(text);
            let same = pairs.take_while(|(old, new)| old == new).count();
            self.go(self.cursor, same, out);
            same
        };
        let from = if same == text.len() && same == self.shown.len() {
            same
        } else {
            out.extend(text.get(same..).unwrap_or_default());
            if same < text.len() {
                self.leave_full_row(text, out);
            }
            out.push_str("\x1b[J");
            text.len()
        };
        self.go(from, cursor, out);
    }

    /// Draws as much of a text as fits on the whole screen.
    fn draw_window(&mut self, text: &[char], cursor: usize, out: &mut String) {
        let row = self.row(cursor);
        let first = row.saturating_add(1).saturating_sub(self.rows);
        let last = row.min(
            self.row(text.len())
                .saturating_add(1)
                .saturating_sub(self.rows),
        );
        // It moves only if the cursor would be outside.
        let window = self.window.unwrap_or(0).max(first).min(last);
        self.window = Some(window);

        let start = window.saturating_mul(self.columns);
        let end = window.saturating_add(self.rows);
        let end = end.saturating_mul(self.columns);
        out.push_str("\x1b[H");
        out.extend(text.get(start..end.min(text.len())).unwrap_or_default());
        // If the screen is full, there is nothing to clear, and the cursor is still in the last
        // column.
        if text.len() < end {
            self.leave_full_row(text, out);
            out.push_str("\x1b[J");
        }
        let row = row.saturating_sub(window).saturating_add(1);
        let column = self.column(cursor).saturating_add(1);
        let _ = write!(out, "\x1b[{row};{column}H");
    }

    /// Moves the cursor to the next row if the text has filled one. A terminal would wait for
    /// the next character, and nobody could see where that goes.
    fn leave_full_row(&self, text: &[char], out: &mut String) {
        if self.column(text.len()) == 0 {
            out.push('\n');
        }
    }

    /// Moves the cursor from one character of the text to another one.
    fn go(&self, from: usize, to: usize, out: &mut String) {
        let (from_row, to_row) = (self.row(from), self.row(to));
        let up = from_row.saturating_sub(to_row);
        let down = to_row.saturating_sub(from_row);
        // `write!` into a `String` never fails.
        if up > 0 {
            let _ = write!(out, "\x1b[{up}A");
        }
        if down > 0 {
            let _ = write!(out, "\x1b[{down}B");
        }
        if self.column(from) != self.column(to) {
            let column = self.column(to).saturating_add(1);
            let _ = write!(out, "\x1b[{column}G");
        }
    }

    /// Forgets the text. The cursor is where the next one begins.
    fn forget(&mut self) {
        self.shown.clear();
        self.cursor = 0;
        self.window = None;
    }

    /// Returns in which row of the text a character is.
    fn row(&self, place: usize) -> usize {
        place.checked_div(self.columns).unwrap_or(0)
    }

    /// Returns in which column a character is.
    fn column(&self, place: usize) -> usize {
        place.checked_rem(self.columns).unwrap_or(0)
    }
}
