//! What is typed, and who gets it: lines or keys, and wishes to stop a program.
//!
//! It knows nothing of the screen. [`Input::press`] returns what a key has done, and the
//! server shows it.

#[cfg(test)]
mod tests;

use alloc::collections::VecDeque;
use core::mem;

use protocol::keyboard::{Key, KeyCode};
use protocol::terminal::{MAX_KEYS, MAX_LINE, Stop, Way};
use protocol::{Error, ProgramNumber};

/// The most bytes of a line without the byte 10, which belongs to it too.
const MAX_TEXT: usize = MAX_LINE - 1;

/// What a key has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Nothing.
    Nothing,
    /// This character has joined the line.
    Joined(char),
    /// The line has lost so many characters at its end.
    Removed(usize),
    /// The line is finished.
    Finished {
        /// Whether by Enter, and not by Ctrl+D.
        by_enter: bool,
    },
    /// The program that reads by keys can fetch the key.
    IsKey,
    /// The controller should hear that somebody wants to stop the running program.
    Stopped {
        /// Which keys that were.
        stop: Stop,
        /// How many characters the line has lost.
        removed: usize,
    },
}

/// What a key means while the terminal reads by lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meaning {
    /// Joins the line.
    Text(char),
    /// Finishes the line. The keys are Enter and Ctrl+D.
    End {
        /// Whether by Enter.
        by_enter: bool,
    },
    /// Removes the last character.
    RemoveCharacter,
    /// Removes the last word.
    RemoveWord,
    /// Removes the line.
    RemoveLine,
    /// Stops a program.
    Stop(Stop),
    /// Nothing.
    Nothing,
}

impl Meaning {
    /// Finds out what a key means.
    const fn of(key: Key) -> Self {
        let KeyCode::Character(character) = key.code else {
            return Self::Nothing;
        };
        if key.alt {
            return Self::Nothing;
        }
        match (key.ctrl, character.to_ascii_lowercase()) {
            (false, '\n') => Self::End { by_enter: true },
            (true, 'd') => Self::End { by_enter: false },
            (false, '\u{8}') | (true, 'h') => Self::RemoveCharacter,
            (true, 'w') => Self::RemoveWord,
            (true, 'u') => Self::RemoveLine,
            (true, 'c') => Self::Stop(Stop::CtrlC),
            (true, '\\') => Self::Stop(Stop::CtrlBackslash),
            (false, '\u{1b}') | (true, _) => Self::Nothing,
            (false, _) => Self::Text(character),
        }
    }
}

/// The keys that nobody has read, and who may read them.
///
/// There is one queue for both ways of reading. A line is stored as the keys from which it was
/// made. So changing to keys loses nothing.
#[derive(Debug, Default)]
pub(crate) struct Input {
    /// The keys, at most [`MAX_KEYS`]. By lines, there are only those with the meanings
    /// [`Meaning::Text`] and [`Meaning::End`].
    keys: VecDeque<Key>,
    /// How many of them, from the start, belong to finished lines. 0 while reading by keys.
    finished: usize,
    /// How many bytes the text of the unfinished line has.
    length: usize,
    /// How many bytes of the first character have been read. Only a program that asks for very
    /// few bytes gets a part of a character.
    read: usize,
    /// Who reads by keys. `None` while the terminal reads by lines.
    holder: Option<ProgramNumber>,
    /// Who decides what happens when somebody wants to stop a program.
    controller: Option<ProgramNumber>,
    /// What was pressed last for that, if the controller has not asked since.
    stop: Option<Stop>,
}

impl Input {
    /// Takes a key.
    pub(crate) fn press(&mut self, key: Key) -> Effect {
        let meaning = Meaning::of(key);
        if self.holder.is_some() {
            let is_for_holder = self.holder == self.controller;
            return match meaning {
                Meaning::Stop(stop @ Stop::CtrlBackslash) if !is_for_holder => self.stop(stop, 0),
                _ if self.keep(key) => Effect::IsKey,
                _ => Effect::Nothing,
            };
        }
        if let Meaning::Stop(stop) = meaning {
            let removed = match stop {
                Stop::CtrlC => self.unfinished(),
                Stop::CtrlBackslash => 0,
            };
            self.remove(removed);
            return self.stop(stop, removed);
        }
        if self.keys.len() >= MAX_KEYS {
            return Effect::Nothing;
        }
        match meaning {
            Meaning::Text(character) => {
                let length = self.length + character.len_utf8();
                if length > MAX_TEXT || !self.keep(key) {
                    return Effect::Nothing;
                }
                self.length = length;
                Effect::Joined(character)
            }
            Meaning::End { by_enter } => {
                if !self.keep(key) {
                    return Effect::Nothing;
                }
                self.finished = self.keys.len();
                self.length = 0;
                Effect::Finished { by_enter }
            }
            Meaning::RemoveCharacter => self.remove(1),
            Meaning::RemoveWord => self.remove(self.last_word()),
            Meaning::RemoveLine => self.remove(self.unfinished()),
            Meaning::Stop(_) | Meaning::Nothing => Effect::Nothing,
        }
    }

    /// Puts a key into the queue. Returns `false` if there is no place or no memory for it.
    fn keep(&mut self, key: Key) -> bool {
        let has_room = self.keys.len() < MAX_KEYS && self.keys.try_reserve(1).is_ok();
        if has_room {
            self.keys.push_back(key);
        }
        has_room
    }

