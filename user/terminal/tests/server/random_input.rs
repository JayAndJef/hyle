//! Random keys for several programs that read in all three ways, compared with a list of what was
//! typed and a list of keys.

use std::collections::VecDeque;

use abi::SlotName;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::Error;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{MAX_WAITING, Stop, Way};
use runtime::stand_in::StandIn;

use crate::bytes::expected;
use crate::common::{
    BACKSPACE, ENTER, ENTER_IS_10, INIT, LINES, PAGE_DOWN, PAGE_UP, Program, Reading, STOPS, UP,
    USUAL, World, ctrl, key, refused,
};

/// A key that waits for a program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Expected {
    /// It was pressed while a program had the keys, or while the terminal read as bytes.
    Pressed(Key),
    /// It was a character of a line, or Enter. The page does not say whether it still says that
    /// Shift was held down.
    Typed(char),
    /// It has ended a line, or was the end. A capital `D` means the same.
    End,
}

impl Expected {
    /// Returns whether the program can get this key.
    fn fits(self, key: Key) -> bool {
        match self {
            Self::Pressed(expected) => key == expected,
            Self::Typed(character) => {
                key.code == KeyCode::Character(character) && !key.ctrl && !key.alt
            }
            Self::End => [ctrl('d'), ctrl('D')].contains(&Key {
                shift: false,
                ..key
            }),
        }
    }

    /// Returns the key that is typed if nobody has fetched it.
    fn key(self) -> Key {
        match self {
            Self::Pressed(key) => key,
            Self::Typed(character) => key(character),
            Self::End => ctrl('d'),
        }
    }

    /// Returns whether it means the same in both ways: it joins a line, or finishes it.
    fn is_plain(self) -> bool {
        match self {
            Self::Pressed(key) => {
                let is_character = matches!(key.code, KeyCode::Character(code) if code >= ' ');
                (is_character || key == ENTER) && !key.ctrl && !key.alt
            }
            Self::Typed(_) => true,
            Self::End => false,
        }
    }
}

/// What the controller hears from `next_stop`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stopped {
    /// This.
    Is(Option<Stop>),
    /// The page does not say it, because there was no controller when somebody pressed the keys.
    Unsure,
}

/// Something that was typed and that nobody has read.
#[derive(Clone, Debug)]
struct Item {
    /// What it is for a program that reads by keys.
    key: Expected,
    /// The bytes of it that are left. A Ctrl+D has none, as long as the terminal reads by lines.
    bytes: Vec<u8>,
    /// Whether some of its bytes were read.
    is_started: bool,
    /// Whether a line ends behind it.
    ends_line: bool,
    /// Whether the terminal has read as bytes since it was typed. The page does not say whether the
    /// lines from before are still lines then, or whether a byte 10 ends one.
    is_raw: bool,
}

/// The input of the terminal as the page describes it.
#[derive(Clone, Debug)]
struct Model {
    controller: Option<u64>,
    /// How the terminal works, as for `set_mode`.
    mode: u64,
    /// The program that has the keys.
    owner: Option<u64>,
    /// What this program has not fetched.
    keys: VecDeque<Expected>,
    /// What was typed and not read, if no program has the keys.
    typed: VecDeque<Item>,
    /// How many of them are finished, so that `read` returns them.
    finished: usize,
    /// Who waits, and for how many bytes at most.
    waiting: VecDeque<(u64, usize)>,
    stopped: Stopped,
    /// Whether the controller must have been signalled since the last comparison.
    signals_controller: bool,
    /// The same for the program with the keys.
    signals_owner: bool,
    /// Whether something has happened of which the page does not say what it means.
    is_open: bool,
}

impl Model {
    fn new() -> Self {
        Self {
            controller: None,
            mode: USUAL,
            owner: None,
            keys: VecDeque::new(),
            typed: VecDeque::new(),
            finished: 0,
            waiting: VecDeque::new(),
            stopped: Stopped::Is(None),
            signals_controller: false,
            signals_owner: false,
            is_open: false,
        }
    }

