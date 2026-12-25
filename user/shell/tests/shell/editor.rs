//! The line editor: each key of the page, and random keys against a simple model.

use proptest::prelude::*;
use protocol::keyboard::{Key, KeyCode, Special};
use shell::editor::{Editor, Event, MAX_HISTORY};
use shell::language::MAX_LINE;

pub fn character(character: char) -> Key {
    Key::new(KeyCode::Character(character))
}

pub fn special(special: Special) -> Key {
    Key::new(KeyCode::Special(special))
}

pub fn ctrl(letter: char) -> Key {
    Key {
        ctrl: true,
        ..character(letter)
    }
}

/// Types text. Each key must change only the line.
fn write(editor: &mut Editor, text: &str) {
    for one in text.chars() {
        assert_eq!(editor.key(character(one)), Event::Nothing);
    }
}

/// Returns the line with `|` where the cursor is.
fn state(editor: &Editor) -> String {
    let (before, after) = editor.line().split_at(editor.cursor());
    let text = |part: &[char]| part.iter().collect::<String>();
    text(before) + "|" + &text(after)
}

#[test]
fn every_key_of_the_page() {
    let mut editor = Editor::new();
    let mut check = |key, event, line: &str| {
        assert_eq!(editor.key(key), event, "{key:?}");
        assert_eq!(state(&editor), line, "{key:?}");
    };
    let nothing = Event::Nothing;
    for (one, line) in [('a', "a|"), ('é', "aé|"), (' ', "aé |"), ('b', "aé b|")] {
        check(character(one), nothing, line);
    }
    check(special(Special::Left), nothing, "aé |b");
    check(special(Special::Home), nothing, "|aé b");
    check(special(Special::Left), nothing, "|aé b");
    check(special(Special::Right), nothing, "a|é b");
    check(special(Special::Delete), nothing, "a| b");
    check(special(Special::End), nothing, "a b|");
    check(special(Special::Right), nothing, "a b|");
    check(special(Special::Delete), nothing, "a b|");
    check(ctrl('a'), nothing, "|a b");
    check(character('\x08'), nothing, "|a b");
    check(ctrl('e'), nothing, "a b|");
    check(character('\x08'), nothing, "a |");
    // The spaces behind the word go with it.
    check(ctrl('w'), nothing, "|");
    check(ctrl('w'), nothing, "|");
    for one in "ab cd ef".chars() {
        assert_eq!(editor.key(character(one)), Event::Nothing);
    }
    let mut check = |key, event, line: &str| {
        assert_eq!(editor.key(key), event, "{key:?}");
        assert_eq!(state(&editor), line, "{key:?}");
    };
    check(special(Special::Left), nothing, "ab cd e|f");
    check(ctrl('w'), nothing, "ab cd |f");
    check(ctrl('w'), nothing, "ab |f");
    // In a line with something, Ctrl+D is Delete.
    check(ctrl('d'), nothing, "ab |");
    check(ctrl('U'), nothing, "|");
    check(ctrl('d'), Event::End, "|");
    check(ctrl('l'), Event::Clear, "|");
    check(ctrl('C'), Event::Forget, "|");
    check(character('\t'), Event::Complete(false), "|");
    check(character('\t'), Event::Complete(true), "|");
    check(character('a'), nothing, "a|");
    check(character('\t'), Event::Complete(false), "a|");
    check(character('\n'), Event::Finished, "a|");
    // All others do nothing.
    let alt = Key {
        alt: true,
        ..character('a')
    };
    for other in [
        ctrl('x'),
        ctrl('\\'),
        alt,
        character('\x1b'),
        special(Special::F1),
    ] {
        check(other, nothing, "a|");
    }
}

#[test]
fn the_history_keeps_100_lines() {
    let mut editor = Editor::new();
    for number in 0..=MAX_HISTORY {
        write(&mut editor, &number.to_string());
        assert_eq!(editor.take(), number.to_string());
    }
    // Lines without anything are not kept.
    write(&mut editor, "  ");
    editor.take();
    write(&mut editor, "new");
    let (up, down) = (special(Special::Up), special(Special::Down));
    editor.key(up);
    assert_eq!(state(&editor), "100|");
    write(&mut editor, "x");
    for _ in 0..200 {
        editor.key(up);
    }
    // Line 0 is gone.
    assert_eq!(state(&editor), "1|");
    for _ in 0..99 {
        editor.key(down);
    }
    // What was changed in an old line is forgotten, but not the new line.
    assert_eq!(state(&editor), "100|");
    editor.key(down);
    assert_eq!(state(&editor), "new|");
    editor.key(down);
    assert_eq!(state(&editor), "new|");
    // An old line that is run becomes the last one.
    editor.key(up);
    editor.key(up);
    assert_eq!(editor.take(), "99");
    editor.key(up);
    assert_eq!(state(&editor), "99|");
}

