//! Reading as bytes, the table of keys, and changing between all three ways.

use protocol::Error;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{MAX_KEYS, Stop, Way};
use runtime::stand_in::StandIn;

use crate::common::{
    BACKSPACE, ENTER, ENTER_IS_10, INIT, LINES, PAGE_DOWN, PAGE_UP, SHOWS, STOPS, UP, USUAL, World,
    ctrl, key, keys, refused, special,
};

/// All keys without a character.
const SPECIAL: [Special; 22] = [
    Special::Up,
    Special::Down,
    Special::Left,
    Special::Right,
    Special::Home,
    Special::End,
    Special::PageUp,
    Special::PageDown,
    Special::Insert,
    Special::Delete,
    Special::F1,
    Special::F2,
    Special::F3,
    Special::F4,
    Special::F5,
    Special::F6,
    Special::F7,
    Special::F8,
    Special::F9,
    Special::F10,
    Special::F11,
    Special::F12,
];

/// Returns a key together with some of Shift, Alt and Ctrl, as the bits 1, 2 and 4.
fn held(key: Key, bits: u8) -> Key {
    Key {
        shift: bits & 1 != 0,
        alt: bits & 2 != 0,
        ctrl: bits & 4 != 0,
        ..key
    }
}

/// The part between `ESC` and the end of a key without a character, and that end. The last part
/// says whether a `1` comes before the number for Shift, Alt and Ctrl.
fn row_of_the_table(special: Special) -> (&'static str, &'static str) {
    match special {
        Special::Up => ("[", "A"),
        Special::Down => ("[", "B"),
        Special::Right => ("[", "C"),
        Special::Left => ("[", "D"),
        Special::Home => ("[", "H"),
        Special::End => ("[", "F"),
        Special::Insert => ("[2", "~"),
        Special::Delete => ("[3", "~"),
        Special::PageUp => ("[5", "~"),
        Special::PageDown => ("[6", "~"),
        Special::F1 => ("O", "P"),
        Special::F2 => ("O", "Q"),
        Special::F3 => ("O", "R"),
        Special::F4 => ("O", "S"),
        Special::F5 => ("[15", "~"),
        Special::F6 => ("[17", "~"),
        Special::F7 => ("[18", "~"),
        Special::F8 => ("[19", "~"),
        Special::F9 => ("[20", "~"),
        Special::F10 => ("[21", "~"),
        Special::F11 => ("[23", "~"),
        Special::F12 => ("[24", "~"),
    }
}

/// Returns the bytes of a key as the table gives them, or `None` if the page does not say it.
pub fn expected(key: Key, enter_is_10: bool) -> Option<Vec<u8>> {
    let character = match key.code {
        KeyCode::Special(special) => {
            let is_page = matches!(special, Special::PageUp | Special::PageDown);
            if is_page && key.shift {
                // "Shift with Page Up and Page Down neither, because they scroll." Is that so with
                // Ctrl or Alt too?
                return (!key.ctrl && !key.alt).then(Vec::new);
            }
            let (start, end) = row_of_the_table(special);
            // "The number 1 + 1 for Shift + 2 for Alt + 4 for Ctrl is added, as in `ESC [ 1 ; 5 A`,
            // `ESC [ 3 ; 5 ~` and `ESC [ 1 ; 2 P`."
            let number = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.ctrl);
            return Some(match (number, start) {
                (1, _) => format!("\u{1b}{start}{end}").into(),
                (_, "[" | "O") => format!("\u{1b}[1;{number}{end}").into(),
                _ => format!("\u{1b}{start};{number}{end}").into(),
            });
        }
        KeyCode::Character(character) => character,
    };
    if key.ctrl && character == '\\' {
        // "Ctrl+\ never becomes a byte."
        return Some(Vec::new());
    }
    let mut bytes = match character {
        // "Shift+Tab: `ESC [ Z`." Whether Alt adds something to that is open.
        '\t' if key.shift => return (!key.alt).then(|| b"\x1b[Z".to_vec()),
        '\n' => vec![if enter_is_10 { 10 } else { 13 }],
        '\u{8}' => vec![127],
        'a'..='z' if key.ctrl => vec![character as u8 - b'a' + 1],
        'A'..='Z' if key.ctrl => vec![character as u8 - b'A' + 1],
        ' ' | '@' if key.ctrl => vec![0],
        '[' if key.ctrl => vec![27],
        ']' if key.ctrl => vec![29],
        '^' if key.ctrl => vec![30],
        '_' | '/' if key.ctrl => vec![31],
        '?' if key.ctrl => vec![127],
        // "Ctrl with any other character, Enter, Tab or Backspace: the same as without Ctrl."
        _ => character.to_string().into_bytes(),
    };
    if key.alt {
        // "Alt with a key that gives a character or one of the bytes up to 127: 27 and then the
        // same."
        bytes.insert(0, 27);
    }
    Some(bytes)
}

