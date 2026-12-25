//! Random keys for several programs that read in both ways, compared with a list of lines and a
//! list of keys.

use std::collections::VecDeque;

use abi::SlotName;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::Error;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{MAX_WAITING, Stop, Way};
use runtime::stand_in::StandIn;

use crate::common::{
    BACKSPACE, ENTER, INIT, PAGE_DOWN, PAGE_UP, Program, Reading, UP, World, ctrl, key, refused,
};

/// A key that waits for a program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Expected {
    /// It was pressed while a program had the keys.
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
    /// The page does not say it, because there was no controller, or a new one has come.
    Unsure,
}

/// A finished line.
#[derive(Clone, Debug)]
struct Line {
    /// What is left of it, with the byte 10 if it has one.
    text: Vec<u8>,
    /// Whether Ctrl+D has finished it.
    has_end: bool,
}

/// The input of the terminal as the page describes it.
#[derive(Clone, Debug)]
struct Model {
    controller: Option<u64>,
    /// The program that has the keys.
    owner: Option<u64>,
    /// What this program has not fetched.
    keys: VecDeque<Expected>,
    /// The finished lines that nobody has read.
    lines: VecDeque<Line>,
    /// The unfinished line.
    line: String,
    /// Who waits, and for how many bytes at most.
    waiting: VecDeque<(u64, usize)>,
    /// Who has got something since the last comparison.
    given: Vec<(u64, Vec<u8>)>,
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
            owner: None,
            keys: VecDeque::new(),
            lines: VecDeque::new(),
            line: String::new(),
            waiting: VecDeque::new(),
            given: Vec::new(),
            stopped: Stopped::Unsure,
            signals_controller: false,
            signals_owner: false,
            is_open: false,
        }
    }

    /// Somebody wants to stop the running program.
    fn stop(&mut self, stop: Stop) {
        if self.controller.is_some() {
            self.stopped = Stopped::Is(Some(stop));
            self.signals_controller = true;
        }
    }

    /// Somebody presses a key.
    fn press(&mut self, key: Key) {
        if [PAGE_UP, PAGE_DOWN].contains(&key) {
            return;
        }
        if self.owner.is_none() {
            return self.press_in_line(key);
        }
        if key == ctrl('\\') && self.owner != self.controller {
            return self.stop(Stop::CtrlBackslash);
        }
        self.keys.push_back(Expected::Pressed(key));
        self.signals_owner = true;
    }

    /// Somebody presses a key while the terminal reads by lines.
    fn press_in_line(&mut self, key: Key) {
        let KeyCode::Character(character) = key.code else {
            return;
        };
        if key.alt || character == '\u{1b}' {
            return;
        }
        if key.ctrl {
            match character.to_ascii_lowercase() {
                'h' => drop(self.line.pop()),
                'u' => self.line.clear(),
                'w' => {
                    let words = self.line.trim_end_matches(' ');
                    // Is a tab a part of a word? And what are spaces without a word?
                    self.is_open |=
                        self.line.contains('\t') || (words.is_empty() && !self.line.is_empty());
                    let start = words.rfind(' ').map_or(0, |space| space + 1);
                    self.line.truncate(start);
                }
                'd' => self.finish(true),
                'c' => {
                    self.line.clear();
                    self.stop(Stop::CtrlC);
                }
                '\\' => self.stop(Stop::CtrlBackslash),
                _ => {}
            }
            return;
        }
        match character {
            '\u{8}' => drop(self.line.pop()),
            '\n' => {
                self.line.push('\n');
                self.finish(false);
            }
            _ => self.line.push(character),
        }
    }

    /// The line is finished.
    fn finish(&mut self, has_end: bool) {
        let text = std::mem::take(&mut self.line).into_bytes();
        self.lines.push_back(Line { text, has_end });
        self.give();
    }

    /// Gives lines to those who wait, as long as there are both.
    fn give(&mut self) {
        while self.owner.is_none() && !self.lines.is_empty() {
            let Some((program, most)) = self.waiting.pop_front() else {
                return;
            };
            let line = &mut self.lines[0];
            let count = most.min(line.text.len());
            let text = line.text.drain(..count).collect();
            if line.text.is_empty() {
                self.lines.pop_front();
            }
            self.given.push((program, text));
        }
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
            for line in self.lines.drain(..) {
                let text = String::from_utf8(line.text).unwrap();
                self.keys.extend(text.chars().map(Expected::Typed));
                self.keys.extend(line.has_end.then_some(Expected::End));
            }
            self.keys.extend(self.line.drain(..).map(Expected::Typed));
        }
        self.owner = Some(program);
        self.signals_owner |= !self.keys.is_empty();
    }

    /// The terminal reads by lines again.
    fn leave_keys(&mut self) {
        self.owner = None;
        for key in std::mem::take(&mut self.keys) {
            self.press_in_line(key.key());
        }
    }

    /// Returns whether the page says what happens if the keys that are left are typed.
    fn can_leave_keys(&self) -> bool {
        let mut trial = self.clone();
        trial.leave_keys();
        !trial.is_open
    }

    /// Returns whether the rest of a line begins within a character. The page does not say which
    /// key that would be.
    fn is_within_character(&self) -> bool {
        let line = self.lines.front();
        line.is_some_and(|line| std::str::from_utf8(&line.text).is_err())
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
        self.model.waiting.push_back((number, most));
        self.model.give();
        let is_refused = self.model.waiting.len() > MAX_WAITING;
        if is_refused {
            self.model.waiting.pop_back();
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
            while owner.is_none() && self.model.is_within_character() {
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
            let refusal = refused(Error::AlreadyExists);
            // The page says both that 0 changes nothing then, and that this is an error.
            let is_right = result == refusal || (way == Way::Lines && result.is_ok());
            assert!(is_right, "{result:?}");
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
            self.model.controller = None;
            self.model.stopped = Stopped::Unsure;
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
        if let Some(old) = self.model.controller {
            // Does it still wait if it uses the stream no more?
            self.speak(0);
            if self.model.owner == Some(old) {
                self.prepare_change(true);
            }
        }
        let number = self.next;
        self.next += 1;
        assert_eq!(self.world.control(INIT, number), Ok(()));
        let old = self.model.controller.replace(number);
        self.model.stopped = Stopped::Unsure;
        if old.is_some() {
            if self.model.owner == old {
                self.model.leave_keys();
            }
            let old = self.readers[0].take().unwrap().program;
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
        let mut given = std::mem::take(&mut self.model.given);
        for reader in self.readers.iter_mut().flatten() {
            let number = reader.program.number;
            let expected = given.iter().position(|(program, _)| *program == number);
            let expected = expected.map(|index| given.swap_remove(index).1);
            let result = reader.reading.as_ref();
            let result = result.and_then(|reading| reader.program.result(reading));
            assert_eq!(result, expected.map(Ok), "program {number}");
            if result.is_some() {
                reader.reading = None;
            }
        }
        assert!(given.is_empty(), "{given:?}");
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
        1 => Just(ctrl('\\')),
        2 => select(vec![UP, f5, page_up, PAGE_UP, PAGE_DOWN, key('\u{1b}'), ctrl('a'), alt('c')]),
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
