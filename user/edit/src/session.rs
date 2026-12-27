//! What the editor is doing: which key means what, what it asks, and what belongs on the screen.
//!
//! It makes no system call. When something has to happen outside, a key returns an [`Order`]. The
//! program carries it out, and tells the result with [`Session::saved`].
//!
//! ```text
//!          Ctrl+S                               a file that nobody here knows is there
//! Text ────────────> Name (if there is none) ──> Order::Save ──> Question::Replace
//!   ├── Ctrl+N ────> Name                                   ├──> Question::Changed
//!   │                                                       └──> Question::Leftover
//!   ├── Ctrl+F ────> Search                             `NAME.new` is there
//!   └── Ctrl+Q ────> Question::End, or Order::End if nothing has changed
//! ```
//!
//! # Rows and columns
//! The text has all rows but the last. **With a single row, the text gets it,** and what is asked
//! or said covers it for that time. Nobody could see what they type otherwise.
//!
//! Only the line of the cursor moves sideways. How far depends only on the column of the cursor and
//! on the character there, and not on where it was before. `<` and `>` in exchanged colours say that a line goes on.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use core::mem;
use core::ops::Range;

use protocol::files::MAX_PATH;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{self, Size};
use runtime::files::Found as Version;

use crate::editor::{Editor, Move, Refusal};
use crate::shape::{Cell, add_cells, cut};
use crate::text::{Place, Text};

/// What stands behind the name of the new file while saving.
pub const NEW: &str = ".new";

/// The most bytes that can be typed as a name or for a search. With [`NEW`], it is still a path.
const MAX_INPUT: usize = MAX_PATH - NEW.len();

/// The keys, for the last row.
const KEYS: &str = "^S save  ^Q end  ^F search  ^Z undo  ^Y redo  ^K cut  ^U put in  ^N save as";

/// With fewer columns, there is no room for `<` and `>` next to the cursor.
const MIN_FOR_MARKS: usize = 4;

/// What the program has to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    /// Store the text, and tell the result with [`Session::saved`].
    Save(Save),
    /// End.
    End,
}

/// How to store the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Save {
    /// The path of the file.
    pub path: String,
    /// The file as it was when it was opened or saved here, if it was. It may be replaced.
    pub known: Option<Version>,
    /// Whether any other file may be replaced too.
    pub may_replace: bool,
    /// Whether the file with [`NEW`] may be replaced if it exists.
    pub may_replace_new: bool,
}

/// What has come of an [`Order::Save`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The file has the text, and is this one now.
    Done(Version),
    /// There is a file with this name, which the editor does not know.
    Exists,
    /// The file is not the one any more that was opened or saved here.
    Changed,
    /// There is a file with [`NEW`] at the end of its name.
    NewExists,
    /// Something has failed. This says what.
    Failed(&'static str),
}

/// A question that one key answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Question {
    /// What to do with the changes at the end.
    End,
    /// Whether to replace a file that the editor has not opened.
    Replace,
    /// Whether to replace a file that somebody else has changed.
    Changed,
    /// Whether to replace what was left by an earlier try.
    Leftover,
}

/// Whether a search has found something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// Nobody has pressed Enter yet.
    Open,
    /// The cursor is there.
    Here,
    /// The cursor is there, but the search has begun from the start again.
    FromStart,
    /// The text has no such place.
    Nowhere,
}

/// What the keys are for.
#[derive(Debug)]
enum Mode {
    /// For the text.
    Text,
    /// For the name of the file.
    Name(String),
    /// For the text to search.
    Search(String, Found),
    /// For the answer to a question.
    Question(Question),
}

/// The editor with everything around the text.
#[derive(Debug)]
pub struct Session {
    /// The text with the cursor.
    editor: Editor,
    /// What the keys are for.
    mode: Mode,
    /// The path of the file, if it has one.
    name: Option<String>,
    /// The file with this name, as it was when it was opened or saved here.
    known: Option<Version>,
    /// What is being saved, until the program has told the result.
    saving: Option<Save>,
    /// Whether the editor ends after saving.
    ends_then: bool,
    /// What the last row says until the next key.
    message: Option<String>,
    /// What was searched last, and where it was found if the text is still the same.
    searched: (String, Option<usize>),
    /// The number of the first line on the screen.
    top: usize,
    /// How many columns the screen has.
    columns: usize,
    /// How many rows the screen has.
    rows: usize,
}