    /// Whether the mode has this bit.
    fn has(&self, bit: u64) -> bool {
        self.mode & bit != 0
    }

    /// Somebody wants to stop the running program.
    fn stop(&mut self, stop: Stop) {
        if self.controller.is_some() {
            self.stopped = Stopped::Is(Some(stop));
            self.signals_controller = true;
        } else {
            self.stopped = Stopped::Unsure;
        }
    }

    /// Somebody presses a key.
    fn press(&mut self, key: Key) {
        if [PAGE_UP, PAGE_DOWN].contains(&key) {
            return;
        }
        if self.owner.is_none() {
            return self.type_key(key);
        }
        if key == ctrl('\\') && self.owner != self.controller {
            return self.stop(Stop::CtrlBackslash);
        }
        self.keys.push_back(Expected::Pressed(key));
        self.signals_owner = true;
    }

    /// Somebody presses a key while no program reads by keys.
    fn type_key(&mut self, key: Key) {
        if self.has(LINES) {
            self.press_in_line(key);
        } else {
            self.press_as_bytes(key);
        }
    }

    /// Adds something that was typed.
    fn add(&mut self, key: Expected, bytes: Vec<u8>) {
        let is_raw = !self.has(LINES);
        self.typed.push_back(Item {
            key,
            bytes,
            is_started: false,
            ends_line: false,
            is_raw,
        });
        if is_raw {
            self.finished = self.typed.len();
        }
    }

    /// Somebody presses a key while the terminal reads as bytes.
    fn press_as_bytes(&mut self, key: Key) {
        let is = |character| {
            let held = Key {
                shift: false,
                ..key
            };
            [ctrl(character), ctrl(character.to_ascii_uppercase())].contains(&held)
        };
        let stops = [('c', self.has(STOPS)), ('\\', true)];
        let stops = stops.map(|(character, stops)| stops && is(character));
        // What does Alt change about the two keys that stop a program?
        let without_alt =
            KeyCode::Character('c') == key.code || KeyCode::Character('\\') == key.code;
        self.is_open |= key.alt && key.ctrl && without_alt;
        match stops {
            [true, _] => return self.stop(Stop::CtrlC),
            [_, true] => return self.stop(Stop::CtrlBackslash),
            _ => {}
        }
        match expected(key, self.has(ENTER_IS_10)) {
            None => self.is_open = true,
            Some(bytes) if bytes.is_empty() => {}
            Some(bytes) => self.add(Expected::Pressed(key), bytes),
        }
    }

    /// Returns the characters of the unfinished line.
    fn line(&self) -> String {
        let line = self.typed.iter().skip(self.finished);
        let bytes = line.flat_map(|item| item.bytes.clone()).collect();
        String::from_utf8(bytes).unwrap()
    }

    /// Removes characters from the end of the unfinished line, until it has only so many.
    fn shorten(&mut self, count: usize) {
        self.typed.truncate(self.finished + count);
    }

    /// Somebody presses a key while the terminal reads by lines.
    fn press_in_line(&mut self, key: Key) {
        let KeyCode::Character(character) = key.code else {
            return;
        };
        if key.alt || character == '\u{1b}' {
            return;
        }
        let count = self.typed.len() - self.finished;
        if key.ctrl {
            match character.to_ascii_lowercase() {
                'h' => self.shorten(count.saturating_sub(1)),
                'u' => self.shorten(0),
                'w' => {
                    let line = self.line();
                    let words = line.trim_end_matches(' ');
                    // Is a tab a part of a word, or a byte below 32? And what are spaces without a
                    // word?
                    self.is_open |=
                        line.contains(char::is_control) || (words.is_empty() && !line.is_empty());
                    let start = words.rfind(' ').map_or(0, |space| space + 1);
                    self.shorten(line[..start].chars().count());
                }
                'd' => {
                    self.add(Expected::End, Vec::new());
                    self.finish();
                }
                'c' if self.has(STOPS) => {
                    self.shorten(0);
                    self.stop(Stop::CtrlC);
                }
                // Otherwise, "Ctrl+C is the character 3".
                'c' => self.add(Expected::Pressed(key), vec![3]),
                // "That does not finish the line, but Ctrl+J does." Does it do so too if Enter
                // finishes the line?
                'j' if self.has(ENTER_IS_10) => self.is_open = true,
                'j' => {
                    self.add(Expected::Pressed(key), vec![10]);
                    self.finish();
                }
                '\\' => self.stop(Stop::CtrlBackslash),
                _ => {}
            }
            return;
        }
        match character {
            '\u{8}' => self.shorten(count.saturating_sub(1)),
            '\n' if self.has(ENTER_IS_10) => {
                self.add(Expected::Typed('\n'), vec![10]);
                self.finish();
            }
            '\n' => self.add(Expected::Typed('\n'), vec![13]),
            _ => self.add(Expected::Typed(character), character.to_string().into()),
        }
    }

