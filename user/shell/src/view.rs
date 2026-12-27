//! Draws the prompt and the line that is typed, also over several rows.
//!
//! The shell cannot ask where the cursor is. So everything starts in the first column, and all
//! movements are relative to the place where the last drawing has left the cursor.
//!
//! # Where each character is
//! A character takes one column or two, and [`protocol::terminal::width`] says which. A wide one
//! that does not fit into the last column goes to the next row as a whole, as the terminal does
//! it. So the rows have different numbers of characters, and where one is depends on all before it.
//! Each drawing goes through the text once, and notes the place of everything in a list of
//! [`Symbol`]s.
//!
//! The terminal does not show a character without a width, such as an accent that joins the one
//! before. Here it appears as its number in exchanged colours, such as `<301>`, as in `edit`.
//! Otherwise nobody could see where the cursor is, or what Backspace removes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use protocol::terminal::{Size, width};

/// A row and a column of the text, both from 0 on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The row, counted from the one in which the text begins.
    row: usize,
    /// The column.
    column: usize,
}

/// A character on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Symbol {
    /// The character. The terminal shows it, and it is not wider than a row.
    character: char,
    /// Whether both colours are exchanged.
    is_marked: bool,
    /// Where it is.
    place: Place,
}

impl Symbol {
    /// Returns the place behind it. After the last column, that is the start of the next row.
    fn end(self, columns: usize) -> Place {
        let column = self.place.column.saturating_add(width(self.character));
        if column < columns {
            Place {
                column,
                ..self.place
            }
        } else {
            next_row(self.place)
        }
    }
}

/// Returns the start of the next row.
const fn next_row(place: Place) -> Place {
    Place {
        row: place.row.saturating_add(1),
        column: 0,
    }
}

/// A text, laid out on rows of the screen.
#[derive(Debug)]
struct Layout {
    /// What appears on the screen, in order.
    symbols: Vec<Symbol>,
    /// Where the cursor belongs.
    cursor: Place,
    /// The place behind the last symbol.
    end: Place,
}

impl Layout {
    /// Lays out a text, with the cursor before the character `cursor`.
    fn new(text: &[char], cursor: usize, columns: usize) -> Self {
        let mut layout = Self {
            symbols: Vec::with_capacity(text.len()),
            cursor: Place::default(),
            end: Place::default(),
        };
        for (index, character) in text.iter().enumerate() {
            let first = layout.symbols.len();
            match width(*character) {
                0 => {
                    let number = format!("<{:x}>", u32::from(*character));
                    for letter in number.chars() {
                        layout.add(letter, true, columns);
                    }
                }
                // The terminal would leave it out. No real screen has only one column.
                width if width > columns => layout.add(' ', false, columns),
                _ => layout.add(*character, false, columns),
            }
            if index == cursor
                && let Some(symbol) = layout.symbols.get(first)
            {
                layout.cursor = symbol.place;
            }
        }
        if cursor >= text.len() {
            layout.cursor = layout.end;
        }
        layout
    }

    /// Adds a symbol at the end.
    fn add(&mut self, character: char, is_marked: bool, columns: usize) {
        let fits = self.end.column.saturating_add(width(character)) <= columns;
        let place = if fits { self.end } else { next_row(self.end) };
        let symbol = Symbol {
            character,
            is_marked,
            place,
        };
        self.symbols.push(symbol);
        self.end = symbol.end(columns);
    }
}