/// Every key of a keyboard, with everything that can be held down.
fn all_keys() -> impl Iterator<Item = Key> {
    let characters = (' '..='~').chain("\t\n\u{8}\u{1b}éßÄ漢€🦀".chars());
    let keys = characters.map(key).chain(SPECIAL.map(special));
    keys.flat_map(|key| (0..8).map(move |bits| held(key, bits)))
}

#[test]
fn every_key_gives_the_bytes_of_the_table() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    // Ctrl+C is the character 3 without the bit for stopping.
    for mode in [0, ENTER_IS_10] {
        shell.set_mode(mode);
        for key in all_keys() {
            let Some(expected) = expected(key, mode == ENTER_IS_10) else {
                continue;
            };
            world.press([key]);
            assert_eq!(shell.read_all(), expected, "{key:?}, mode {mode}");
        }
    }
}

/// The examples of the page, word by word, in case the function above has a mistake.
#[test]
fn some_keys_and_their_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    shell.set_mode(0);
    let shift = |special| held(Key::new(KeyCode::Special(special)), 1);
    let with_ctrl = |special| held(Key::new(KeyCode::Special(special)), 4);
    let alt = |character| held(key(character), 2);
    for (key, bytes) in [
        (key('a'), &b"a"[..]),
        (key('é'), "é".as_bytes()),
        (ENTER, b"\r"),
        (BACKSPACE, b"\x7f"),
        (ctrl('h'), b"\x08"),
        (key('\t'), b"\t"),
        (key('\u{1b}'), b"\x1b"),
        (held(key('\t'), 1), b"\x1b[Z"),
        (ctrl('a'), b"\x01"),
        (ctrl('z'), b"\x1a"),
        (ctrl('c'), b"\x03"),
        (ctrl('d'), b"\x04"),
        (ctrl('m'), b"\r"),
        (ctrl('j'), b"\n"),
        (ctrl(' '), b"\0"),
        (ctrl('/'), b"\x1f"),
        (ctrl('1'), b"1"),
        (special(Special::Right), b"\x1b[C"),
        (special(Special::Left), b"\x1b[D"),
        (special(Special::F4), b"\x1bOS"),
        (special(Special::F5), b"\x1b[15~"),
        (special(Special::F12), b"\x1b[24~"),
        (alt('x'), b"\x1bx"),
        (alt('\u{1b}'), b"\x1b\x1b"),
        (held(key('c'), 6), b"\x1b\x03"),
        (with_ctrl(Special::Up), b"\x1b[1;5A"),
        (with_ctrl(Special::Delete), b"\x1b[3;5~"),
        (shift(Special::F1), b"\x1b[1;2P"),
        (held(UP, 7), b"\x1b[1;8A"),
    ] {
        world.press([key]);
        assert_eq!(shell.read_all(), bytes, "{key:?}");
    }
}