    /// The line is finished.
    fn finish(&mut self) {
        self.finished = self.typed.len();
        if let Some(last) = self.typed.back_mut() {
            last.ends_line = true;
        }
    }

    /// Whether `read` would not wait.
    fn is_readable(&self) -> bool {
        self.owner.is_none() && self.finished > 0
    }

    /// Returns how many bytes `read` may return, if it does not wait and asks for `most`. Mostly
    /// that is only one number.
    fn counts(&self, most: usize) -> Vec<usize> {
        let mut counts = Vec::new();
        let mut count = 0;
        for item in self.typed.iter().take(self.finished) {
            count += item.bytes.len();
            if !self.has(LINES) {
                // "There can be fewer than the program has asked for, also if more follow."
                return (1..=most.min(self.bytes_left())).collect();
            }
            if item.ends_line || (item.is_raw && item.bytes.ends_with(b"\n")) {
                counts.push(count.min(most));
                if !item.is_raw || count >= most {
                    break;
                }
            }
        }
        counts
    }

    /// Returns how many finished bytes there are.
    fn bytes_left(&self) -> usize {
        let finished = self.typed.iter().take(self.finished);
        finished.map(|item| item.bytes.len()).sum()
    }

    /// Somebody has read so many bytes. Returns what they must be.
    fn take(&mut self, count: usize) -> Vec<u8> {
        let mut taken = Vec::new();
        while let Some(item) = self.typed.front_mut().filter(|_| self.finished > 0) {
            // The end alone is 0 bytes. Behind text, it only finishes the line.
            let is_end = item.bytes.is_empty();
            if !is_end && taken.len() == count {
                break;
            }
            let here = (count - taken.len()).min(item.bytes.len());
            taken.extend(item.bytes.drain(..here));
            item.is_started = true;
            if !item.bytes.is_empty() {
                break;
            }
            let ends_line = item.ends_line;
            self.typed.pop_front();
            self.finished -= 1;
            if is_end || (ends_line && taken.len() == count) {
                break;
            }
        }
        taken
    }

    /// The mode changes.
    fn set_mode(&mut self, mode: u64) {
        let had_lines = self.has(LINES);
        self.mode = mode;
        // While a program reads by keys, nothing else is there.
        match (had_lines, self.has(LINES)) {
            // "What was typed and not read can be read at once, also the unfinished line. A Ctrl+D
            // that nobody has read becomes the byte 4."
            (true, false) => {
                for item in &mut self.typed {
                    item.is_raw = true;
                    if item.key == Expected::End {
                        item.bytes = vec![4];
                    }
                }
                self.finished = self.typed.len();
            }
            // "Unread bytes stay as they are, and count as finished."
            (false, true) => self.finish(),
            _ => {}
        }
    }

    /// "All that was typed and that nobody has read is gone, in all three ways of reading."
    fn forget(&mut self) {
        self.keys.clear();
        self.typed.clear();
        self.finished = 0;
    }

