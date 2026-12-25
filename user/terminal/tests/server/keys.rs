//! Reading by keys, and changing from one way to the other.

use protocol::Error;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{MAX_KEYS, MAX_LINE, Stop, Way};
use runtime::stand_in::StandIn;

use crate::common::{
    BACKSPACE, BUFFER, ENTER, INIT, PAGE_DOWN, PAGE_UP, UP, World, ctrl, key, keys, refused,
};

/// Every kind of key, with those that mean something else when the terminal reads by lines.
fn many_keys() -> Vec<Key> {
    let everything = Key {
        shift: true,
        ctrl: true,
        alt: true,
        ..key('Q')
    };
    let f5 = Key {
        shift: true,
        ..Key::new(KeyCode::Special(Special::F5))
    };
    let page_up = Key::new(KeyCode::Special(Special::PageUp));
    let mut all = keys("aé漢\t\u{1b}\n\u{8}");
    all.extend(['c', 'C', 'd', 'h', 'u', 'w'].map(ctrl));
    all.extend([UP, page_up, f5, everything]);
    all
}

#[test]
fn one_program_gets_every_key_and_nothing_is_shown() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let editor = world.tool(31);
    editor.print("text");
    assert_eq!(editor.set_way(Way::Keys), Ok(()));
    assert_eq!(editor.next_key(), Ok(None));
    world.press(many_keys());
    assert_eq!(world.grid.rows(), ["text", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 4, true));
    assert_eq!(editor.all_keys(), many_keys());
    assert_eq!(editor.next_key(), Ok(None));
    assert_eq!(world.shell().next_stop(), Ok(None));
}

#[test]
fn only_the_program_that_has_asked_gets_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let (editor, other) = (world.tool(31), world.tool(32));
    world.enter("a");
    assert_eq!(editor.next_key(), refused(Error::NotAllowed));
    editor.set_way(Way::Keys).unwrap();
    for program in [&other, &world.shell(), &world.program(INIT)] {
        assert_eq!(program.next_key(), refused(Error::NotAllowed));
    }
    // It keeps them if it asks a second time.
    world.enter("b");
    editor.set_way(Way::Keys).unwrap();
    assert_eq!(editor.all_keys(), keys("ab"));
    editor.set_way(Way::Lines).unwrap();
    assert_eq!(editor.next_key(), refused(Error::NotAllowed));
}

#[test]
fn a_program_that_reads_waits_while_another_one_has_the_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let (editor, cat) = (world.tool(31), world.tool(32));
    let reading = cat.read(100);
    editor.set_way(Way::Keys).unwrap();
    world.enter("one\n");
    assert_eq!(cat.result(&reading), None);
    // Also a new request waits.
    let reading = cat.read(100);
    assert_eq!(cat.result(&reading), None);
    assert_eq!(editor.all_keys(), keys("one\n"));
    editor.set_way(Way::Lines).unwrap();
    assert_eq!(cat.result(&reading), None);
    world.enter("two\n");
    assert_eq!(cat.text(&reading), "two\n");
}

/// Finished lines, the unfinished one, and Ctrl+D.
#[test]
fn what_was_typed_ahead_becomes_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    world.enter("lost\n");
    assert_eq!(shell.read_text(100), "lost\n");
    world.enter("ls\n");
    world.press([ctrl('d')]);
    world.enter("ab");
    world.press([ctrl('d')]);
    world.enter("caé");
    world.press([BACKSPACE]);
    shell.set_way(Way::Keys).unwrap();
    // What was corrected comes in its last form.
    let mut expected = keys("ls\n");
    expected.push(ctrl('d'));
    expected.extend(keys("ab"));
    expected.push(ctrl('d'));
    expected.extend(keys("ca"));
    // Keys from now on come behind them.
    world.press([UP]);
    expected.push(UP);
    assert_eq!(shell.all_keys(), expected);
    // Nothing of it is left for a reader.
    shell.set_way(Way::Lines).unwrap();
    let reading = shell.read(100);
    assert_eq!(shell.result(&reading), None);
    world.enter("x\n");
    assert_eq!(shell.text(&reading), "x\n");
}

#[test]
fn the_rest_of_a_line_becomes_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    world.enter("hallo\n");
    assert_eq!(shell.read_text(3), "hal");
    shell.set_way(Way::Keys).unwrap();
    assert_eq!(shell.all_keys(), keys("lo\n"));
}

/// They count as if they were typed at this moment.
#[test]
fn keys_that_nobody_has_fetched_become_lines() {
    // The program can change back, or end.
    for ends in [false, true] {
        let root = StandIn::root();
        let world = World::new(&root, 40, 5);
        let (editor, cat) = (world.tool(31), world.tool(32));
        let reading = cat.read(100);
        editor.set_way(Way::Keys).unwrap();
        world.enter("xab");
        world.press([BACKSPACE, UP]);
        world.enter("c\nde");
        assert_eq!(editor.next_key(), Ok(Some(key('x'))));
        assert_eq!(world.grid.rows()[0], "");
        if ends {
            world.end(31);
        } else {
            editor.set_way(Way::Lines).unwrap();
        }
        assert_eq!(cat.text(&reading), "ac\n");
        assert_eq!(world.grid.rows()[..2], ["ac", "de"]);
        world.enter("f\n");
        assert_eq!(cat.read_text(100), "def\n");
    }
}

#[test]
fn both_ways_in_turn_lose_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    world.enter("one\ntwo");
    for _ in 0..5 {
        shell.set_way(Way::Keys).unwrap();
        shell.set_way(Way::Lines).unwrap();
    }
    world.enter(" three\n");
    assert_eq!(shell.read_text(100), "one\n");
    assert_eq!(shell.read_text(100), "two three\n");
}