/// "So Ctrl+M is always 13, and Ctrl+J always 10, whatever Enter gives."
#[test]
fn the_mode_changes_only_enter() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    for (mode, enter) in [(0, b'\r'), (ENTER_IS_10, b'\n')] {
        shell.set_mode(mode);
        world.press([ENTER, ctrl('m'), ctrl('J')]);
        assert_eq!(shell.read_all(), [enter, 13, 10]);
    }
}

/// Whatever is held down with it, and whatever the mode is.
#[test]
fn ctrl_backslash_never_becomes_a_byte() {
    for mode in 0..=15 {
        let root = StandIn::root();
        let world = World::new(&root, 80, 25);
        let shell = world.shell();
        shell.set_mode(mode);
        for bits in 4..8 {
            world.press([held(key('\\'), bits)]);
        }
        world.press([ctrl('\\')]);
        assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)), "{mode}");
        world.enter("x");
        shell.set_mode(0);
        let bytes = shell.read_all();
        assert!(!bytes.contains(&28), "{bytes:?}, mode {mode}");
        assert_eq!(bytes.last(), Some(&b'x'), "mode {mode}");
        // Nor if the controller had it as a key, and has not fetched it.
        shell.set_way(Way::Keys).unwrap();
        world.press([key('a'), ctrl('\\'), key('b')]);
        shell.set_way(Way::Lines).unwrap();
        assert_eq!(shell.read_all(), b"ab");
        assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)), "{mode}");
    }
}

/// "Then every key becomes bytes at once." And: "`read` waits only if there are none."
#[test]
fn a_reader_gets_each_key_at_once() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let vim = world.tool(31);
    vim.set_mode(0);
    let reading = vim.read(100);
    assert_eq!(vim.result(&reading), None);
    world.enter("a");
    assert_eq!(vim.text(&reading), "a");
    let reading = vim.read(100);
    assert_eq!(vim.result(&reading), None);
    // Ctrl+D is a byte like others, and not the end.
    world.press([ctrl('d')]);
    assert_eq!(vim.text(&reading), "\u{4}");
    // Several keys that are there come together.
    world.press([UP, key('b')]);
    assert_eq!(vim.read_text(100), "\u{1b}[Ab");
    // One that only scrolls wakes nobody.
    let reading = vim.read(100);
    world.press([PAGE_UP, PAGE_DOWN]);
    assert_eq!(vim.result(&reading), None);
}

/// "The bytes of one key are never separated by those of another one, but one `read` can end in the
/// middle of them."
#[test]
fn a_read_can_end_within_a_key() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let (a, b) = (world.tool(31), world.tool(32));
    a.set_mode(0);
    world.press([UP]);
    assert_eq!(a.read_text(1), "\u{1b}");
    world.enter("x");
    assert_eq!(b.read_text(1), "[");
    assert_eq!(a.read_text(100), "Ax");
}

/// "When a terminal changes from lines to bytes, what was typed and not read can be read at once,
/// also the unfinished line. A Ctrl+D that nobody has read becomes the byte 4."
#[test]
fn lines_become_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    world.enter("lost\nabc\n");
    assert_eq!(shell.read_text(100), "lost\n");
    assert_eq!(shell.read_text(1), "a");
    world.press([ctrl('d'), key('d'), ctrl('d')]);
    world.enter("eéx");
    world.press([BACKSPACE]);
    shell.set_mode(0);
    world.press([UP]);
    assert_eq!(shell.read_all(), "bc\n\u{4}d\u{4}eé\u{1b}[A".as_bytes());
}

#[test]
fn an_unfinished_line_wakes_a_reader_when_it_becomes_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (shell, cat) = (world.shell(), world.tool(31));
    let reading = cat.read(100);
    world.enter("ab");
    assert_eq!(cat.result(&reading), None);
    shell.set_mode(0);
    assert_eq!(cat.text(&reading), "ab");
    // Without a line, it goes on waiting, and gets the next key.
    shell.set_mode(USUAL);
    let reading = cat.read(100);
    shell.set_mode(0);
    assert_eq!(cat.result(&reading), None);
    world.enter("c");
    assert_eq!(cat.text(&reading), "c");
}