/// What belongs on the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The cells, one row after the other.
    pub cells: Vec<Cell>,
    /// Row and column of the cursor.
    pub cursor: (usize, usize),
}

impl Session {
    /// Begins with a text. `name` is the path of its file, and `known` is what it was when the text
    /// was read, if there is one already.
    #[must_use]
    pub fn new(text: Text, name: Option<String>, known: Option<Version>, size: Size) -> Self {
        let number = |number: u64| usize::try_from(number).unwrap_or(usize::MAX).max(1);
        Self {
            editor: Editor::new(text),
            mode: Mode::Text,
            name,
            known,
            saving: None,
            ends_then: false,
            message: None,
            searched: (String::new(), None),
            top: 0,
            columns: number(size.columns),
            rows: number(size.rows),
        }
    }

    /// Returns the text with the cursor.
    #[must_use]
    pub const fn editor(&self) -> &Editor {
        &self.editor
    }

    /// Returns how many rows the text has.
    const fn text_rows(&self) -> usize {
        if self.rows > 1 { self.rows - 1 } else { 1 }
    }

    /// Does what a key says.
    pub fn key(&mut self, key: Key) -> Option<Order> {
        let size = self.editor.text().size();
        let order = self.take_key(key);
        // Every change adds or removes something, so the size tells whether there was one.
        if self.editor.text().size() != size {
            self.searched.1 = None;
        }
        order
    }

    /// Does that.
    fn take_key(&mut self, key: Key) -> Option<Order> {
        self.message = None;
        let Key {
            code, ctrl, alt, ..
        } = key;
        if alt {
            return None;
        }
        match mem::replace(&mut self.mode, Mode::Text) {
            Mode::Text => match (code, ctrl) {
                (KeyCode::Character(letter), true) => return self.command(letter),
                (KeyCode::Character(character), false) => self.character(character),
                (KeyCode::Special(special), _) => self.special(special, ctrl),
            },
            Mode::Name(name) => return self.key_for_name(name, code, ctrl),
            Mode::Search(wanted, found) => self.key_for_search(wanted, found, code, ctrl),
            Mode::Question(question) => return self.key_for_question(question, code, ctrl),
        }
        None
    }

    /// Carries out a letter with Ctrl.
    fn command(&mut self, letter: char) -> Option<Order> {
        let done = match letter.to_ascii_lowercase() {
            's' => {
                self.ends_then = false;
                return self.save();
            }
            'n' => {
                self.ends_then = false;
                self.ask_for_name();
                return None;
            }
            'q' if !self.editor.is_changed() => return Some(Order::End),
            'q' => {
                self.mode = Mode::Question(Question::End);
                return None;
            }
            'f' => {
                self.editor.rest();
                self.mode = Mode::Search(String::new(), Found::Open);
                return None;
            }
            'z' => (self.editor.undo(), "There is nothing to undo"),
            'y' => (self.editor.redo(), "There is nothing to redo"),
            'k' => (self.editor.cut_line(), "There is no line here"),
            'u' => (self.editor.put_in(), "No line was cut"),
            // It ends nearly everything else, so somebody will try it.
            'c' => {
                self.message = Some("^Q ends the editor".into());
                return None;
            }
            _ => return None,
        };
        match done {
            (Ok(true), _) => {}
            (Ok(false), nothing) => self.message = Some(nothing.into()),
            (Err(refusal), _) => self.refuse(refusal),
        }
        None
    }

    /// Types a character, or removes one.
    fn character(&mut self, character: char) {
        let result = match character {
            '\x08' => self.editor.backspace(),
            '\n' | '\t' => self.editor.insert(character),
            // Escape and others that nobody can see.
            _ if character.is_control() => return,
            _ => self.editor.insert(character),
        };
        if let Err(refusal) = result {
            self.refuse(refusal);
        }
    }

