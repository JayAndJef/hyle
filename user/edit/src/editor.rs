//! The text with its cursor, and everything that a key can do to them. It knows nothing of the
//! screen and of files.

use alloc::vec::Vec;
use core::hint::black_box;
use core::ops::Range;

use crate::history::{History, Run};
use crate::text::{NoMemory, Place, Text};

/// The most bytes that a text can have: 16 MiB.
pub const MAX_SIZE: usize = 1 << 24;

/// How many bytes stay free whenever the text, the changes or the cut lines grow.
///
/// Everything else that the program keeps is small: what is on the screen, the row for typing, and
/// the buffer for saving. Rust ends a program that has no memory for such things, and the text
/// would be lost.
const RESERVE: usize = 1 << 20;

/// Why a key has changed nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The text would have more than [`MAX_SIZE`] bytes.
    TooLarge,
    /// There is not enough memory, even after forgetting all old changes.
    NoMemory,
}

impl From<NoMemory> for Refusal {
    fn from(_: NoMemory) -> Self {
        Self::NoMemory
    }
}

/// Runs `step` while [`RESERVE`] bytes are taken, so that they are free afterwards.
fn with_reserve<T>(step: impl FnOnce() -> Result<T, NoMemory>) -> Result<T, NoMemory> {
    let mut reserve = Vec::<u8>::new();
    reserve.try_reserve_exact(RESERVE).map_err(|_| NoMemory)?;
    // The compiler may leave out memory that nobody looks at.
    black_box(&reserve);
    let result = step();
    black_box(&reserve);
    result
}

/// Which way a key moves the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// One character back, also into the line above.
    Left,
    /// One character on, also into the next line.
    Right,
    /// To the start of the line.
    LineStart,
    /// To the end of the line.
    LineEnd,
    /// To the start of the text.
    Start,
    /// To the end of the text.
    End,
    /// So many lines up. The cursor stays in its column as far as the lines are long enough.
    Up(usize),
    /// So many lines down.
    Down(usize),
}

/// The text, the cursor, the changes, and the lines that were cut.
#[derive(Debug, Default)]
pub struct Editor {
    /// The text.
    text: Text,
    /// Before which byte the cursor stands. Always between two characters.
    cursor: usize,
    /// In which column the cursor wants to be while it moves up and down.
    wanted: Option<usize>,
    /// The changes.
    history: History,
    /// What the next character may be joined with to one change.
    run: Option<Run>,
    /// The lines that were cut.
    cut: Text,
    /// Whether the last key has cut a line. Then the next one joins it.
    goes_on_cutting: bool,
}

