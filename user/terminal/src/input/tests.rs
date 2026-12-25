//! Typing in both ways of reading.

use std::string::String;
use std::vec::Vec;

use proptest::prelude::*;
use protocol::keyboard::Special;

use super::*;

/// The program that decides who stops.
const SHELL: ProgramNumber = ProgramNumber::new(20).unwrap();
/// Another one.
const EDITOR: ProgramNumber = ProgramNumber::new(31).unwrap();

/// A key with a character.
fn plain(character: char) -> Key {
    Key::new(KeyCode::Character(character))
}

/// The same with Ctrl.
fn ctrl(character: char) -> Key {
    Key {
        ctrl: true,
        ..plain(character)
    }
}

/// Reads by lines, with a controller.
fn input() -> Input {
    let mut input = Input::default();
    input.set_controller(Some(SHELL));
    input
}

/// Types text. `^` stands for Ctrl with the next character.
fn type_text(input: &mut Input, text: &str) -> Effect {
    let mut effect = Effect::Nothing;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        effect = input.press(match character {
            '^' => ctrl(characters.next().unwrap()),
            _ => plain(character),
        });
    }
    effect
}

/// Reads like a program that asks for so many bytes. `None` if it would have to wait.
fn read(input: &mut Input, most: usize) -> Option<Vec<u8>> {
    let mut bytes = std::vec![0; most];
    input.has_line().then(|| {
        let count = input.text(&mut bytes);
        input.take_text(count);
        bytes.truncate(count);
        bytes
    })
}

/// Fetches all keys, written as for [`type_text`].
fn keys(input: &mut Input, program: ProgramNumber) -> String {
    let mut text = String::new();
    while let Some(key) = input.next_key(program).unwrap() {
        let KeyCode::Character(character) = key.code else {
            continue;
        };
        text.extend(key.ctrl.then_some('^'));
        text.push(character);
    }
    text
}

#[test]
fn a_line_can_be_corrected() {
    let mut input = input();
    assert_eq!(type_text(&mut input, "hallo"), Effect::Joined('o'));
    assert_eq!(type_text(&mut input, "\u{8}\u{8}^H"), Effect::Removed(1));
    assert_eq!(read(&mut input, 100), None);
    let finished = Effect::Finished { by_enter: true };
    assert_eq!(type_text(&mut input, "llo\n"), finished);
    // Finished lines do not change any more.
    assert_eq!(type_text(&mut input, "\u{8}"), Effect::Nothing);
    assert_eq!(read(&mut input, 100).unwrap(), b"hallo\n");
    assert_eq!(read(&mut input, 100), None);

    assert_eq!(type_text(&mut input, "one  two \t^w"), Effect::Removed(5));
    assert_eq!(type_text(&mut input, "^W"), Effect::Removed(5));
    assert_eq!(type_text(&mut input, "^W"), Effect::Nothing);
    assert_eq!(type_text(&mut input, "one two^u"), Effect::Removed(7));
    type_text(&mut input, "x\n");
    assert_eq!(read(&mut input, 100).unwrap(), b"x\n");
}

#[test]
fn some_keys_do_nothing_in_a_line() {
    let mut input = input();
    let alt = Key {
        alt: true,
        ..plain('a')
    };
    let stop = Key {
        alt: true,
        ..ctrl('c')
    };
    let up = Key::new(KeyCode::Special(Special::Up));
    let others = [plain('\u{1b}'), ctrl('a'), ctrl('\n'), ctrl('\u{8}')];
    for key in [alt, stop, up].into_iter().chain(others) {
        assert_eq!(input.press(key), Effect::Nothing, "{key:?}");
    }
    assert_eq!(input.unfinished(), 0);
}

#[test]
fn ctrl_d_is_the_end_only_in_an_empty_line() {
    let mut input = input();
    type_text(&mut input, "^dab^d^Dc\n");
    assert_eq!(read(&mut input, 100).unwrap(), b"");
    // It does not count as the end, also if the program asks for exactly these bytes.
    assert_eq!(read(&mut input, 1).unwrap(), b"a");
    assert_eq!(read(&mut input, 1).unwrap(), b"b");
    assert_eq!(read(&mut input, 100).unwrap(), b"");
    assert_eq!(read(&mut input, 100).unwrap(), b"c\n");
    assert_eq!(read(&mut input, 100), None);
}

#[test]
fn the_rest_of_a_line_follows() {
    let mut input = input();
    type_text(&mut input, "aé\nb\n");
    for expected in [&b"a\xc3"[..], b"\xa9\n", b"b\n"] {
        assert_eq!(read(&mut input, 2).unwrap(), expected);
    }
}

#[test]
fn a_line_has_1024_bytes_with_its_end() {
    let mut input = input();
    type_text(&mut input, &"a".repeat(1022));
    assert_eq!(type_text(&mut input, "é"), Effect::Nothing);
    assert_eq!(type_text(&mut input, "b"), Effect::Joined('b'));
    assert_eq!(type_text(&mut input, "c"), Effect::Nothing);
    type_text(&mut input, "\u{8}d\n");
    let line = read(&mut input, 2000).unwrap();
    assert_eq!((line.len(), line.last_chunk()), (1024, Some(b"d\n")));
}