    /// Says why nothing has happened.
    fn refuse(&mut self, refusal: Refusal) {
        self.message = Some(match refusal {
            Refusal::TooLarge => "A text can have at most 16 MiB".into(),
            Refusal::NoMemory => "There is not enough memory for this".into(),
        });
    }

    /// Carries out a key without a character.
    fn special(&mut self, key: Special, ctrl: bool) {
        // One row stays, so that nobody loses the place.
        let page = (self.text_rows() - 1).max(1);
        let way = match (key, ctrl) {
            (Special::Home, true) => Move::Start,
            (Special::End, true) => Move::End,
            (Special::Home, false) => Move::LineStart,
            (Special::End, false) => Move::LineEnd,
            (Special::Left, false) => Move::Left,
            (Special::Right, false) => Move::Right,
            (Special::Up, false) => Move::Up(1),
            (Special::Down, false) => Move::Down(1),
            (Special::PageUp, false) => {
                self.top = self.top.saturating_sub(page);
                Move::Up(page)
            }
            (Special::PageDown, false) => {
                let end = self.editor.text().line_number(self.editor.text().end());
                // The last line does not go higher than the last row.
                let last = (end + 1).saturating_sub(self.text_rows());
                self.top = (self.top + page).min(last.max(self.top));
                Move::Down(page)
            }
            (Special::Delete, false) => return self.delete(),
            _ => return,
        };
        self.editor.go(way);
    }

    /// Carries out Delete.
    fn delete(&mut self) {
        if let Err(refusal) = self.editor.delete() {
            self.refuse(refusal);
        }
    }

    /// Begins to save, or asks for a name first.
    fn save(&mut self) -> Option<Order> {
        match &self.name {
            Some(name) => {
                let path = name.clone();
                self.order(path)
            }
            None => {
                self.mode = Mode::Name(String::new());
                None
            }
        }
    }

    /// Asks for another name, beginning with the old one.
    fn ask_for_name(&mut self) {
        let name = self.name.clone().unwrap_or_default();
        // Only with such a path, the program is not in its first folder any more. Another name
        // would lead to a place that nobody expects.
        if name.len() > MAX_INPUT {
            self.message = Some("The path is too long for another name".into());
        } else {
            self.mode = Mode::Name(name);
        }
    }

    /// Lets the program store the text.
    fn order(&mut self, path: String) -> Option<Order> {
        let is_same = self.name.as_ref() == Some(&path);
        let save = Save {
            known: self.known.filter(|_| is_same),
            path,
            may_replace: false,
            may_replace_new: false,
        };
        self.saving = Some(save.clone());
        Some(Order::Save(save))
    }

    /// Takes the result of an [`Order::Save`]. Returns what to do next.
    pub fn saved(&mut self, saved: Saved) -> Option<Order> {
        match saved {
            Saved::Done(version) => {
                let save = self.saving.take()?;
                self.message = Some(format!("Saved: {}", visible(&save.path)));
                self.name = Some(save.path);
                self.known = Some(version);
                self.editor.save();
                return self.ends_then.then_some(Order::End);
            }
            Saved::Exists => self.mode = Mode::Question(Question::Replace),
            Saved::Changed => self.mode = Mode::Question(Question::Changed),
            Saved::NewExists => self.mode = Mode::Question(Question::Leftover),
            Saved::Failed(reason) => {
                self.saving = None;
                self.message = Some(format!("Not saved: {reason}"));
            }
        }
        None
    }

    /// Takes a key for the name.
    fn key_for_name(&mut self, mut name: String, code: KeyCode, ctrl: bool) -> Option<Order> {
        match change_input(&mut name, code, ctrl) {
            // A file cannot have a Tab in its name here, because nobody could see it.
            Input::Tab | Input::Nothing => {}
            Input::Enter if name.is_empty() => {}
            Input::Enter => return self.order(name),
            Input::Escape => {
                self.message = Some("Not saved".into());
                return None;
            }
        }
        self.mode = Mode::Name(name);
        None
    }