    /// Makes sure that these bytes may be the answer to a program that asks for `most`.
    fn check_read(&mut self, most: usize, bytes: &[u8]) {
        let counts = self.counts(most);
        assert!(
            counts.contains(&bytes.len()),
            "{bytes:?}, but {counts:?} bytes are possible: {self:?}"
        );
        assert_eq!(self.take(bytes.len()), bytes);
    }

    /// Whoever sends a request does not wait for an older one any more.
    fn speak(&mut self, program: u64) -> bool {
        let count = self.waiting.len();
        self.waiting.retain(|(waiting, _)| *waiting != program);
        self.waiting.len() < count
    }

    /// A program gets the keys, from now on or from another one.
    fn take_keys(&mut self, program: u64) {
        if self.owner.is_none() {
            self.keys.extend(self.typed.drain(..).map(|item| item.key));
            self.finished = 0;
        }
        self.owner = Some(program);
        self.signals_owner |= !self.keys.is_empty();
    }

    /// The terminal reads by lines or as bytes again.
    fn leave_keys(&mut self) {
        self.owner = None;
        for key in std::mem::take(&mut self.keys) {
            let count = self.typed.len();
            self.type_key(key.key());
            // What was unsure about it before still is.
            if !matches!(key, Expected::Pressed(_)) && self.typed.len() > count {
                self.typed[count].key = key;
            }
        }
    }

    /// Returns whether the page says what happens if the keys that are left are typed.
    fn can_leave_keys(&self) -> bool {
        let mut trial = self.clone();
        trial.leave_keys();
        !trial.is_open
    }

    /// Returns whether somebody has read only a part of a key. The page does not say which key the
    /// rest would be.
    fn is_within_key(&self) -> bool {
        self.typed.front().is_some_and(|item| item.is_started)
    }
}

/// A program, with its request that waits.
struct Reader<'w, 'r> {
    program: Program<'w, 'r>,
    reading: Option<Reading<'w, 'r>>,
    /// Where it hears of keys or of stops.
    notification: SlotName,
}

/// The model next to the server.
struct Both<'w, 'r> {
    world: &'w World<'r>,
    model: Model,
    /// The programs. The controller has the first place.
    readers: Vec<Option<Reader<'w, 'r>>>,
    /// The number for the next program.
    next: u64,
}

/// How many programs there are at once. More than can wait.
const PROGRAMS: usize = MAX_WAITING + 2;

impl<'w, 'r> Both<'w, 'r> {
    fn new(world: &'w World<'r>) -> Self {
        let mut both = Self {
            world,
            model: Model::new(),
            readers: (0..PROGRAMS).map(|_| None).collect(),
            next: 100,
        };
        both.name_controller();
        both
    }

    /// Returns the number of a program.
    fn number(&self, index: usize) -> Option<u64> {
        self.readers[index]
            .as_ref()
            .map(|reader| reader.program.number)
    }

    /// Adds a program that the server knows already.
    fn add(&mut self, index: usize, program: Program<'w, 'r>) {
        let notification = program.listen(self.world);
        // So that opening it later is no request of its own.
        program.buffer();
        self.readers[index] = Some(Reader {
            program,
            reading: None,
            notification,
        });
    }

    /// Makes sure that there is a program at this place. Returns `false` if nobody can start one.
    fn start(&mut self, index: usize) -> bool {
        if self.readers[index].is_some() {
            return true;
        }
        let Some(controller) = self.model.controller.filter(|_| index > 0) else {
            return false;
        };
        self.speak(0);
        let tool = self.world.tool_of(controller, self.next);
        self.next += 1;
        self.add(index, tool);
        true
    }

    /// Must be called before a program sends anything. Its older request gets `Gone`.
    fn speak(&mut self, index: usize) {
        let reader = self.readers[index].as_mut().unwrap();
        let did_wait = self.model.speak(reader.program.number);
        assert_eq!(did_wait, reader.reading.is_some());
        if let Some(reading) = reader.reading.take() {
            assert_eq!(reader.program.result(&reading), None);
            assert!(
                reader
                    .program
                    .client
                    .ask(protocol::streams::Request::Describe)
                    .is_ok()
            );
            let gone = Some(refused(Error::Gone));
            assert_eq!(reader.program.result(&reading), gone);
        }
    }