#[test]
fn a_line_that_is_full_takes_no_more() {
    let mut editor = Editor::new();
    write(&mut editor, &"é".repeat(MAX_LINE / 2));
    write(&mut editor, "a");
    assert_eq!(editor.line().len(), MAX_LINE / 2);
    let before = state(&editor);
    editor.replace(MAX_LINE - 2, "abc");
    assert_eq!(state(&editor), before);
    editor.replace(MAX_LINE - 2, "ab");
    assert!(state(&editor).ends_with("éab|"));
}

#[test]
fn a_part_of_the_line_is_replaced() {
    let mut editor = Editor::new();
    write(&mut editor, "é ab c");
    editor.key(special(Special::Left));
    editor.key(special(Special::Left));
    assert_eq!(editor.before_cursor(), "é ab");
    editor.replace(3, "long er");
    assert_eq!(state(&editor), "é long er| c");
}

/// The line in the simplest form: the text on both sides of the cursor.
#[derive(Default)]
struct Model {
    before: String,
    after: String,
    lines: Vec<String>,
    /// Which line of `lines` is visible, and the new line.
    old: Option<(usize, String)>,
}

impl Model {
    fn key(&mut self, key: Key) {
        match (key.ctrl, key.code) {
            (false, KeyCode::Character('\x08')) => drop(self.before.pop()),
            (false, KeyCode::Character('\n')) => {
                let line = self.before.clone() + &self.after;
                if !line.trim().is_empty() {
                    self.lines.push(line);
                }
                self.old = None;
                self.set(String::new());
            }
            (false, KeyCode::Character(one)) => self.before.push(one),
            (true, KeyCode::Character('w')) => {
                let trimmed = self.before.trim_end_matches(' ');
                let start = trimmed.rfind(' ').map_or(0, |space| space + 1);
                self.before.truncate(start);
            }
            (true, KeyCode::Character('u')) => self.before.clear(),
            (true, KeyCode::Character('a')) | (_, KeyCode::Special(Special::Home)) => {
                self.after = std::mem::take(&mut self.before) + &self.after;
            }
            (true, KeyCode::Character('e')) | (_, KeyCode::Special(Special::End)) => {
                self.before += &std::mem::take(&mut self.after);
            }
            (_, KeyCode::Special(Special::Left)) => {
                if let Some(last) = self.before.pop() {
                    self.after.insert(0, last);
                }
            }
            (_, KeyCode::Special(Special::Right)) if !self.after.is_empty() => {
                self.before.push(self.after.remove(0));
            }
            (_, KeyCode::Special(Special::Delete)) if !self.after.is_empty() => {
                self.after.remove(0);
            }
            (_, KeyCode::Special(Special::Up)) => {
                let place = self
                    .old
                    .as_ref()
                    .map_or(self.lines.len(), |(place, _)| *place);
                if place > 0 {
                    let line = self.before.clone() + &self.after;
                    let new = self.old.take().map_or(line, |(_, new)| new);
                    self.old = Some((place - 1, new));
                    self.set(self.lines[place - 1].clone());
                }
            }
            (_, KeyCode::Special(Special::Down)) => match self.old.take() {
                Some((place, new)) if place + 1 == self.lines.len() => self.set(new),
                Some((place, new)) => {
                    self.old = Some((place + 1, new));
                    self.set(self.lines[place + 1].clone());
                }
                None => {}
            },
            _ => {}
        }
    }

    fn set(&mut self, line: String) {
        self.before = line;
        self.after.clear();
    }
}

pub fn any_key() -> impl Strategy<Value = Key> {
    prop_oneof![
        6 => prop::sample::select(vec!['a', 'b', 'é', ' ', '/']).prop_map(character),
        2 => prop::sample::select(vec!['\x08', '\n']).prop_map(character),
        1 => prop::sample::select(vec!['w', 'u', 'a', 'e', 'x']).prop_map(ctrl),
        4 => prop::sample::select(vec![
            Special::Left,
            Special::Right,
            Special::Home,
            Special::End,
            Special::Delete,
            Special::Up,
            Special::Down,
        ])
        .prop_map(special),
    ]
}

proptest! {
    #[test]
    fn random_keys_do_the_same_as_in_the_model(keys in prop::collection::vec(any_key(), 0..200)) {
        let mut editor = Editor::new();
        let mut model = Model::default();
        for key in keys {
            if editor.key(key) == Event::Finished {
                editor.take();
            }
            model.key(key);
            prop_assert_eq!(state(&editor), format!("{}|{}", model.before, model.after));
        }
    }
}