/// What the terminal shows of the prompt and the line, together called the text.
#[derive(Debug)]
pub struct View {
    /// How many columns a row has.
    columns: usize,
    /// How many rows the screen has.
    rows: usize,
    /// The text that is on the screen.
    shown: Vec<Symbol>,
    /// Where the cursor stands in the text.
    cursor: Place,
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
            cursor: Place::default(),
            window: None,
        }
    }

    /// Returns how many columns a row has.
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
        if self.cursor.column != 0 || text.is_empty() {
            out.push('\n');
        }
        self.forget();
    }

    /// Changes what is shown into `text`, with the cursor before the character `cursor`.
    pub fn draw(&mut self, text: &[char], cursor: usize, out: &mut String) {
        let new = Layout::new(text, cursor, self.columns);
        if self.shown == new.symbols && self.cursor == new.cursor {
            return;
        }
        if new.end.row >= self.rows {
            self.draw_window(&new, out);
        } else {
            self.draw_whole(&new, out);
        }
        self.shown = new.symbols;
        self.cursor = new.cursor;
    }

    /// Draws a text that fits on the screen.
    fn draw_whole(&mut self, new: &Layout, out: &mut String) {
        let same = if self.window.take().is_some() {
            out.push_str("\x1b[H");
            self.cursor = Place::default();
            0
        } else {
            let pairs = self.shown.iter().zip(&new.symbols);
            pairs.take_while(|(old, new)| old == new).count()
        };
        if same == new.symbols.len() && same == self.shown.len() {
            go(self.cursor, new.cursor, out);
            return;
        }
        let (before, changed) = new.symbols.split_at_checked(same).unwrap_or_default();
        // Not where the next symbol is: a wide one can begin in the next row, and leave a column
        // free in this one.
        let from = before.last().map(|last| last.end(self.columns));
        let from = from.unwrap_or_default();
        go(self.cursor, from, out);
        self.print(changed, from, out);
        out.push_str("\x1b[J");
        go(new.end, new.cursor, out);
    }

    /// Draws as much of a text as fits on the whole screen.
    fn draw_window(&mut self, new: &Layout, out: &mut String) {
        let row = new.cursor.row;
        let first = row.saturating_add(1).saturating_sub(self.rows);
        let last = new.end.row.saturating_add(1).saturating_sub(self.rows);
        // It moves only if the cursor would be outside.
        let window = self.window.unwrap_or(0).max(first).min(row.min(last));
        self.window = Some(window);

        let end = window.saturating_add(self.rows);
        let index = |row| new.symbols.partition_point(|symbol| symbol.place.row < row);
        let visible = new.symbols.get(index(window)..index(end));
        let from = Place {
            row: window,
            column: 0,
        };
        out.push_str("\x1b[H");
        let behind = self.print(visible.unwrap_or_default(), from, out);
        // If the screen is full, there is nothing to clear, and the cursor is still in the last
        // column.
        if behind.row < end {
            out.push_str("\x1b[J");
        }
        let row = row.saturating_sub(window).saturating_add(1);
        let column = new.cursor.column.saturating_add(1);
        let _ = write!(out, "\x1b[{row};{column}H");
    }

    /// Prints some symbols, with the cursor at `from`. Returns the place behind them. The cursor is
    /// there then, unless that is below the screen.
    fn print(&self, symbols: &[Symbol], from: Place, out: &mut String) -> Place {
        let mut at = from;
        let mut is_marked = false;
        for symbol in symbols {
            if symbol.is_marked != is_marked {
                is_marked = symbol.is_marked;
                out.push_str(if is_marked { "\x1b[7m" } else { "\x1b[m" });
            }
            if symbol.place != at {
                // The terminal would leave the last column as it was.
                out.push(' ');
            }
            out.push(symbol.character);
            at = symbol.end(self.columns);
        }
        if is_marked {
            out.push_str("\x1b[m");
        }
        // After a full row, a terminal would wait for the next character, and nobody could see
        // where that goes.
        let last = self.window.unwrap_or(0).saturating_add(self.rows);
        if at != from && at.column == 0 && at.row < last {
            out.push('\n');
        }
        at
    }

    /// Forgets the text. The cursor is where the next one begins.
    fn forget(&mut self) {
        self.shown.clear();
        self.cursor = Place::default();
        self.window = None;
    }
}

/// Moves the cursor from one place of the text to another one.
fn go(from: Place, to: Place, out: &mut String) {
    let up = from.row.saturating_sub(to.row);
    let down = to.row.saturating_sub(from.row);
    // `write!` into a `String` never fails.
    if up > 0 {
        let _ = write!(out, "\x1b[{up}A");
    }
    if down > 0 {
        let _ = write!(out, "\x1b[{down}B");
    }
    if from.column != to.column {
        let column = to.column.saturating_add(1);
        let _ = write!(out, "\x1b[{column}G");
    }
}