    /// The place of the program that has the keys.
    fn owner(&self) -> Option<usize> {
        let owner = self.model.owner?;
        (0..PROGRAMS).find(|index| self.number(*index) == Some(owner))
    }

    /// The program with the keys fetches up to `count` of them.
    fn fetch(&mut self, count: usize) {
        let index = self.owner().unwrap();
        self.speak(index);
        for _ in 0..count {
            let expected = self.model.keys.pop_front();
            let key = self.readers[index]
                .as_ref()
                .unwrap()
                .program
                .next_key()
                .unwrap();
            let fits = match (expected, key) {
                (None, None) => return,
                (Some(expected), Some(key)) => expected.fits(key),
                _ => false,
            };
            assert!(fits, "expected {expected:?}, and got {key:?}");
        }
    }

    /// The keys are typed after the next request, or go to another program. If the page does not
    /// say what that means for one of them, the program fetches all of them first.
    fn prepare_change(&mut self, must_be_plain: bool) {
        let keys = &self.model.keys;
        let is_plain = keys.iter().all(|key| key.is_plain());
        if self.model.owner.is_some()
            && (!self.model.can_leave_keys() || (must_be_plain && !is_plain))
        {
            self.fetch(usize::MAX);
        }
    }

    /// Presses those keys of which the page says what they do.
    fn press(&mut self, keys: Vec<Key>) {
        for key in keys {
            let mut trial = self.model.clone();
            trial.press(key);
            if !trial.is_open {
                self.model = trial;
                self.world.press_silently([key]);
            }
        }
    }

    fn read(&mut self, index: usize, most: usize) {
        self.speak(index);
        let number = self.number(index).unwrap();
        let is_refused = !self.model.is_readable() && self.model.waiting.len() == MAX_WAITING;
        if !is_refused {
            self.model.waiting.push_back((number, most));
        }
        let reader = self.readers[index].as_mut().unwrap();
        let reading = reader.program.read(most as u64);
        if is_refused {
            let refusal = Some(refused(Error::LimitReached));
            assert_eq!(reader.program.result(&reading), refusal);
        } else {
            reader.reading = Some(reading);
        }
    }

    fn set_way(&mut self, index: usize, way: Way) {
        let number = self.number(index);
        let (owner, is_controller) = (self.model.owner, self.model.controller == number);
        let is_other = owner.is_some() && owner != number;
        if way == Way::Keys {
            while owner.is_none() && self.model.is_within_key() {
                self.read(index, 1);
                self.compare();
            }
        }
        if (way == Way::Keys && is_other && is_controller) || (way == Way::Lines && !is_other) {
            self.prepare_change(way == Way::Keys);
        }
        self.speak(index);
        let result = self.readers[index].as_ref().unwrap().program.set_way(way);
        if is_other && !is_controller {
            assert_eq!(result, refused(Error::AlreadyExists));
            return;
        }
        assert_eq!(result, Ok(()));
        if is_controller {
            self.model.stopped = Stopped::Is(None);
        }
        match way {
            Way::Keys => self.model.take_keys(number.unwrap()),
            Way::Lines if !is_other => self.model.leave_keys(),
            Way::Lines => {}
        }
    }

    /// Reads without waiting.
    fn read_now(&mut self, index: usize, most: usize) {
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        let result = program.read_now(most as u64);
        if self.model.is_readable() {
            self.model.check_read(most, &result.unwrap());
        } else {
            assert_eq!(result, refused(Error::NotYet));
        }
    }

    fn ready(&mut self, index: usize) {
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        assert_eq!(program.can_read(), self.model.is_readable());
    }

    fn set_mode(&mut self, index: usize, mode: u64) {
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        program.set_mode(mode);
        assert_eq!(program.mode(), Ok((mode, 0)));
        self.model.set_mode(mode);
    }