    /// Notes that somebody wants to stop the running program.
    const fn stop(&mut self, stop: Stop, removed: usize) -> Effect {
        self.stop = Some(stop);
        Effect::Stopped { stop, removed }
    }

    /// Returns how many characters the unfinished line has.
    fn unfinished(&self) -> usize {
        self.keys.len() - self.finished
    }

    /// Returns how many characters at the end of the line are its last word, with the spaces
    /// behind it.
    fn last_word(&self) -> usize {
        let is_space = |key: &&Key| matches!(key.code, KeyCode::Character(' ' | '\t'));
        let line = self.keys.iter().skip(self.finished).rev();
        let spaces = line.clone().take_while(is_space).count();
        let word = line.skip(spaces).take_while(|key| !is_space(key)).count();
        spaces + word
    }

    /// Removes characters at the end of the unfinished line, if it has so many.
    fn remove(&mut self, count: usize) -> Effect {
        let count = count.min(self.unfinished());
        for key in self.keys.drain(self.keys.len() - count..) {
            if let KeyCode::Character(character) = key.code {
                self.length = self.length.saturating_sub(character.len_utf8());
            }
        }
        match count {
            0 => Effect::Nothing,
            _ => Effect::Removed(count),
        }
    }

    /// Returns whether there is a finished line, or the end.
    pub(crate) const fn has_line(&self) -> bool {
        self.finished > 0
    }

    /// Copies the first finished line, as far as it fits. Returns how many bytes that are.
    /// [`take_text`](Self::take_text) removes them.
    pub(crate) fn text(&self, copy: &mut [u8]) -> usize {
        let mut count = 0;
        let mut skipped = self.read;
        for key in self.keys.iter().take(self.finished) {
            let character = match Meaning::of(*key) {
                Meaning::Text(character) => character,
                Meaning::End { by_enter: true } => '\n',
                _ => return count,
            };
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes().skip(skipped) {
                let Some(place) = copy.get_mut(count) else {
                    return count;
                };
                *place = byte;
                count += 1;
            }
            skipped = 0;
            if character == '\n' {
                break;
            }
        }
        count
    }

    /// Removes the first bytes of the first finished line, because a program has got them. The
    /// Ctrl+D behind them goes too, or the next program would take it for the end.
    pub(crate) fn take_text(&mut self, mut count: usize) {
        while self.finished > 0
            && let Some(key) = self.keys.front()
        {
            let meaning = Meaning::of(*key);
            let length = match meaning {
                Meaning::Text(character) => character.len_utf8() - self.read,
                Meaning::End { by_enter } => usize::from(by_enter),
                _ => 0,
            };
            if count < length {
                self.read += count;
                return;
            }
            count -= length;
            self.read = 0;
            self.finished -= 1;
            self.keys.pop_front();
            if matches!(meaning, Meaning::End { .. }) {
                return;
            }
        }
    }

    /// Changes the way of reading for a program. Returns the keys that now count as if somebody
    /// typed them again, for [`press`](Self::press).
    ///
    /// # Errors
    /// [`Error::AlreadyExists`] if another program reads by keys, and this one is not the
    /// controller.
    pub(crate) fn set_way(
        &mut self,
        program: ProgramNumber,
        way: Way,
    ) -> Result<VecDeque<Key>, Error> {
        let is_controller = self.controller == Some(program);
        if self.holder.is_some_and(|holder| holder != program) && !is_controller {
            return Err(Error::AlreadyExists);
        }
        if is_controller {
            self.stop = None;
        }
        match way {
            Way::Lines => return Ok(self.leave_keys(program).unwrap_or_default()),
            Way::Keys if self.holder.is_none() => {
                if self.read > 0 {
                    // A program has read a part of this character. So it is not typed again.
                    self.keys.pop_front();
                }
                (self.read, self.finished, self.length) = (0, 0, 0);
            }
            Way::Keys => {}
        }
        self.holder = Some(program);
        Ok(VecDeque::new())
    }

    /// Reads by lines again if this program reads by keys, and returns its keys as
    /// [`set_way`](Self::set_way) does. Returns `None` if it does not.
    pub(crate) fn leave_keys(&mut self, program: ProgramNumber) -> Option<VecDeque<Key>> {
        self.holder.take_if(|holder| *holder == program)?;
        Some(mem::take(&mut self.keys))
    }

    /// Returns who reads by keys.
    pub(crate) const fn holder(&self) -> Option<ProgramNumber> {
        self.holder
    }

    /// Returns whether there are keys for the program that reads by keys.
    pub(crate) fn has_keys(&self) -> bool {
        self.holder.is_some() && !self.keys.is_empty()
    }

    /// Returns the key that was pressed first, and removes it.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the program does not read by keys.
    pub(crate) fn next_key(&mut self, program: ProgramNumber) -> Result<Option<Key>, Error> {
        if self.holder == Some(program) {
            Ok(self.keys.pop_front())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Names the controller, or says that there is none any more.
    pub(crate) const fn set_controller(&mut self, program: Option<ProgramNumber>) {
        self.controller = program;
    }

    /// Returns the controller.
    pub(crate) const fn controller(&self) -> Option<ProgramNumber> {
        self.controller
    }

    /// Returns which keys were pressed last to stop a program, once.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the program is not the controller.
    pub(crate) fn next_stop(&mut self, program: ProgramNumber) -> Result<Option<Stop>, Error> {
        if self.controller == Some(program) {
            Ok(self.stop.take())
        } else {
            Err(Error::NotAllowed)
        }
    }
}