/// "When it changes back, unread bytes stay as they are, and count as finished."
#[test]
fn unread_bytes_stay_when_lines_come_back() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    shell.set_mode(0);
    world.press([key('a'), UP, ctrl('d'), key('b')]);
    shell.set_mode(USUAL);
    // The next line is another one, and nothing can remove what is finished.
    world.enter("xy");
    world.press([ctrl('u'), BACKSPACE, key('z'), ENTER]);
    assert_eq!(shell.read_text(100), "a\u{1b}[A\u{4}b");
    assert_eq!(shell.read_text(100), "z\n");
    let reading = shell.read(100);
    assert_eq!(shell.result(&reading), None);
}

/// Somebody waits, but the program with the keys comes first.
#[test]
fn a_program_that_reads_by_keys_comes_before_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (editor, vim) = (world.tool(31), world.tool(32));
    vim.set_mode(0);
    world.press([key('a'), UP]);
    editor.set_way(Way::Keys).unwrap();
    assert_eq!(vim.read_now(100), refused(Error::NotYet));
    let reading = vim.read(100);
    world.enter("b");
    assert_eq!(vim.result(&reading), None);
    // "All that was typed and not read becomes keys again."
    assert_eq!(editor.all_keys(), [key('a'), UP, key('b')]);
    world.press([key('c'), ctrl('d'), UP]);
    // "Keys that it has not fetched count as if they were typed at this moment."
    editor.set_way(Way::Lines).unwrap();
    assert_eq!(vim.text(&reading), "c\u{4}\u{1b}[A");
}

/// The mode can also change while a program has the keys. It counts when the keys are typed again.
#[test]
fn keys_are_typed_in_the_mode_that_holds_then() {
    for ends in [false, true] {
        let root = StandIn::root();
        let world = World::new(&root, 40, 5);
        let (editor, vim) = (world.tool(31), world.tool(32));
        editor.set_way(Way::Keys).unwrap();
        world.press([key('a'), ENTER, UP, ctrl('c'), BACKSPACE]);
        vim.set_mode(0);
        assert_eq!(vim.read_now(100), refused(Error::NotYet));
        if ends {
            world.end(31);
        } else {
            editor.set_way(Way::Lines).unwrap();
        }
        assert_eq!(vim.read_all(), b"a\r\x1b[A\x03\x7f");
        assert_eq!(world.shell().next_stop(), Ok(None));
    }
}

#[test]
fn all_three_ways_in_turn_lose_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    world.enter("one\ntwo");
    for _ in 0..5 {
        shell.set_way(Way::Keys).unwrap();
        shell.set_mode(0);
        shell.set_way(Way::Lines).unwrap();
        shell.set_way(Way::Keys).unwrap();
        shell.set_mode(USUAL);
        shell.set_way(Way::Lines).unwrap();
        shell.set_mode(STOPS | SHOWS | ENTER_IS_10);
        shell.set_way(Way::Keys).unwrap();
        shell.set_way(Way::Lines).unwrap();
        shell.set_way(Way::Keys).unwrap();
        shell.set_mode(USUAL);
        shell.set_way(Way::Lines).unwrap();
    }
    world.enter(" three\n");
    assert_eq!(shell.read_text(100), "one\n");
    assert_eq!(shell.read_text(100), "two three\n");
}