    fn forget(&mut self, index: usize) {
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        assert_eq!(program.forget(), Ok(()));
        self.model.forget();
    }

    fn next_key(&mut self, index: usize, count: usize) {
        if self.model.owner == self.number(index) {
            return self.fetch(count);
        }
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        assert_eq!(program.next_key(), refused(Error::NotAllowed));
    }

    fn next_stop(&mut self, index: usize) {
        self.speak(index);
        let program = &self.readers[index].as_ref().unwrap().program;
        let result = program.next_stop();
        if self.model.controller != self.number(index) {
            assert_eq!(result, refused(Error::NotAllowed));
            return;
        }
        match self.model.stopped {
            Stopped::Is(stop) => assert_eq!(result, Ok(stop)),
            Stopped::Unsure => assert!(result.is_ok()),
        }
        self.model.stopped = Stopped::Is(None);
    }

    /// Ends a program, while somebody presses keys. The server hears of both at once, or of the
    /// end only later. Then it finds out that nobody waits when it answers.
    fn end(&mut self, index: usize, keys: Vec<Key>, is_late: bool) {
        let number = self.number(index).unwrap();
        let had_keys = self.model.owner == Some(number);
        if had_keys {
            self.prepare_change(false);
        }
        self.world.server.client(number).end();
        if !is_late {
            self.world.root.end(number);
        }
        self.readers[index] = None;
        self.model.speak(number);
        // The server can look for keys first, or for ends. Then these two can change places.
        let has = |wanted: &[Key]| {
            let old = self.model.keys.iter().map(|key| key.key());
            old.chain(keys.iter().copied())
                .any(|key| wanted.contains(&key))
        };
        let is_unsure = had_keys && has(&[ctrl('c'), ctrl('C')]) && has(&[ctrl('\\')]);
        if index == 0 {
            // "Ctrl+C and Ctrl+\ that it has not fetched stay for the new one."
            self.model.controller = None;
        }
        if had_keys {
            self.model.leave_keys();
        }
        self.press(keys);
        if is_unsure {
            self.model.stopped = Stopped::Unsure;
        }
        self.world.server.signal(2);
        if is_late {
            self.world.root.end(number);
            self.world.server.signal(1);
        }
    }

    /// `init` names a new controller, whether or not the old one has ended.
    fn name_controller(&mut self) {
        let mut reading = None;
        if let Some(old) = self.model.controller {
            if self.model.owner == Some(old) {
                // Are they typed before or after the mode is the usual one again?
                if self.model.mode != USUAL {
                    self.fetch(usize::MAX);
                }
                self.prepare_change(false);
            }
            self.model.speak(old);
            reading = self.readers[0].as_mut().unwrap().reading.take();
        }
        let number = self.next;
        self.next += 1;
        assert_eq!(self.world.control(INIT, number), Ok(()));
        let old = self.model.controller.replace(number);
        // "The terminal starts afresh for the new one: the mode is 15."
        self.model.set_mode(USUAL);
        if old.is_some() {
            if self.model.owner == old {
                self.model.leave_keys();
            }
            let reader = self.readers[0].take().unwrap();
            // "The Notification that the old one has sent with `listen` is deleted."
            assert_eq!(self.world.server.held(reader.notification), 0);
            let old = reader.program;
            // "If it waits in `read`, it gets `NotFound`."
            if let Some(reading) = reading {
                assert_eq!(old.result(&reading), Some(refused(Error::NotFound)));
            }
            assert_eq!(old.next_key(), refused(Error::NotAllowed));
            assert_eq!(old.next_stop(), refused(Error::NotAllowed));
        }
        // It hears of no signal from before.
        self.model.signals_controller = false;
        let program = self.world.program(number);
        self.add(0, program);
    }

    /// Returns how often each program has been signalled.
    fn signals(&self) -> Vec<(u64, u64)> {
        let readers = self.readers.iter().flatten();
        let signals = readers.map(|reader| {
            let count = self.world.server.signals(reader.notification);
            (reader.program.number, count)
        });
        signals.collect()
    }