#[test]
fn unread_text_becomes_keys_and_keys_become_text() {
    let mut input = input();
    type_text(&mut input, "éx\n^dab\u{8}");
    // Half of a character has been read.
    assert_eq!(read(&mut input, 1).unwrap(), b"\xc3");
    assert_eq!(input.set_way(EDITOR, Way::Keys).unwrap(), []);
    assert!(input.has_keys() && !input.has_line());
    assert_eq!(type_text(&mut input, "^c"), Effect::IsKey);
    assert_eq!(keys(&mut input, EDITOR), "x\n^da^c");
    assert_eq!(input.next_key(SHELL), Err(Error::NotAllowed));

    type_text(&mut input, "1^c2\n");
    // Somebody else changes nothing.
    assert_eq!(input.leave_keys(SHELL), None);
    let typed = input.set_way(EDITOR, Way::Lines).unwrap();
    assert_eq!(input.next_key(EDITOR), Err(Error::NotAllowed));
    let effects: Vec<_> = typed.into_iter().map(|key| input.press(key)).collect();
    let stopped = Effect::Stopped {
        stop: Stop::CtrlC,
        removed: 1,
    };
    assert_eq!(effects.get(1), Some(&stopped));
    assert_eq!(read(&mut input, 100).unwrap(), b"2\n");
}

#[test]
fn only_the_controller_takes_keys_from_others() {
    let mut input = input();
    input.set_way(EDITOR, Way::Keys).unwrap();
    type_text(&mut input, "a^\\");
    assert_eq!(input.set_way(SHELL, Way::Lines).unwrap(), []);
    assert_eq!(input.next_stop(SHELL), Ok(None));
    assert_eq!(input.holder(), Some(EDITOR));
    input.set_way(SHELL, Way::Keys).unwrap();
    for way in [Way::Lines, Way::Keys] {
        assert_eq!(input.set_way(EDITOR, way), Err(Error::AlreadyExists));
    }
    assert_eq!(input.next_key(EDITOR), Err(Error::NotAllowed));
    assert_eq!(keys(&mut input, SHELL), "a");
}

#[test]
fn both_keys_for_stopping() {
    let mut input = input();
    let stopped = |stop, removed| Effect::Stopped { stop, removed };
    type_text(&mut input, "x\nab");
    let effect = type_text(&mut input, "^\\");
    assert_eq!(effect, stopped(Stop::CtrlBackslash, 0));
    assert_eq!(type_text(&mut input, "^C"), stopped(Stop::CtrlC, 2));
    // The last one counts, once.
    assert_eq!(input.next_stop(EDITOR), Err(Error::NotAllowed));
    assert_eq!(input.next_stop(SHELL), Ok(Some(Stop::CtrlC)));
    assert_eq!(input.next_stop(SHELL), Ok(None));
    assert_eq!(read(&mut input, 100).unwrap(), b"x\n");

    // By keys, only Ctrl+\ stops, and not if the controller has them.
    input.set_way(EDITOR, Way::Keys).unwrap();
    assert_eq!(type_text(&mut input, "^c"), Effect::IsKey);
    let effect = type_text(&mut input, "^\\");
    assert_eq!(effect, stopped(Stop::CtrlBackslash, 0));
    input.set_way(SHELL, Way::Keys).unwrap();
    assert_eq!(input.next_stop(SHELL), Ok(None));
    assert_eq!(type_text(&mut input, "^\\"), Effect::IsKey);
    assert_eq!(keys(&mut input, SHELL), "^c^\\");
}

#[test]
fn there_is_room_for_4096_keys() {
    let mut input = input();
    for _ in 0..MAX_KEYS / 2 {
        type_text(&mut input, "a\n");
    }
    for ignored in ["b", "\n", "^d"] {
        assert_eq!(type_text(&mut input, ignored), Effect::Nothing);
    }
    assert!(matches!(
        type_text(&mut input, "^c"),
        Effect::Stopped { .. }
    ));
    input.set_way(EDITOR, Way::Keys).unwrap();
    assert_eq!(type_text(&mut input, "^c"), Effect::Nothing);
    assert!(matches!(
        type_text(&mut input, "^\\"),
        Effect::Stopped { .. }
    ));
    input.next_key(EDITOR).unwrap();
    assert_eq!(type_text(&mut input, "^c"), Effect::IsKey);
}

proptest! {
    /// Whatever the sizes of the pieces are, the text is the same.
    #[test]
    fn no_byte_is_lost(
        lines in prop::collection::vec("[aé€😀]{0,5}", 1..8),
        sizes in prop::collection::vec(1..6_usize, 1..5),
    ) {
        let mut input = input();
        for line in &lines {
            type_text(&mut input, line);
            type_text(&mut input, "\n");
        }
        let mut text = Vec::new();
        for size in sizes.iter().cycle() {
            match read(&mut input, *size) {
                Some(bytes) => text.extend(bytes),
                None => break,
            }
        }
        prop_assert_eq!(text, (lines.join("\n") + "\n").into_bytes());
        prop_assert!(input.keys.is_empty());
    }
}
