//! The simplest editor that does the same: one `String`, a list of all states before, and a
//! picture that is made from nothing each time.

use edit::shape::Cell;
use protocol::keyboard::{Key, KeyCode, Special};

/// What the next key can be joined with to one change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    Letter,
    Space,
    Backspace,
    Delete,
    Cut,
    Other,
}

/// The text with its cursor, and a number for this state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    text: String,
    number: u64,
}

#[derive(Debug)]
pub struct Model {
    now: State,
    pub cursor: usize,
    /// The states before each change, with the cursor there.
    before: Vec<(State, usize)>,
    /// The states after each change that was taken back, with the cursor there and the one before
    /// that change.
    after: Vec<(State, usize, usize)>,
    /// Where the cursor was after the last change.
    ends: Vec<usize>,
    last: Last,
    numbers: u64,
    saved: u64,
    cut: String,
    column: Option<usize>,
    top: usize,
    columns: usize,
    rows: usize,
    /// What a search has found, while it goes on.
    pub found: Option<(usize, usize)>,
    /// What was found last, and where, if nothing has changed since.
    searched: Option<(String, usize)>,
}

/// How the screen shows a line: for each character, its byte and its cells.
fn cells_of(line: &str) -> Vec<(usize, Vec<Cell>)> {
    let mut column = 0;
    let mut all = Vec::new();
    for (at, character) in line.char_indices() {
        let code = character as u32;
        let (text, is_marked) = match character {
            '\t' => (" ".repeat(8 - column % 8), false),
            '\x7f' => ("^?".into(), true),
            _ if code < 32 => (
                format!(
                    "^{}",
                    b"@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_"[code as usize] as char
                ),
                true,
            ),
            _ if (128..160).contains(&code) => (format!("<{code:x}>"), true),
            other => (other.to_string(), false),
        };
        column += text.chars().count();
        let cell = |character| Cell {
            character,
            is_marked,
        };
        all.push((at, text.chars().map(cell).collect()));
    }
    all
}

/// The number of columns before a byte of a line.
fn column_of(line: &str, at: usize) -> usize {
    let cells = cells_of(line);
    let before = cells.iter().filter(|(start, _)| *start < at);
    before.map(|(_, cells)| cells.len()).sum()
}