    /// Takes a key for the search.
    fn key_for_search(&mut self, mut wanted: String, mut found: Found, code: KeyCode, ctrl: bool) {
        let old = wanted.len();
        match change_input(&mut wanted, code, ctrl) {
            Input::Escape => return,
            Input::Enter => {
                if wanted.is_empty() {
                    // As if somebody had typed the last one again.
                    wanted.clone_from(&self.searched.0);
                }
                if !wanted.is_empty() {
                    found = self.search(&wanted);
                }
            }
            Input::Tab if wanted.len() < MAX_INPUT => wanted.push('\t'),
            Input::Tab | Input::Nothing => {}
        }
        if wanted.len() != old && !matches!(found, Found::Open) && self.searched.0 != wanted {
            found = Found::Open;
        }
        self.mode = Mode::Search(wanted, found);
    }

    /// Goes to the next place with this text: from the cursor on, or behind the cursor if that is
    /// where the last search has found the same.
    fn search(&mut self, wanted: &str) -> Found {
        let text = self.editor.text();
        let cursor = self.editor.cursor();
        let is_again = self.searched.0 == wanted && self.searched.1 == Some(cursor);
        let from = if is_again {
            let next = text.next(text.place(cursor));
            next.map_or(cursor, |(_, place)| place.at())
        } else {
            cursor
        };
        let (place, found) = match text.find(wanted, from) {
            Some(place) => (Some(place), Found::Here),
            None => (text.find(wanted, 0), Found::FromStart),
        };
        self.searched = (wanted.into(), place);
        match place {
            Some(place) => {
                self.editor.go_to(place);
                found
            }
            None => Found::Nowhere,
        }
    }

    /// Takes a key for the answer to a question. Every other key leaves the question open.
    fn key_for_question(&mut self, question: Question, code: KeyCode, ctrl: bool) -> Option<Order> {
        let KeyCode::Character(letter) = code else {
            self.mode = Mode::Question(question);
            return None;
        };
        match (question, letter.to_ascii_lowercase(), ctrl) {
            (Question::End, 's', false) => {
                self.ends_then = true;
                return self.save();
            }
            (Question::End, 't', false) => return Some(Order::End),
            (Question::End, 'g' | '\x1b', false) | (Question::End, 'c', true) => {}
            (Question::Replace | Question::Changed | Question::Leftover, 'y', false) => {
                if let Some(save) = &mut self.saving {
                    match question {
                        Question::Leftover => save.may_replace_new = true,
                        _ => save.may_replace = true,
                    }
                    return Some(Order::Save(save.clone()));
                }
            }
            (Question::Replace | Question::Changed | Question::Leftover, 'n' | '\x1b', false)
            | (Question::Replace | Question::Changed | Question::Leftover, 'c', true) => {
                self.saving = None;
                self.message = Some("Not saved".into());
            }
            _ => self.mode = Mode::Question(question),
        }
        None
    }
}

/// What a key has done to a row that somebody types.
enum Input {
    /// Nothing, or the text has changed.
    Nothing,
    /// Enter.
    Enter,
    /// Escape or Ctrl+C.
    Escape,
    /// Tab.
    Tab,
}

/// Changes a row that somebody types.
fn change_input(input: &mut String, code: KeyCode, ctrl: bool) -> Input {
    match (code, ctrl) {
        (KeyCode::Character('\n'), false) => return Input::Enter,
        (KeyCode::Character('\x1b'), false) | (KeyCode::Character('c' | 'C'), true) => {
            return Input::Escape;
        }
        (KeyCode::Character('\t'), false) => return Input::Tab,
        (KeyCode::Character('\x08'), false) => {
            input.pop();
        }
        (KeyCode::Character(character), false)
            if !character.is_control() && input.len() + character.len_utf8() <= MAX_INPUT =>
        {
            input.push(character);
        }
        _ => {}
    }
    Input::Nothing
}

/// Replaces characters that would control the terminal by `?`, and others that it does not show by
/// their number, such as `<301>`.
pub fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() {
            shown.push('?');
        } else if terminal::width(character) == 0 {
            // Writing into a `String` never fails.
            let _ = write!(shown, "<{:x}>", u32::from(character));
        } else {
            shown.push(character);
        }
    }
    shown
}

