//! What is typed, and who gets it: lines, bytes or keys, and wishes to stop a program.
//!
//! It knows nothing of the screen. [`Input::press`] returns what a key has done, and the
//! server shows it.

mod table;
#[cfg(test)]
mod tests;

use alloc::collections::VecDeque;
use core::mem;

use protocol::keyboard::{Key, KeyCode};
use protocol::terminal::{MAX_KEYS, MAX_LINE, Mode, Stop, Way};
use protocol::{Error, ProgramNumber};

use crate::bytes::Bytes;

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
    /// The key has become these bytes, which can be read at once.
    Became(Bytes),
    /// The line is finished.
    Finished {
        /// Whether by Enter, or by Ctrl+J where Enter does not do it, and not by Ctrl+D.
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
    /// Joins the line, as this character.
    Text(char),
    /// Finishes the line. The keys are Enter and Ctrl+D, and Ctrl+J if Enter gives 13.
    End {
        /// Whether the byte 10 is at the end.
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
    /// Finds out what a key means in this mode.
    const fn of(key: Key, mode: Mode) -> Self {
        let KeyCode::Character(character) = key.code else {
            return Self::Nothing;
        };
        if key.alt {
            return Self::Nothing;
        }
        match (key.ctrl, character.to_ascii_lowercase()) {
            (false, '\n') if mode.enter_is_10 => Self::End { by_enter: true },
            (false, '\n') => Self::Text('\r'),
            (true, 'j') if !mode.enter_is_10 => Self::End { by_enter: true },
            (true, 'd') => Self::End { by_enter: false },
            (false, '\u{8}') | (true, 'h') => Self::RemoveCharacter,
            (true, 'w') => Self::RemoveWord,
            (true, 'u') => Self::RemoveLine,
            (true, 'c') if mode.stops => Self::Stop(Stop::CtrlC),
            (true, 'c') => Self::Text('\u{3}'),
            (true, '\\') => Self::Stop(Stop::CtrlBackslash),
            (false, '\u{1b}') | (true, _) => Self::Nothing,
            (false, _) => Self::Text(character),
        }
    }
}

/// Which bytes a key in the queue stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// Its character. In a line, that is so also with Shift and Tab.
    Text,
    /// None: Ctrl+D in a line.
    End,
    /// Those of the [table](table::bytes).
    Key {
        /// What the mode has said about Enter when it was typed.
        enter_is_10: bool,
    },
    /// Its character, but nobody has pressed it: the terminal has answered a code.
    Answer,
}

/// What belongs to a key that `read` can return, or that is in the unfinished line.
#[derive(Clone, Copy, Debug)]
struct Unread {
    /// Its bytes.
    form: Form,
    /// Whether a line ends behind it, also without the byte 10.
    ends_line: bool,
}

impl Unread {
    /// Returns the bytes of a key.
    fn bytes(self, key: Key) -> Bytes {
        match (self.form, key.code) {
            (Form::Text | Form::Answer, KeyCode::Character(character)) => {
                Bytes::new(format_args!("{character}"))
            }
            (Form::Key { enter_is_10 }, _) => table::bytes(key, enter_is_10),
            _ => Bytes::NONE,
        }
    }
}

/// The keys that nobody has read, and who may read them.
///
/// There is one queue for all three ways of reading. A line and the bytes are stored as the keys
/// from which they were made. So changing to keys loses nothing.
#[derive(Debug, Default)]
pub(crate) struct Input {
    /// The keys, at most [`MAX_KEYS`]. An answer of the terminal has one for each byte.
    keys: VecDeque<Key>,
    /// What belongs to each of them, in the same order. Empty while a program reads by keys.
    unread: VecDeque<Unread>,
    /// How many of them, from the start, `read` can return. By lines, these are the finished
    /// ones. As bytes, it is all of them, and 0 while a program reads by keys.
    finished: usize,
    /// How many bytes the text of the unfinished line has.
    length: usize,
    /// How many bytes of the first key have been read. Only a program that asks for very few bytes
    /// gets a part of them.
    read: usize,
    /// What the terminal does with keys, unless a program reads by keys.
    mode: Mode,
    /// Who reads by keys.
    holder: Option<ProgramNumber>,
    /// Who decides what happens when somebody wants to stop a program.
    controller: Option<ProgramNumber>,
    /// What was pressed last for that, if the controller has not asked since.
    stop: Option<Stop>,
}