impl Model {
    pub fn new(text: &str, columns: usize, rows: usize) -> Self {
        Self {
            now: State {
                text: text.into(),
                number: 0,
            },
            cursor: 0,
            before: Vec::new(),
            after: Vec::new(),
            ends: Vec::new(),
            last: Last::Other,
            numbers: 0,
            saved: 0,
            cut: String::new(),
            column: None,
            top: 0,
            columns,
            rows,
            found: None,
            searched: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn is_changed(&self) -> bool {
        self.now.number != self.saved
    }

    pub fn save(&mut self) {
        self.saved = self.now.number;
        self.last = Last::Other;
    }

    /// The lines without their ends, and the byte where each starts.
    fn lines(&self) -> Vec<(usize, &str)> {
        let mut start = 0;
        let lines = self.now.text.split('\n').map(|line| {
            let at = start;
            start += line.len() + 1;
            (at, line)
        });
        lines.collect()
    }

    /// The number of the line with the cursor.
    fn line(&self) -> usize {
        self.now.text[..self.cursor].matches('\n').count()
    }

    fn text_rows(&self) -> usize {
        (self.rows - 1).max(1)
    }

    /// Changes the text. `joins` says whether this belongs to the change before.
    fn change(&mut self, start: usize, end: usize, new: &str, joins: bool) {
        self.numbers += 1;
        let old = (self.now.clone(), self.cursor);
        self.now.text.replace_range(start..end, new);
        self.now.number = self.numbers;
        self.after.clear();
        if joins {
            self.ends.pop();
        } else {
            self.before.push(old);
        }
        self.cursor = start + new.len();
        self.ends.push(self.cursor);
        self.column = None;
    }

    fn up_or_down(&mut self, way: isize) {
        let line = self.line();
        let lines = self.lines();
        let column = self
            .column
            .unwrap_or_else(|| column_of(lines[line].1, self.cursor - lines[line].0));
        let to = line.saturating_add_signed(way).min(lines.len() - 1);
        if to != line {
            let (start, text) = lines[to];
            let mut end = 0;
            let place = cells_of(text).into_iter().find(|(_, cells)| {
                end += cells.len();
                end > column
            });
            self.cursor = start + place.map_or(text.len(), |(at, _)| at);
        }
        self.column = Some(column);
    }

    /// Does what a key does to the text.
    pub fn key(&mut self, key: Key) {
        let number = self.now.number;
        self.take_key(key);
        // Also if the change is taken back later, the next search begins at the cursor.
        if self.now.number != number {
            self.searched = None;
        }
    }

    /// Does that.
    fn take_key(&mut self, key: Key) {
        let last = std::mem::replace(&mut self.last, Last::Other);
        let (size, cursor) = (self.now.text.len(), self.cursor);
        let line = self.line();
        let (start, end) = {
            let (start, text) = self.lines()[line];
            (start, start + text.len())
        };
        let left = self.now.text[..cursor].chars().next_back();
        let left = cursor - left.map_or(0, char::len_utf8);
        let right = self.now.text[cursor..].chars().next();
        let right = cursor + right.map_or(0, char::len_utf8);
        let page = self.text_rows().saturating_sub(1).max(1);
        let to = match (key.code, key.ctrl) {
            _ if key.alt => {
                self.last = last;
                return;
            }
            (KeyCode::Character(letter), true) => {
                match letter.to_ascii_lowercase() {
                    'z' => {
                        if let Some((state, cursor)) = self.before.pop() {
                            let end = self.ends.pop().unwrap();
                            let now = std::mem::replace(&mut self.now, state);
                            self.after.push((now, end, cursor));
                            self.cursor = cursor;
                            self.column = None;
                        }
                    }
                    'y' => {
                        if let Some((state, end, before)) = self.after.pop() {
                            let now = std::mem::replace(&mut self.now, state);
                            self.before.push((now, before));
                            self.ends.push(end);
                            self.cursor = end;
                            self.column = None;
                        }
                    }
                    'k' => {
                        let end = (end + 1).min(size);
                        self.last = Last::Cut;
                        if start == end {
                            self.last = last;
                            return;
                        }
                        if last != Last::Cut {
                            self.cut.clear();
                        }
                        let line = self.now.text[start..end].to_owned();
                        self.cut.push_str(&line);
                        self.change(start, end, "", false);
                    }
                    'u' if !self.cut.is_empty() => {
                        let mut new = self.cut.clone();
                        if cursor < size && !new.ends_with('\n') {
                            new.push('\n');
                        }
                        self.change(cursor, cursor, &new, false);
                    }
                    // They do not end a change.
                    _ => self.last = last,
                }
                return;
            }
            (KeyCode::Character('\x08'), _) => {
                if left < cursor {
                    self.change(left, cursor, "", last == Last::Backspace);
                    self.last = Last::Backspace;
                } else {
                    self.last = last;
                }
                return;
            }
            (KeyCode::Special(Special::Delete), false) => {
                if right > cursor {
                    self.change(cursor, right, "", last == Last::Delete);
                    self.last = Last::Delete;
                } else {
                    self.last = last;
                }
                return;
            }
            (KeyCode::Character('\x1b'), _) => {
                self.last = last;
                return;
            }
            (KeyCode::Character(character), _) => {
                let is_space = matches!(character, ' ' | '\t');
                let joins = match last {
                    Last::Letter => character != '\n',
                    Last::Space => is_space,
                    _ => false,
                };
                self.change(cursor, cursor, &character.to_string(), joins);
                self.last = match character {
                    '\n' => Last::Other,
                    _ if is_space => Last::Space,
                    _ => Last::Letter,
                };
                return;
            }
            (KeyCode::Special(Special::Home), true) => 0,
            (KeyCode::Special(Special::End), true) => size,
            (KeyCode::Special(Special::Home), false) => start,
            (KeyCode::Special(Special::End), false) => end,
            (KeyCode::Special(Special::Left), false) => left,
            (KeyCode::Special(Special::Right), false) => right,
            (KeyCode::Special(Special::Up), false) => return self.up_or_down(-1),
            (KeyCode::Special(Special::Down), false) => return self.up_or_down(1),
            (KeyCode::Special(Special::PageUp), false) => {
                self.top = self.top.saturating_sub(page);
                return self.up_or_down(-(page as isize));
            }
            (KeyCode::Special(Special::PageDown), false) => {
                let most = self.lines().len().saturating_sub(self.text_rows());
                self.top = (self.top + page).min(most.max(self.top));
                return self.up_or_down(page as isize);
            }
            _ => {
                self.last = last;
                return;
            }
        };
        self.cursor = to;
        self.column = None;
    }

    /// Ends the last change.
    pub fn rest(&mut self) {
        self.last = Last::Other;
    }

    /// Searches from the cursor on, or behind it, and then from the start.
    pub fn search(&mut self, wanted: &str) {
        let text = &self.now.text;
        let is_again = self.searched == Some((wanted.into(), self.cursor));
        let mut from = self.cursor;
        if is_again {
            from += text[from..].chars().next().map_or(0, char::len_utf8);
        }
        let place = text[from..].find(wanted).map(|at| from + at);
        let place = place.or_else(|| text.find(wanted));
        self.found = place.map(|at| (at, at + wanted.len()));
        if let Some(place) = place {
            self.cursor = place;
            self.column = None;
        }
        self.searched = place.map(|place| (wanted.into(), place));
        self.last = Last::Other;
    }

    /// Returns the rows of the text, and row and column of the cursor.
    pub fn picture(&mut self) -> (Vec<Cell>, (usize, usize)) {
        let rows = self.text_rows();
        let line = self.line();
        if line + 1 == self.top || line == self.top + rows {
            self.top = if line < self.top { line } else { self.top + 1 };
        } else if !(self.top..self.top + rows).contains(&line) {
            self.top = line.saturating_sub(rows / 2);
        }
        let lines = self.lines();
        let column = column_of(lines[line].1, self.cursor - lines[line].0);
        // The first multiple of half a screen with which the cursor is not in the last column.
        let left = if self.columns < 4 {
            (column + 1).saturating_sub(self.columns)
        } else {
            let mut lefts = (0..).step_by(self.columns / 2);
            lefts.find(|left| column + 1 < left + self.columns).unwrap()
        };
        let mut all = Vec::new();
        for row in 0..rows {
            let mut cells = Vec::new();
            if let Some((start, text)) = lines.get(self.top + row) {
                for (at, mut shown) in cells_of(text) {
                    let at = start + at;
                    if self.found.is_some_and(|(from, to)| from <= at && at < to) {
                        shown.iter_mut().for_each(|cell| cell.is_marked = true);
                    }
                    cells.extend(shown);
                }
            }
            let left = if self.top + row == line { left } else { 0 };
            let width = cells.len();
            cells.resize(width.max(left + self.columns), Cell::EMPTY);
            let mut cells = cells[left..left + self.columns].to_vec();
            if self.columns >= 4 {
                let mark = |character| Cell {
                    character,
                    is_marked: true,
                };
                if left > 0 {
                    cells[0] = mark('<');
                }
                if width > left + self.columns {
                    cells[self.columns - 1] = mark('>');
                }
            }
            all.extend(cells);
        }
        (all, (line - self.top, column - left))
    }
}