/// Returns the cells of a text for the last row, which are all marked. It comes from [`visible`].
fn marked(text: &str) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(text.len());
    for character in text.chars() {
        add_cells(character, cells.len(), true, &mut cells);
    }
    cells
}

/// Returns how far the line of the cursor moves to the left, if the cursor is in this column.
/// `is_wide` says whether a wide character is there, which is visible as a whole then.
///
/// It moves by half a screen at a time. The first and the last column stay free for the marks.
fn moved(column: usize, is_wide: bool, columns: usize) -> usize {
    // One column has no room for a wide character anyway.
    let last = column + usize::from(is_wide && columns > 1);
    if columns < MIN_FOR_MARKS {
        return last.saturating_sub(columns - 1);
    }
    let step = columns / 2;
    let left = last.saturating_sub(columns - 2).div_ceil(step) * step;
    // With 4 columns, half a screen can be too far for a wide character.
    left.min(column.saturating_sub(1))
}

/// What belongs on the screen.
impl Session {
    /// Returns the picture for the screen. It also scrolls, so that the cursor is in it.
    pub fn picture(&mut self) -> Picture {
        let text = self.editor.text();
        let cursor = text.place(self.editor.cursor());
        let start = text.line_start(cursor);
        let column = text.column(start, cursor);
        let line = text.line_number(cursor);
        let rows = self.text_rows();
        self.top = scroll(self.top, line, rows);

        let next = text.next(cursor);
        let is_wide = next.is_some_and(|(character, _)| terminal::width(character) == 2);
        let left = moved(column, is_wide, self.columns);
        let found = self.found();
        let text = self.editor.text();
        let mut cells = Vec::with_capacity(self.columns.saturating_mul(self.rows));
        let mut place = Some(text.line(self.top));
        for row in 0..rows {
            if let Some(start) = place {
                let left = if self.top + row == line { left } else { 0 };
                let end = self.add_line(start, left, &found, &mut cells);
                place = text.next_line(end);
            }
            cells.resize((row + 1) * self.columns, Cell::EMPTY);
        }
        let mut cursor = (line - self.top, column - left);

        if let Some((last, place)) = self.last_row() {
            let row = self.rows - 1;
            cells.truncate(row * self.columns);
            cells.extend(last);
            if let Some(column) = place {
                cursor = (row, column);
            }
        }
        Picture { cells, cursor }
    }

    /// Returns the bytes that a search has found, as long as it goes on.
    fn found(&self) -> Range<usize> {
        match (&self.mode, self.searched.1) {
            (Mode::Search(_, Found::Here | Found::FromStart), Some(at)) => {
                at..at + self.searched.0.len()
            }
            _ => 0..0,
        }
    }

    /// Adds the visible part of a line, which begins in the column `left`. Returns a place in this
    /// line that is not before that part.
    fn add_line(
        &self,
        start: Place,
        left: usize,
        found: &Range<usize>,
        cells: &mut Vec<Cell>,
    ) -> Place {
        let text = self.editor.text();
        let first = cells.len();
        let (mut place, mut column) = text.at_column(start, left);
        // The first character can begin before the screen.
        let hidden = left - column;
        let end = first + hidden + self.columns;
        while cells.len() < end
            && let Some((character, next)) = text.next(place)
            && character != '\n'
        {
            let before = cells.len();
            add_cells(character, column, found.contains(&place.at()), cells);
            column += cells.len() - before;
            place = next;
        }
        // There is more if a part of the last character does not fit, or another one follows.
        // The row is full then.
        let goes_on = cells.len() > end
            || matches!(text.next(place), Some((character, _)) if character != '\n');
        let has_marks = self.columns >= MIN_FOR_MARKS;
        let mark = |character| Cell {
            character,
            is_marked: true,
        };
        if goes_on && has_marks {
            // The mark can take the place of a second half.
            cut(cells, end - 1);
            cells.push(mark('>'));
        } else {
            cut(cells, end);
        }
        // If the first half of a character goes, the second one is a space already.
        cells.drain(first..first + hidden.min(cells.len() - first));
        if left > 0
            && has_marks
            && let Some(cell) = cells.get_mut(first)
        {
            *cell = mark('<');
        }
        place
    }