impl Input {
    /// Takes a key.
    pub(crate) fn press(&mut self, key: Key) -> Effect {
        let meaning = Meaning::of(key, self.mode);
        if self.holder.is_some() {
            let is_for_holder = self.holder == self.controller;
            return match meaning {
                Meaning::Stop(stop @ Stop::CtrlBackslash) if !is_for_holder => self.stop(stop, 0),
                _ if self.keep(key, None) => Effect::IsKey,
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
        if self.mode.by_lines {
            self.press_in_line(key, meaning)
        } else {
            self.press_as_bytes(key)
        }
    }

    /// Takes a key that becomes bytes at once.
    fn press_as_bytes(&mut self, key: Key) -> Effect {
        let unread = Unread {
            form: self.table_form(),
            ends_line: false,
        };
        let bytes = unread.bytes(key);
        if bytes == Bytes::NONE || !self.keep(key, Some(unread)) {
            return Effect::Nothing;
        }
        self.finished = self.keys.len();
        Effect::Became(bytes)
    }

    /// Takes a key for the line.
    fn press_in_line(&mut self, key: Key, meaning: Meaning) -> Effect {
        if self.keys.len() >= MAX_KEYS {
            return Effect::Nothing;
        }
        // Enter, Ctrl+J and Ctrl+C can stand for another character than their own.
        let form = |character| {
            if key.code == KeyCode::Character(character) {
                Form::Text
            } else {
                self.table_form()
            }
        };
        match meaning {
            Meaning::Text(character) => {
                let length = self.length + character.len_utf8();
                let unread = Unread {
                    form: form(character),
                    ends_line: false,
                };
                if length > MAX_TEXT || !self.keep(key, Some(unread)) {
                    return Effect::Nothing;
                }
                self.length = length;
                Effect::Joined(character)
            }
            Meaning::End { by_enter } => {
                let unread = Unread {
                    form: if by_enter { form('\n') } else { Form::End },
                    ends_line: true,
                };
                if !self.keep(key, Some(unread)) {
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

    /// Returns the form of a key that becomes the bytes of the table now.
    const fn table_form(&self) -> Form {
        Form::Key {
            enter_is_10: self.mode.enter_is_10,
        }
    }

    /// Puts a key into the queue, with what belongs to it unless a program reads by keys. Returns
    /// `false` if there is no place or no memory for it.
    fn keep(&mut self, key: Key, unread: Option<Unread>) -> bool {
        let has_room = self.has_room(1);
        if has_room {
            self.keys.push_back(key);
            self.unread.extend(unread);
        }
        has_room
    }

    /// Returns whether there are place and memory for so many more keys.
    fn has_room(&mut self, count: usize) -> bool {
        self.keys.len() + count <= MAX_KEYS
            && self.keys.try_reserve(count).is_ok()
            && self.unread.try_reserve(count).is_ok()
    }

    /// Answers a code that a program has printed, as if somebody had typed the answer. Each byte
    /// counts as one key. Returns `false` if the terminal does not read as bytes, or if there is
    /// too little room for the whole answer. Then nothing happens.
    pub(crate) fn answer(&mut self, bytes: &[u8]) -> bool {
        if self.mode.by_lines || self.holder.is_some() || !self.has_room(bytes.len()) {
            return false;
        }
        for byte in bytes {
            self.keys
                .push_back(Key::new(KeyCode::Character(char::from(*byte))));
            self.unread.push_back(Unread {
                form: Form::Answer,
                ends_line: false,
            });
        }
        self.finished = self.keys.len();
        true
    }

    /// Throws away the answers that nobody has read. An answer has one byte for each key, so none
    /// has been read in part.
    fn drop_answers(&mut self) {
        let is_typed = |unread: &Unread| unread.form != Form::Answer;
        let mut unread = self.unread.iter();
        self.keys.retain(|_| unread.next().is_none_or(is_typed));
        self.unread.retain(is_typed);
    }

    /// Throws away all that nobody has read.
    pub(crate) fn forget(&mut self) {
        self.keys.clear();
        self.unread.clear();
        (self.read, self.finished, self.length) = (0, 0, 0);
    }

    /// Returns the mode.
    pub(crate) const fn mode(&self) -> Mode {
        self.mode
    }

    /// Changes the mode. While a program reads by keys, that matters only afterwards.
    pub(crate) fn set_mode(&mut self, mode: Mode) {
        let before = mem::replace(&mut self.mode, mode);
        if self.holder.is_some() || before.by_lines == mode.by_lines {
            return;
        }
        if mode.by_lines {
            self.drop_answers();
            // What comes next is a line of its own.
            if let Some(last) = self.unread.back_mut() {
                last.ends_line = true;
            }
        } else {
            let form = self.table_form();
            for unread in &mut self.unread {
                unread.ends_line = false;
                if unread.form == Form::End {
                    // Ctrl+D is the byte 4 in the table.
                    unread.form = form;
                }
            }
        }
        self.finished = self.keys.len();
        self.length = 0;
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
        let left = self.keys.len() - count;
        self.unread.truncate(left);
        for key in self.keys.drain(left..) {
            if let KeyCode::Character(character) = key.code {
                self.length = self.length.saturating_sub(character.len_utf8());
            }
        }
        match count {
            0 => Effect::Nothing,
            _ => Effect::Removed(count),
        }
    }

    /// Returns whether `read` would return something at once, which can also be the end.
    pub(crate) const fn has_line(&self) -> bool {
        self.finished > 0
    }

    /// Copies what `read` returns, as far as it fits: the first finished line, or all bytes.
    /// Returns how many bytes that are. [`take_text`](Self::take_text) removes them.
    pub(crate) fn text(&self, copy: &mut [u8]) -> usize {
        let mut count = 0;
        let mut skipped = self.read;
        let keys = self.keys.iter().zip(&self.unread);
        for (key, unread) in keys.take(self.finished) {
            let bytes = unread.bytes(*key);
            for byte in bytes.as_slice().iter().skip(skipped) {
                let Some(place) = copy.get_mut(count) else {
                    return count;
                };
                *place = *byte;
                count += 1;
            }
            skipped = 0;
            if self.ends_line(*unread, bytes) {
                break;
            }
        }
        count
    }

    /// Returns whether one `read` stops behind this key.
    fn ends_line(&self, unread: Unread, bytes: Bytes) -> bool {
        // Bytes from before the mode has changed can have the byte 10 in the middle.
        self.mode.by_lines && (unread.ends_line || bytes.as_slice().last() == Some(&b'\n'))
    }

    /// Removes the first bytes that [`text`](Self::text) has copied, because a program has got
    /// them. A Ctrl+D behind them goes too, or the next program would take it for the end.
    pub(crate) fn take_text(&mut self, mut count: usize) {
        while self.finished > 0
            && let Some((key, unread)) = self.keys.front().zip(self.unread.front())
        {
            let bytes = unread.bytes(*key);
            let is_last = self.ends_line(*unread, bytes);
            let length = bytes.as_slice().len() - self.read;
            if count < length {
                self.read += count;
                return;
            }
            count -= length;
            self.read = 0;
            self.finished -= 1;
            self.keys.pop_front();
            self.unread.pop_front();
            if is_last {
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
                    // A program has read a part of this key. So it is not typed again.
                    self.keys.pop_front();
                    self.unread.pop_front();
                }
                self.drop_answers();
                self.unread.clear();
                (self.read, self.finished, self.length) = (0, 0, 0);
            }
            Way::Keys => {}
        }
        self.holder = Some(program);
        Ok(VecDeque::new())
    }

    /// Reads as the mode says again if this program reads by keys, and returns its keys as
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