/// "The controller gets a signal. If the mode switches that off, it is the character 3", says the table.
#[test]
fn ctrl_c_stops_also_while_reading_as_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (shell, vim) = (world.shell(), world.tool(31));
    let notification = shell.listen(&world);
    vim.set_mode(STOPS);
    let before = world.server.signals(notification);
    world.press([key('a'), ctrl('c'), ctrl('C'), key('b')]);
    assert!(world.server.signals(notification) > before);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    assert_eq!(vim.read_all(), b"ab");
    vim.set_mode(0);
    let before = world.server.signals(notification);
    world.press([ctrl('c'), ctrl('C')]);
    assert_eq!(vim.read_all(), [3, 3]);
    assert_eq!(world.server.signals(notification), before);
    assert_eq!(shell.next_stop(), Ok(None));
    // Ctrl+\ stops all the same.
    world.press([ctrl('\\')]);
    assert!(world.server.signals(notification) > before);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)));
}

/// "The terminal keeps 4,096 keys that nobody has read, in both ways together. It ignores further
/// ones, apart from Ctrl+C and Ctrl+\ where they stop a program."
#[test]
fn it_keeps_4096_keys_as_bytes_too() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    shell.set_mode(STOPS);
    world.press(vec![UP; MAX_KEYS]);
    world.enter("x");
    for (character, stop) in [('c', Stop::CtrlC), ('\\', Stop::CtrlBackslash)] {
        world.press([ctrl(character)]);
        assert_eq!(shell.next_stop(), Ok(Some(stop)));
    }
    // Without the bit, it is a byte like others, and there is no place for it.
    shell.set_mode(0);
    world.press([ctrl('c')]);
    assert_eq!(shell.next_stop(), Ok(None));
    assert_eq!(shell.read_all(), b"\x1b[A".repeat(MAX_KEYS));
    world.enter("y");
    assert_eq!(shell.read_all(), b"y");
}

/// Keys that nobody has read count together, whatever the terminal did when they were typed.
#[test]
fn the_limit_holds_across_all_ways() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    let part = MAX_KEYS / 2;
    world.enter(&"a\n".repeat(part / 2));
    shell.set_mode(0);
    world.enter(&"b".repeat(part));
    world.enter("xxx");
    shell.set_way(Way::Keys).unwrap();
    world.enter("xxx");
    let expected = "a\n".repeat(part / 2) + &"b".repeat(part);
    assert_eq!(shell.all_keys(), keys(&expected));
}

/// The first one gets the next bytes, and up to 8 can wait.
#[test]
fn several_programs_can_wait_for_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    world.shell().set_mode(0);
    let tools: Vec<_> = (31..40).map(|tool| world.tool(tool)).collect();
    let readings: Vec<_> = tools[..8].iter().map(|tool| tool.read(1)).collect();
    let refusal = tools[8].result(&tools[8].read(1));
    assert_eq!(refusal, Some(refused(Error::LimitReached)));
    for (index, character) in "abcdefgh".chars().enumerate() {
        world.press([key(character)]);
        assert_eq!(tools[index].text(&readings[index]), character.to_string());
        let waits =
            |(tool, reading): (&crate::common::Program<'_, '_>, _)| tool.result(reading).is_none();
        assert!(tools.iter().zip(&readings).skip(index + 1).all(waits));
    }
}

/// The bytes that were given to a program that has ended are not lost.
#[test]
fn bytes_for_a_reader_that_has_ended_go_to_the_next_one() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    world.shell().set_mode(0);
    let (a, b) = (world.tool(31), world.tool(32));
    let _reading = a.read(100);
    let reading = b.read(100);
    world.server.client(31).end();
    world.press([UP]);
    assert_eq!(b.text(&reading), "\u{1b}[A");
}

/// Reading as bytes needs no controller, and `init` may still name one.
#[test]
fn typing_as_bytes_works_without_a_controller() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let vim = world.tool(31);
    vim.set_mode(STOPS);
    world.end(20);
    world.press([key('a'), ctrl('c'), ctrl('\\'), key('b')]);
    assert_eq!(vim.read_all(), b"ab");
    assert_eq!(world.control(INIT, 21), Ok(()));
    assert_eq!(vim.mode(), Ok((LINES | SHOWS | STOPS | ENTER_IS_10, 0)));
}