    /// Returns the last row, and in which column the cursor is if it stands there. `None` if the
    /// text has this row.
    fn last_row(&self) -> Option<(Vec<Cell>, Option<usize>)> {
        let last = self.columns - 1;
        let input = |label: &str, input: &str| {
            let mut row = marked(&format!("{label}: {}", visible(input)));
            // The end is what somebody types, and the cursor needs a column behind it. If only the
            // second half of a character stays, that is a space already.
            row.drain(..row.len().saturating_sub(last));
            let cursor = row.len();
            (row, Some(cursor))
        };
        let question = |text: String| {
            let row = marked(&text);
            let cursor = row.len().min(last);
            (row, Some(cursor))
        };
        let (mut row, cursor) = match &self.mode {
            Mode::Name(name) => input("Name of the file", name),
            Mode::Search(wanted, found) => input(
                match found {
                    Found::Open | Found::Here => "Search",
                    Found::FromStart => "Found from the start",
                    Found::Nowhere => "Not found",
                },
                wanted,
            ),
            Mode::Question(Question::End) => {
                question("Changed. s: save t: throw away g: go on ".into())
            }
            Mode::Question(Question::Replace) => question(self.ask_about("", "exists")),
            Mode::Question(Question::Changed) => question(self.ask_about("", "has changed")),
            Mode::Question(Question::Leftover) => question(self.ask_about(NEW, "exists")),
            Mode::Text => match &self.message {
                Some(message) => (marked(message), None),
                None if self.rows == 1 => return None,
                None => (marked(&self.status()), None),
            },
        };
        cut(&mut row, self.columns);
        let empty = Cell {
            is_marked: true,
            ..Cell::EMPTY
        };
        row.resize(self.columns, empty);
        Some((row, cursor))
    }

    /// Asks whether to replace the file that is being saved, or the one with `end` behind its
    /// name. `why` says what is wrong with it.
    fn ask_about(&self, end: &str, why: &str) -> String {
        let path = self.saving.as_ref().map_or("", |save| save.path.as_str());
        let before = "Replace ";
        let behind = format!(", which {why}? y/n ");
        let room = self.columns.saturating_sub(before.len() + behind.len() + 1);
        let name = shorten(&format!("{}{end}", visible(path)), room);
        format!("{before}{name}{behind}")
    }

    /// Returns the row with the name of the file, whether it has changed, and the keys. If there
    /// is little room, first the name gets shorter, and then keys are missing at the end.
    fn status(&self) -> String {
        let changed = match (self.editor.is_changed(), self.columns < 40) {
            (false, _) => "",
            (true, false) => " (changed)",
            (true, true) => "*",
        };
        let name = self.name.as_deref().map(visible);
        let name = name.as_deref().unwrap_or("(no name)");
        let room = self.columns.saturating_sub(changed.len());
        let with_keys = room.saturating_sub(KEYS.len() + 2);
        let name = shorten(name, with_keys.max(self.columns / 4).max(8).min(room));
        format!("{name}{changed}  {KEYS}")
    }
}

/// Cuts a path to so many columns, or to one less if a wide character would not fit as a whole. Its
/// end stays, because the name of the file is there. It comes from [`visible`].
fn shorten(path: &str, room: usize) -> String {
    let mut columns: usize = path.chars().map(terminal::width).sum();
    if columns <= room {
        return path.into();
    }
    let dots = room.min(2);
    let rest = path.trim_start_matches(|character| {
        let is_too_long = columns > room - dots;
        if is_too_long {
            columns -= terminal::width(character);
        }
        is_too_long
    });
    core::iter::repeat_n('.', dots)
        .chain(rest.chars())
        .collect()
}

/// Returns the first line on the screen, so that `line` is in one of the rows. If it is directly
/// outside, everything moves by one row. If it is further away, it goes to the middle.
const fn scroll(top: usize, line: usize, rows: usize) -> usize {
    if line >= top && line < top + rows {
        top
    } else if line + 1 == top {
        line
    } else if line == top + rows {
        top + 1
    } else {
        line.saturating_sub(rows / 2)
    }
}