    /// Makes sure that everybody has got what the model has given out, and that all others wait.
    fn compare(&mut self) {
        while self.model.is_readable() {
            let Some((number, most)) = self.model.waiting.pop_front() else {
                break;
            };
            let mut readers = self.readers.iter_mut().flatten();
            let reader = readers.find(|reader| reader.program.number == number);
            let reader = reader.unwrap();
            let reading = reader.reading.take().unwrap();
            let result = reader.program.result(&reading);
            let bytes = result.unwrap_or_else(|| panic!("program {number} still waits"));
            self.model.check_read(most, &bytes.unwrap());
        }
        for reader in self.readers.iter().flatten() {
            if let Some(reading) = &reader.reading {
                let result = reader.program.result(reading);
                assert_eq!(result, None, "program {}", reader.program.number);
            }
        }
    }

    /// Makes sure that whoever has to hear of something was signalled.
    fn compare_signals(&mut self, before: &[(u64, u64)]) {
        let after = self.signals();
        let signalled = |program: Option<u64>| {
            let count = |all: &[(u64, u64)]| {
                let one = all.iter().find(|(number, _)| Some(*number) == program);
                one.map(|(_, count)| *count)
            };
            // One that is new or has ended cannot be compared.
            count(before)
                .zip(count(&after))
                .is_none_or(|(before, after)| after > before)
        };
        let controller = std::mem::take(&mut self.model.signals_controller);
        assert!(
            !controller || signalled(self.model.controller),
            "the controller"
        );
        let owner = std::mem::take(&mut self.model.signals_owner);
        assert!(
            !owner || signalled(self.model.owner),
            "the program with the keys"
        );
    }

    /// A program does something, if there can be one at this place.
    fn act(&mut self, index: usize, action: Action) {
        if !self.start(index) {
            return;
        }
        match action {
            Action::Read(most) => self.read(index, most),
            Action::SetWay(way) => self.set_way(index, way),
            Action::NextKey(count) => self.next_key(index, count),
            Action::NextStop => self.next_stop(index),
            Action::ReadNow(most) => self.read_now(index, most),
            Action::Ready => self.ready(index),
            Action::SetMode(mode) => self.set_mode(index, mode),
            Action::Forget => self.forget(index),
            Action::End(keys, is_late) => self.end(index, keys, is_late),
        }
    }

    /// Carries out one step in both.
    fn step(&mut self, step: Step) {
        let before = self.signals();
        match step {
            Step::Press(keys) => {
                self.press(keys);
                self.world.server.signal(2);
            }
            Step::NewController => self.name_controller(),
            Step::Program(index, action) => self.act(index, action),
            Step::Owner(action) => {
                if let Some(index) = self.owner() {
                    self.act(index, action);
                }
            }
            Step::AllRead(most) => {
                for index in 0..PROGRAMS {
                    self.act(index, Action::Read(most));
                    self.compare();
                }
            }
        }
        self.compare();
        self.compare_signals(&before);
    }

    /// Reads and fetches all that is left. So a loss at the end is noticed too.
    fn finish(&mut self) {
        if self.model.controller.is_none() {
            self.name_controller();
        }
        // Whoever still waits gets nothing any more.
        self.set_way(0, Way::Keys);
        self.compare();
        // One more than there are, which must be nothing.
        self.fetch(usize::MAX);
        self.set_way(0, Way::Lines);
        self.compare();
    }
}

/// What a program does.
#[derive(Clone, Debug)]
enum Action {
    Read(usize),
    SetWay(Way),
    /// So many requests for a key, at most.
    NextKey(usize),
    NextStop,
    ReadNow(usize),
    Ready,
    SetMode(u64),
    Forget,
    /// It ends, and meanwhile these keys are pressed. Says whether the root program tells of the
    /// end only after the keys.
    End(Vec<Key>, bool),
}