#[test]
fn a_second_program_cannot_have_the_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let (editor, other) = (world.tool(31), world.tool(32));
    editor.set_way(Way::Keys).unwrap();
    assert_eq!(other.set_way(Way::Keys), refused(Error::AlreadyExists));
    // The page says both that 0 changes nothing, and that this is an error.
    let result = other.set_way(Way::Lines);
    assert!([Ok(()), refused(Error::AlreadyExists)].contains(&result));
    world.enter("a");
    assert_eq!(editor.all_keys(), keys("a"));
    // They are free again when the first one ends.
    world.end(31);
    assert_eq!(other.set_way(Way::Keys), Ok(()));
    assert_eq!(editor.next_key(), refused(Error::NotAllowed));
}

#[test]
fn the_controller_can_take_the_keys_away() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let (shell, editor) = (world.shell(), world.tool(31));
    editor.set_way(Way::Keys).unwrap();
    // 0 does not take them.
    assert_eq!(shell.set_way(Way::Lines), Ok(()));
    world.enter("ab");
    assert_eq!(editor.next_key(), Ok(Some(key('a'))));
    assert_eq!(shell.set_way(Way::Keys), Ok(()));
    assert_eq!(editor.next_key(), refused(Error::NotAllowed));
    world.enter("c");
    // Nothing that was typed is lost.
    assert_eq!(shell.all_keys(), keys("bc"));
    assert_eq!(editor.set_way(Way::Keys), refused(Error::AlreadyExists));
    // The end of the one that has lost them changes nothing.
    world.end(31);
    world.enter("d");
    assert_eq!(shell.all_keys(), keys("d"));
}

#[test]
fn it_keeps_4096_keys_for_a_program() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    editor.set_way(Way::Keys).unwrap();
    let all: Vec<_> = (0..MAX_KEYS)
        .map(|index| key(char::from(b'a' + u8::try_from(index % 26).unwrap())))
        .collect();
    world.press(all.iter().copied());
    // Ctrl+C is an ordinary key here, so there is no room for it either.
    world.press([key('X'), ctrl('c')]);
    assert_eq!(world.shell().next_stop(), Ok(None));
    world.press([ctrl('\\')]);
    assert_eq!(world.shell().next_stop(), Ok(Some(Stop::CtrlBackslash)));
    assert_eq!(editor.next_key(), Ok(Some(all[0])));
    world.press([key('Y'), key('Z')]);
    let mut expected = all[1..].to_vec();
    expected.push(key('Y'));
    assert_eq!(editor.all_keys(), expected);
}

/// The 4,096 keys are for both ways together.
#[test]
fn full_lines_become_keys_without_a_loss() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let text = ("x".repeat(MAX_LINE - 1) + "\n").repeat(MAX_KEYS / MAX_LINE);
    world.enter(&text);
    shell.set_way(Way::Keys).unwrap();
    world.enter("yz");
    shell.set_way(Way::Lines).unwrap();
    world.enter("yz\n");
    assert_eq!(shell.read_text(BUFFER).len(), MAX_LINE);
    shell.set_way(Way::Keys).unwrap();
    assert_eq!(shell.all_keys(), keys(&text[MAX_LINE..]));
}

/// The terminal keeps Shift with Page Up and Page Down for itself.
#[test]
fn keys_for_scrolling_reach_no_program() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 3);
    let editor = world.tool(31);
    editor.print("1\n2\n3\n4\n5");
    assert_eq!(world.grid.rows(), ["3", "4", "5"]);
    editor.set_way(Way::Keys).unwrap();
    world.press([PAGE_UP]);
    assert_ne!(world.grid.rows(), ["3", "4", "5"]);
    world.press([PAGE_DOWN]);
    assert_eq!(editor.next_key(), Ok(None));
    world.press([PAGE_UP]);
    // Any other key leads back to the end, and the program gets it.
    world.press([key('a')]);
    assert_eq!(world.grid.rows(), ["3", "4", "5"]);
    assert_eq!(editor.all_keys(), keys("a"));
}

/// Cursor, screen and look are as at the start.
#[test]
fn the_end_of_the_program_with_the_keys_restores_the_screen() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 3);
    let shell = world.shell();
    shell.print("$ vi\n");
    let editor = world.tool(31);
    editor.set_way(Way::Keys).unwrap();
    editor.print("\u{1b}[?1049h\u{1b}[?25l\u{1b}[H\u{1b}[1;4;7;31;42mfull");
    assert_eq!(world.grid.rows(), ["full", "", ""]);
    assert!(!world.grid.cursor().2);
    world.end(31);
    assert_eq!(world.grid.rows(), ["$ vi", "", ""]);
    assert!(world.grid.cursor().2);
    shell.print("\u{1b}[3;1Hx");
    assert_eq!(
        world.grid.cell(2, 0),
        protocol::screen::Cell::new('x'),
        "the normal look"
    );
}

/// Somebody else can end without a change for the one with the keys.
#[test]
fn the_end_of_another_program_leaves_the_screen_alone() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 3);
    let (editor, other) = (world.tool(31), world.tool(32));
    other.print("x");
    editor.set_way(Way::Keys).unwrap();
    editor.print("\u{1b}[?1049h\u{1b}[?25l\u{1b}[Hfull");
    world.end(32);
    assert_eq!(world.grid.rows(), ["full", "", ""]);
    assert!(!world.grid.cursor().2);
    world.press([ENTER]);
    assert_eq!(editor.all_keys(), [ENTER]);
}