impl Editor {
    /// Starts with the cursor before the first character. The text counts as saved.
    pub fn new(text: Text) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }

    /// Returns the text.
    pub const fn text(&self) -> &Text {
        &self.text
    }

    /// Returns before which byte the cursor stands.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns whether the text differs from what was saved.
    pub fn is_changed(&self) -> bool {
        self.history.is_changed()
    }

    /// Notes that the text is saved as it is now.
    pub fn save(&mut self) {
        self.history.save();
        self.rest();
    }

    /// Ends the last change. The next key begins a new one.
    pub const fn rest(&mut self) {
        self.run = None;
        self.goes_on_cutting = false;
    }

    /// Moves the cursor to a place.
    pub const fn go_to(&mut self, at: usize) {
        self.rest();
        self.wanted = None;
        self.cursor = at;
    }

    /// Moves the cursor.
    pub fn go(&mut self, way: Move) {
        let text = &self.text;
        let now = text.place(self.cursor);
        let place = match way {
            Move::Left => text.previous(now).map_or(now, |(_, place)| place),
            Move::Right => text.next(now).map_or(now, |(_, place)| place),
            Move::LineStart => text.line_start(now),
            Move::LineEnd => text.line_end(now),
            Move::Start => text.place(0),
            Move::End => text.end(),
            Move::Up(count) => return self.go_to_line(now, |line| line.saturating_sub(count)),
            Move::Down(count) => return self.go_to_line(now, |line| line.saturating_add(count)),
        };
        self.go_to(place.at());
    }

    /// Moves the cursor to another line. In the first and the last one, it stays where it is.
    fn go_to_line(&mut self, now: Place, which: impl FnOnce(usize) -> usize) {
        let text = &self.text;
        let column = self
            .wanted
            .unwrap_or_else(|| text.column(text.line_start(now), now));
        let old = text.line_number(now);
        let start = text.line(which(old));
        if text.line_number(start) != old {
            let (place, _) = text.at_column(start, column);
            self.go_to(place.at());
        }
        self.rest();
        self.wanted = Some(column);
    }

    /// Does something that needs memory. If there is too little, it forgets old changes, twice as
    /// many each time, and tries again. `step` must change nothing if it fails.
    fn try_often(
        &mut self,
        mut step: impl FnMut(&mut Self) -> Result<(), NoMemory>,
    ) -> Result<(), Refusal> {
        let mut count = 1_usize;
        loop {
            let result = with_reserve(|| step(self));
            if result.is_ok() {
                return Ok(());
            }
            // The last change can be among them.
            self.run = None;
            if !self.history.forget(count) {
                return Err(Refusal::NoMemory);
            }
            count = count.saturating_mul(2);
        }
    }

    /// Exchanges a part of the text for `new`, as a change of its own. The cursor is behind the
    /// new part then.
    fn change(&mut self, range: Range<usize>, mut new: Text) -> Result<(), Refusal> {
        let size = new.size();
        if self.text.size() - range.len() + size > MAX_SIZE {
            return Err(Refusal::TooLarge);
        }
        let after = range.start + size;
        self.try_often(|editor| {
            editor.history.make_room()?;
            editor.text.exchange(range.clone(), &mut new)
        })?;
        let cursors = (self.cursor, after);
        // There is room for it, so this never fails.
        let _ = self.history.add((range.start, size), new, cursors);
        self.go_to(after);
        Ok(())
    }

    /// Types a character at the cursor.
    ///
    /// # Errors
    /// [`Refusal`]. Nothing has changed then, apart from old changes that are forgotten.
    pub fn insert(&mut self, character: char) -> Result<(), Refusal> {
        let is_space = matches!(character, ' ' | '\t');
        let is_new_word = matches!(self.run, Some(Run::Typed(true))) && !is_space;
        let goes_on = matches!(self.run, Some(Run::Typed(_))) && !is_new_word && character != '\n';
        let mut buffer = [0; 4];
        let mut new = Text::new(character.encode_utf8(&mut buffer))?;
        if !goes_on || !self.join_typed(&mut new) {
            self.change(self.cursor..self.cursor, new)?;
        }
        self.run = (character != '\n').then_some(Run::Typed(is_space));
        Ok(())
    }

    /// Types something as a part of the last change, which has typed what is before the cursor.
    /// Returns `false` if that is not possible. Then nothing has changed.
    fn join_typed(&mut self, new: &mut Text) -> bool {
        let (at, size) = (self.cursor, new.size());
        let Some(last) = self.history.last() else {
            return false;
        };
        if self.text.size() + size > MAX_SIZE
            || with_reserve(|| self.text.exchange(at..at, new)).is_err()
        {
            return false;
        }
        last.size += size;
        last.cursors.1 = at + size;
        self.go_to(at + size);
        true
    }

    /// Removes the character before the cursor.
    ///
    /// # Errors
    /// [`Refusal::NoMemory`]. The text has not changed then.
    pub fn backspace(&mut self) -> Result<(), Refusal> {
        let now = self.text.place(self.cursor);
        match self.text.previous(now) {
            Some((_, before)) => self.remove(before.at()..now.at(), Run::Backspace),
            None => Ok(()),
        }
    }

    /// Removes the character behind the cursor.
    ///
    /// # Errors
    /// [`Refusal::NoMemory`]. The text has not changed then.
    pub fn delete(&mut self) -> Result<(), Refusal> {
        let now = self.text.place(self.cursor);
        match self.text.next(now) {
            Some((_, behind)) => self.remove(now.at()..behind.at(), Run::Delete),
            None => Ok(()),
        }
    }

    /// Removes one character, and joins this with the last change if that did the same.
    fn remove(&mut self, range: Range<usize>, run: Run) -> Result<(), Refusal> {
        let goes_on = self.run == Some(run);
        self.change(range.clone(), Text::default())?;
        if goes_on {
            self.join_last_changes(range.start, run);
        }
        self.run = Some(run);
        Ok(())
    }

    /// Makes one change out of the last two, which have both removed something at the same place.
    /// Without enough memory, they stay two.
    fn join_last_changes(&mut self, at: usize, run: Run) {
        let Some(mut new) = self.history.take_done() else {
            return;
        };
        let joined = self.history.last().is_some_and(|last| {
            let place = if run == Run::Backspace {
                0
            } else {
                last.other.size()
            };
            let removed = &mut new.other;
            with_reserve(|| last.other.exchange(place..place, removed)).is_ok()
        });
        if !joined {
            // It was in this list before, so there is room.
            self.history.put_done(new);
        } else if let Some(last) = self.history.last() {
            last.at = at;
            last.cursors.1 = at;
        }
    }

    /// Cuts the line of the cursor. Several lines that are cut one after the other stay together.
    /// Returns `false` if there is nothing to cut, in the empty line at the end.
    ///
    /// # Errors
    /// [`Refusal::NoMemory`]. The text has not changed then.
    pub fn cut_line(&mut self) -> Result<bool, Refusal> {
        let now = self.text.place(self.cursor);
        let start = self.text.line_start(now);
        let end = self.text.next_line(now).unwrap_or(self.text.end());
        let range = start.at()..end.at();
        if range.is_empty() {
            return Ok(false);
        }
        // The old lines are needed again if there is not enough memory for the new one.
        let goes_on = self.goes_on_cutting;
        let mut lines = if goes_on {
            core::mem::take(&mut self.cut)
        } else {
            Text::default()
        };
        let old = lines.size();
        let result = self
            .try_often(|editor| {
                let result = lines.push_part(&editor.text, range.clone());
                if result.is_err() {
                    lines.truncate(old);
                }
                result
            })
            .and_then(|()| self.change(range, Text::default()));
        if result.is_err() {
            lines.truncate(old);
        }
        if result.is_ok() || goes_on {
            self.cut = lines;
        }
        result?;
        self.goes_on_cutting = true;
        Ok(true)
    }

    /// Puts the lines that were cut before the cursor. They stay for the next time. Returns
    /// `false` if there are none.
    ///
    /// The last line of a text can have no character 10 at its end. If something follows it at its
    /// new place, it gets one, or the two would become one line.
    ///
    /// # Errors
    /// [`Refusal`]. Nothing has changed then, apart from old changes that are forgotten.
    pub fn put_in(&mut self) -> Result<bool, Refusal> {
        if self.cut.is_empty() {
            return Ok(false);
        }
        let ends = self.cut.previous(self.cut.end());
        let needs_end = self.cursor < self.text.size() && !matches!(ends, Some(('\n', _)));
        let size = self.cut.size() + usize::from(needs_end);
        if self.text.size() + size > MAX_SIZE {
            return Err(Refusal::TooLarge);
        }
        let mut new = Text::default();
        self.try_often(|editor| {
            let cut = &editor.cut;
            let result = new
                .push_part(cut, 0..cut.size())
                .and_then(|()| new.push(if needs_end { "\n" } else { "" }));
            if result.is_err() {
                new = Text::default();
            }
            result
        })?;
        self.change(self.cursor..self.cursor, new)?;
        Ok(true)
    }

    /// Takes back the last change. Returns `false` if there is none.
    ///
    /// # Errors
    /// [`Refusal::NoMemory`]. The text has not changed then.
    pub fn undo(&mut self) -> Result<bool, Refusal> {
        self.turn(true)
    }

    /// Makes the last change again that was taken back. Returns `false` if there is none.
    ///
    /// # Errors
    /// [`Refusal::NoMemory`]. The text has not changed then.
    pub fn redo(&mut self) -> Result<bool, Refusal> {
        self.turn(false)
    }

    /// Does what both have in common: exchanges the two texts of a change.
    fn turn(&mut self, is_undo: bool) -> Result<bool, Refusal> {
        self.rest();
        let change = if is_undo {
            self.history.take_done()
        } else {
            self.history.take_undone()
        };
        let Some(mut change) = change else {
            return Ok(false);
        };
        let size = change.other.size();
        let range = change.at..change.at + change.size;
        let result = self.try_often(|editor| {
            editor.history.make_room()?;
            editor.text.exchange(range.clone(), &mut change.other)
        });
        if result.is_ok() {
            change.size = size;
            let (before, after) = change.cursors;
            self.go_to(if is_undo { before } else { after });
        }
        // It moves to the other list only if it was carried out. It has left the one where
        // it was, so there is room in both cases.
        if result.is_ok() == is_undo {
            self.history.put_undone(change);
        } else {
            self.history.put_done(change);
        }
        result.map(|()| true)
    }
}