/// What happens in the random test.
#[derive(Clone, Debug)]
enum Step {
    Press(Vec<Key>),
    Program(usize, Action),
    /// The program that has the keys does something, if there is one.
    Owner(Action),
    /// All programs read one after the other, so that some have to wait and one is refused.
    AllRead(usize),
    NewController,
}

/// A key. Whatever has a meaning in one of the two ways comes often.
fn any_key() -> impl Strategy<Value = Key> {
    let shift = |character| Key {
        shift: true,
        ..key(character)
    };
    let alt = |character| Key {
        alt: true,
        ..key(character)
    };
    let f5 = Key::new(KeyCode::Special(Special::F5));
    let page_up = Key::new(KeyCode::Special(Special::PageUp));
    prop_oneof![
        20 => prop::char::range('a', 'z').prop_map(key),
        3 => select(vec![key('é'), key('漢'), shift('A'), shift('D'), key('\t')]),
        5 => Just(key(' ')),
        8 => Just(ENTER),
        3 => select(vec![BACKSPACE, ctrl('h')]),
        3 => select(vec![ctrl('w'), ctrl('u')]),
        3 => select(vec![ctrl('d'), ctrl('D')]),
        2 => select(vec![ctrl('c'), ctrl('C')]),
        2 => select(vec![ctrl('j'), ctrl('m')]),
        1 => Just(ctrl('\\')),
        2 => select(vec![UP, f5, page_up, PAGE_UP, PAGE_DOWN, key('\u{1b}'), ctrl('a'), alt('c')]),
    ]
}

/// A mode. Lines and bytes come equally often, and the others are mostly as usual.
fn any_mode() -> impl Strategy<Value = u64> {
    prop_oneof![
        2 => Just(USUAL),
        2 => Just(USUAL - LINES),
        3 => 0_u64..16,
    ]
}

/// What a program does. The controller changes the way more often than others.
fn action() -> impl Strategy<Value = Action> {
    let most = prop_oneof![2 => 1_usize..5, 2 => Just(100)];
    prop_oneof![
        16 => most.prop_map(Action::Read),
        2 => Just(Action::SetWay(Way::Keys)),
        3 => Just(Action::SetWay(Way::Lines)),
        3 => (1_usize..8).prop_map(Action::NextKey),
        1 => Just(Action::NextStop),
        3 => prop_oneof![1_usize..5, Just(100)].prop_map(Action::ReadNow),
        1 => Just(Action::Ready),
        4 => any_mode().prop_map(Action::SetMode),
        1 => Just(Action::Forget),
        2 => (vec(any_key(), 0..4), any::<bool>())
            .prop_map(|(keys, is_late)| Action::End(keys, is_late)),
    ]
}

/// Any step.
fn step() -> impl Strategy<Value = Step> {
    let controller = prop_oneof![
        2 => Just(Action::SetWay(Way::Keys)),
        1 => Just(Action::SetWay(Way::Lines)),
        2 => Just(Action::NextStop),
    ];
    // Without these, the program with the keys would do little with them.
    let owner = prop_oneof![
        3 => (1_usize..8).prop_map(Action::NextKey),
        1 => Just(Action::SetWay(Way::Lines)),
        2 => (vec(any_key(), 0..4), any::<bool>())
            .prop_map(|(keys, is_late)| Action::End(keys, is_late)),
    ];
    prop_oneof![
        20 => vec(any_key(), 1..8).prop_map(Step::Press),
        30 => (0..PROGRAMS, action()).prop_map(|(index, action)| Step::Program(index, action)),
        4 => controller.prop_map(|action| Step::Program(0, action)),
        6 => owner.prop_map(Step::Owner),
        1 => (1_usize..5).prop_map(Step::AllRead),
        1 => Just(Step::NewController),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn no_key_gets_lost_or_comes_twice(steps in vec(step(), 1..80)) {
        let root = StandIn::root();
        let world = World::without_shell(&root, 20, 5);
        let mut both = Both::new(&world);
        for step in steps {
            both.step(step);
        }
        both.finish();
    }
}
