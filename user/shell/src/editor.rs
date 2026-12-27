//! The line that somebody types, and the lines before it. It draws nothing.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use protocol::keyboard::{Key, KeyCode, Special};

use crate::language::MAX_LINE;

/// How many lines are kept.
pub const MAX_HISTORY: usize = 100;

/// What a key asks of the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Nothing more. The line may have changed.
    Nothing,
    /// Enter: the line is finished. [`Editor::take`] returns it.
    Finished,
    /// Ctrl+C: the line is to be forgotten.
    Forget,
    /// Ctrl+D in an empty line: the shell is to end.
    End,
    /// Ctrl+L: the screen is to be cleared.
    Clear,
    /// Tab: the word before the cursor is to be completed. `true` if the key before was Tab too.
    Complete(bool),
}

/// The line and the history.
#[derive(Debug, Default)]
pub struct Editor {
    /// The characters of the line. None of them is a control character.
    line: Vec<char>,
    /// Before which of them the cursor stands.
    cursor: usize,
    /// The last lines, the oldest one first.
    history: VecDeque<String>,
    /// How many lines back the visible one is. 0 is the new line.
    back: usize,
    /// The new line, while an older one is visible.
    new: Vec<char>,
    /// Whether the last key was Tab.
    after_tab: bool,
}

impl Editor {
    /// Starts with an empty line.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the characters of the line.
    #[must_use]
    pub fn line(&self) -> &[char] {
        &self.line
    }

    /// Returns before which character the cursor stands.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the line up to the cursor.
    #[must_use]
    pub fn before_cursor(&self) -> String {
        self.line.iter().take(self.cursor).collect()
    }

    /// Changes the line as a key says.
    pub fn key(&mut self, key: Key) -> Event {
        let after_tab = mem::take(&mut self.after_tab);
        let Key {
            code, ctrl, alt, ..
        } = key;
        match (code, ctrl, alt) {
            (KeyCode::Character(character), true, false) => {
                return self.ctrl(character.to_ascii_lowercase());
            }
            (KeyCode::Character('\n'), false, false) => return Event::Finished,
            (KeyCode::Character('\t'), false, false) => {
                self.after_tab = true;
                return Event::Complete(after_tab);
            }
            (KeyCode::Character('\x08'), false, false) => {
                self.remove(self.cursor.saturating_sub(1), self.cursor);
            }
            // The terminal would not show the others, and they are of no use in a line.
            (KeyCode::Character(character), false, false) if !character.is_control() => {
                self.insert(character);
            }
            (KeyCode::Special(special), false, false) => self.special(special),
            _ => {}
        }
        Event::Nothing
    }

    /// Carries out a letter with Ctrl.
    fn ctrl(&mut self, letter: char) -> Event {
        match letter {
            'a' => self.cursor = 0,
            'e' => self.cursor = self.line.len(),
            'w' => {
                let before = self.line.get(..self.cursor).unwrap_or_default();
                let last = before.iter().rposition(|character| *character != ' ');
                let word = before.get(..last.unwrap_or(0)).unwrap_or_default();
                let space = word.iter().rposition(|character| *character == ' ');
                let start = space.map_or(0, |space| space.saturating_add(1));
                self.remove(start, self.cursor);
            }
            'u' => self.remove(0, self.cursor),
            'l' => return Event::Clear,
            'c' => return Event::Forget,
            'd' if self.line.is_empty() => return Event::End,
            'd' => self.special(Special::Delete),
            _ => {}
        }
        Event::Nothing
    }

    /// Carries out a key without a character.
    fn special(&mut self, key: Special) {
        match key {
            Special::Left => self.cursor = self.cursor.saturating_sub(1),
            Special::Right => self.cursor = self.cursor.saturating_add(1).min(self.line.len()),
            Special::Home => self.cursor = 0,
            Special::End => self.cursor = self.line.len(),
            Special::Delete => self.remove(self.cursor, self.cursor.saturating_add(1)),
            Special::Up => self.show(self.back.saturating_add(1)),
            Special::Down => {
                if let Some(back) = self.back.checked_sub(1) {
                    self.show(back);
                }
            }
            _ => {}
        }
    }

    /// Shows the line that is so many lines back. What was changed in an older line is
    /// forgotten, but the new line stays as it was.
    fn show(&mut self, back: usize) {
        let line = match back.checked_sub(1) {
            None => mem::take(&mut self.new),
            Some(_) => {
                let index = self.history.len().checked_sub(back);
                let Some(line) = index.and_then(|index| self.history.get(index)) else {
                    return;
                };
                let line = line.chars().collect();
                if self.back == 0 {
                    self.new = mem::take(&mut self.line);
                }
                line
            }
        };
        self.line = line;
        self.back = back;
        self.cursor = self.line.len();
    }

    /// Adds a character at the cursor, if the line does not get too long.
    fn insert(&mut self, character: char) {
        if size(&self.line).saturating_add(character.len_utf8()) <= MAX_LINE {
            self.line
                .insert(self.cursor.min(self.line.len()), character);
            self.cursor = self.cursor.saturating_add(1);
        }
    }

    /// Removes the characters from `start` up to, but without, `end`.
    fn remove(&mut self, start: usize, end: usize) {
        let end = end.min(self.line.len());
        if start < end {
            self.line.drain(start..end);
            self.cursor = start;
        }
    }

    /// Replaces everything from the byte `start` of the line up to the cursor.
    ///
    /// If the line would get too long, nothing changes.
    pub fn replace(&mut self, start: usize, text: &str) {
        let before = self.before_cursor();
        let Some(kept) = before.get(..start) else {
            return;
        };
        let start = kept.chars().count();
        let characters: Vec<char> = text.chars().collect();
        let end = self.cursor.min(self.line.len());
        let old: Vec<char> = self.line.splice(start..end, characters).collect();
        let new = start.saturating_add(text.chars().count());
        if size(&self.line) > MAX_LINE {
            self.line.splice(start..new, old);
        } else {
            self.cursor = new;
        }
    }

    /// Returns the finished line, keeps it for later, and starts a new one. A line of spaces is
    /// not kept.
    pub fn take(&mut self) -> String {
        let line: String = self.line.iter().collect();
        if !line.trim().is_empty() {
            if self.history.len() >= MAX_HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(line.clone());
        }
        self.forget();
        line
    }

    /// Starts a new line.
    pub fn forget(&mut self) {
        self.line.clear();
        self.new.clear();
        self.cursor = 0;
        self.back = 0;
        self.after_tab = false;
    }
}

/// Returns how many bytes a line has.
fn size(line: &[char]) -> usize {
    let sizes = line.iter().map(|character| character.len_utf8());
    sizes.fold(0, usize::saturating_add)
}
