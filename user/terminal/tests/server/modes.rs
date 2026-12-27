//! `set_mode`, `mode`, `set_front`, `front` and `forget`, and what is shown while typing.

use protocol::keyboard::Key;
use protocol::streams;
use protocol::terminal::{INPUT, OUTPUT, Stop, Way};
use protocol::{Argument, Error, Message, ProgramNumber};
use runtime::stand_in::StandIn;

use crate::common::{
    BACKSPACE, ENTER, ENTER_IS_10, INIT, LINES, SHELL, SHOWS, STOPS, UP, USUAL, World, ctrl, key,
    refused, special,
};

/// "The operations from 22 on are for every user of one of the two streams, and fail with
/// `NotAllowed` for all others."
#[test]
fn every_user_of_a_stream_may_do_all_of_it() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    for (tool, closed) in [(31, INPUT), (32, OUTPUT), (33, 0)] {
        let tool = world.tool(tool);
        if closed != 0 {
            tool.ask(streams::Request::Close { stream: closed })
                .unwrap();
        }
        assert_eq!(tool.set_mode_with(3, 7), Ok(()));
        assert_eq!(tool.mode(), Ok((3, 7)));
        assert_eq!(tool.set_front(9), Ok(()));
        assert_eq!(tool.front(), Ok(9));
        assert_eq!(tool.forget(), Ok(()));
        assert_eq!(tool.set_mode_with(USUAL, 0), Ok(()));
        assert_eq!(tool.set_front(0), Ok(()));
        assert_eq!(tool.front(), Ok(0));
    }
    // One that has closed both is no user any more.
    let last = world.tool(34);
    for stream in [INPUT, OUTPUT] {
        last.ask(streams::Request::Close { stream }).unwrap();
    }
    world.enter("kept\n");
    for other in [last, world.program(40), world.program(INIT)] {
        assert_eq!(other.set_mode_with(0, 1), refused(Error::NotAllowed));
        assert_eq!(other.mode(), refused(Error::NotAllowed));
        assert_eq!(other.set_front(5), refused(Error::NotAllowed));
        assert_eq!(other.front(), refused(Error::NotAllowed));
        assert_eq!(other.forget(), refused(Error::NotAllowed));
    }
    let shell = world.shell();
    assert_eq!((shell.mode(), shell.front()), (Ok((USUAL, 0)), Ok(0)));
    assert_eq!(shell.read_text(100), "kept\n");
}

/// Both count before `NotAllowed`.
#[test]
fn wrong_numbers_are_refused_and_change_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    shell.set_mode_with(5, u64::MAX).unwrap();
    shell.set_front(ProgramNumber::MAX).unwrap();
    let numbers = [16, 31, 1 << 32, u64::MAX].map(|number| (0x7_0016, number));
    let groups = [ProgramNumber::MAX + 1, u64::MAX].map(|number| (0x7_0018, number));
    for (label, number) in numbers.into_iter().chain(groups) {
        for program in [SHELL, 40, INIT] {
            let message = Message {
                label,
                words: [number, 0, 0, 0],
                capability: None,
            };
            let answer = world.server.message(program, message);
            let wrong = Error::InvalidArgument(Argument::Word1).encode();
            assert_eq!(answer, Some(wrong), "{label:#x} {number}");
        }
    }
    assert_eq!(shell.mode(), Ok((5, u64::MAX)));
    assert_eq!(shell.front(), Ok(ProgramNumber::MAX));
}

/// "At the start, the mode is 15 and the number is 0. They belong to the terminal, and stay when a
/// program ends."
#[test]
fn mode_and_group_belong_to_the_terminal() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    assert_eq!((shell.mode(), shell.front()), (Ok((USUAL, 0)), Ok(0)));
    for mode in 0..=15 {
        let tool = world.tool(100 + mode);
        tool.set_mode_with(mode, 1_000 + mode).unwrap();
        tool.set_front(100 + mode).unwrap();
        world.end(100 + mode);
        assert_eq!(shell.mode(), Ok((mode, 1_000 + mode)));
        assert_eq!(shell.front(), Ok(100 + mode));
    }
    // Without a new number, it is 0.
    shell.set_mode(USUAL);
    assert_eq!(shell.mode(), Ok((USUAL, 0)));
}

/// The terminal "does nothing with it: other programs can still read."
#[test]
fn the_group_in_front_keeps_nobody_from_reading() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (shell, cat) = (world.shell(), world.tool(31));
    shell.set_front(77).unwrap();
    world.enter("one\n");
    assert_eq!(cat.read_text(100), "one\n");
    world.press([ctrl('c')]);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    assert_eq!(shell.front(), Ok(77));
}

/// Each of the four bits does its own part, whatever the others are.
#[test]
fn every_bit_works_alone_and_together_with_all_others() {
    for mode in 0..=15 {
        let has = |bit| mode & bit != 0;
        let root = StandIn::root();
        let world = World::new(&root, 40, 5);
        let (shell, cat) = (world.shell(), world.tool(31));
        shell.set_mode(mode);

        // Reading by lines or as bytes, and whether it is shown.
        world.enter("abc");
        world.press([BACKSPACE]);
        let (shown, read) = match (has(LINES), has(SHOWS)) {
            (true, true) => ("ab", None),
            (true, false) => ("", None),
            (false, true) => ("abc^?", Some(b"abc\x7f")),
            (false, false) => ("", Some(b"abc\x7f")),
        };
        assert_eq!(world.grid.row(0), shown, "mode {mode}");
        let result = cat.read_now(100);
        match read {
            Some(bytes) => assert_eq!(result.unwrap(), bytes, "mode {mode}"),
            None => assert_eq!(result, refused(Error::NotYet), "mode {mode}"),
        }
        shell.forget().unwrap();
        shell.print("\u{1b}[2J\u{1b}[H");

        // Ctrl+C.
        world.press([key('x'), ctrl('c'), key('y')]);
        let stop = has(STOPS).then_some(Stop::CtrlC);
        assert_eq!(shell.next_stop(), Ok(stop), "mode {mode}");
        if has(STOPS) {
            assert_eq!(world.grid.shows("^C"), has(SHOWS), "mode {mode}");
        }
        if !has(SHOWS) {
            assert_eq!(world.grid.row(0), "", "mode {mode}");
        }
        // Ctrl+J finishes a line in every mode in which Enter does not.
        let end = if has(ENTER_IS_10) { ENTER } else { ctrl('j') };
        world.press([end]);
        let expected: &[u8] = match (has(LINES), has(STOPS)) {
            // It removes the line.
            (true, true) => b"y\n",
            (false, true) => b"xy\n",
            (_, false) => b"x\x03y\n",
        };
        assert_eq!(cat.read_now(100).unwrap(), expected, "mode {mode}");

        // Enter.
        world.press([key('z'), ENTER, ctrl('m')]);
        let result = cat.read_now(100);
        match (has(LINES), has(ENTER_IS_10)) {
            (true, true) => assert_eq!(result.unwrap(), b"z\n", "mode {mode}"),
            (true, false) => assert_eq!(result, refused(Error::NotYet), "mode {mode}"),
            (false, true) => assert_eq!(result.unwrap(), b"z\n\r", "mode {mode}"),
            (false, false) => assert_eq!(result.unwrap(), b"z\r\r", "mode {mode}"),
        }
    }
}

/// "Without it, Enter gives 13. For lines, that does not finish the line, but Ctrl+J does."
#[test]
fn enter_can_join_a_line() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    shell.set_mode(USUAL - ENTER_IS_10);
    let reading = shell.read(100);
    world.press([key('a'), ENTER, key('b')]);
    assert_eq!(shell.result(&reading), None);
    world.press([ctrl('j')]);
    assert_eq!(shell.text(&reading), "a\rb\n");
}

/// "It shows characters as usual, goes to the next row for 10 and 13, and shows every other byte
/// below 32 as `^` and a letter, such as `^A`, and 127 as `^?`."
#[test]
fn what_is_shown_while_reading_as_bytes() {
    let shown = |keys: &[Key], mode| {
        let root = StandIn::root();
        let world = World::new(&root, 40, 4);
        world.shell().set_mode(mode);
        world.press(keys.iter().copied());
        (world.grid.rows(), world.grid.cursor())
    };
    let first = |keys: &[Key]| shown(keys, SHOWS).0[0].clone();
    assert_eq!(first(&[key('a'), key('é'), key('~')]), "aé~");
    let two_rows = |mode, end| shown(&[key('a'), end, key('b')], mode).0[..2].to_vec();
    for mode in [SHOWS, SHOWS | ENTER_IS_10] {
        for end in [ENTER, ctrl('j'), ctrl('m')] {
            assert_eq!(two_rows(mode, end), ["a", "b"], "{end:?}");
        }
    }
    assert_eq!(first(&[ctrl('a'), ctrl('Z'), ctrl(' ')]), "^A^Z^@");
    assert_eq!(first(&[ctrl('c'), ctrl('d'), ctrl('h')]), "^C^D^H");
    assert_eq!(first(&[key('\t'), key('x')]), "^Ix");
    assert_eq!(first(&[key('\u{1b}'), ctrl(']'), ctrl('^')]), "^[^]^^");
    assert_eq!(first(&[ctrl('_'), BACKSPACE, ctrl('?')]), "^_^?^?");
    // So a key that is no character cannot move the cursor.
    assert_eq!(
        first(&[UP, special(protocol::keyboard::Special::F1)]),
        "^[[A^[OP"
    );
    let (rows, cursor) = shown(&[UP, key('a'), ENTER], 0);
    assert_eq!((rows[0].as_str(), cursor), ("", (0, 0, true)));
}

/// "For Ctrl+C and Ctrl+\, the terminal shows `^C` or `^\`, unless they are ordinary keys, or the
/// mode shows nothing."
#[test]
fn both_keys_for_stopping_are_shown_like_the_rest() {
    for mode in [LINES, 0] {
        for shows in [SHOWS, 0] {
            let root = StandIn::root();
            let world = World::new(&root, 40, 4);
            world.shell().set_mode(mode | shows | STOPS);
            world.press([ctrl('c'), ctrl('\\')]);
            let expected = if shows == SHOWS { "^C^\\" } else { "" };
            assert_eq!(world.grid.row(0), expected, "{mode} {shows}");
        }
    }
}

/// A password: nothing is shown, and it can still be corrected.
#[test]
fn a_line_can_be_corrected_without_being_shown() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 4);
    let shell = world.shell();
    shell.print("password: ");
    shell.set_mode(USUAL - SHOWS);
    world.enter("abc");
    world.press([BACKSPACE, ctrl('w')]);
    world.enter("one two");
    world.press([ctrl('w')]);
    world.enter("x");
    assert_eq!(world.grid.rows(), ["password:", "", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 10, true));
    world.press([ENTER]);
    assert_eq!(shell.read_text(100), "one x\n");
    assert_eq!(world.grid.row(0), "password:");
}

/// What the first part of a line has not shown, the second part must not remove from the screen.
#[test]
fn removing_a_hidden_part_leaves_the_text_before_it_alone() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 4);
    let shell = world.shell();
    shell.print("$ ");
    shell.set_mode(USUAL - SHOWS);
    world.enter("abc");
    shell.set_mode(USUAL);
    world.enter("de");
    assert_eq!(world.grid.row(0), "$ de");
    world.press([BACKSPACE; 5]);
    assert_eq!(world.grid.row(0), "$");
    world.enter("f\n");
    assert_eq!(world.grid.row(0), "$ f");
    assert_eq!(shell.read_text(100), "f\n");
}

/// "All that was typed and that nobody has read is gone, in all three ways of reading."
#[test]
fn forget_throws_away_what_was_typed() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let (shell, tool) = (world.shell(), world.tool(31));
    // By lines: finished ones, the rest of one, the end, and the unfinished one.
    world.enter("one\ntwo\n");
    assert_eq!(shell.read_text(1), "o");
    world.press([ctrl('d'), key('x')]);
    tool.forget().unwrap();
    let reading = shell.read(100);
    assert_eq!(shell.result(&reading), None);
    world.enter("y\n");
    assert_eq!(shell.text(&reading), "y\n");
    // As bytes, also the rest of a key.
    shell.set_mode(0);
    world.press([UP, UP]);
    assert_eq!(shell.read_text(1), "\u{1b}");
    tool.forget().unwrap();
    assert_eq!(shell.read_now(100), refused(Error::NotYet));
    world.enter("z");
    assert_eq!(shell.read_all(), b"z");
    // By keys. It still has them.
    shell.set_way(Way::Keys).unwrap();
    world.press([key('a'), UP]);
    tool.forget().unwrap();
    assert_eq!(shell.next_key(), Ok(None));
    world.press([UP]);
    assert_eq!(shell.all_keys(), [UP]);
}

/// The text on the screen stays, and nobody can remove it with Backspace.
#[test]
fn what_was_forgotten_cannot_be_corrected() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 5);
    let shell = world.shell();
    shell.print("$ ");
    world.enter("abc");
    shell.forget().unwrap();
    let before = world.grid.cursor();
    world.press([BACKSPACE, BACKSPACE]);
    assert_eq!(world.grid.cursor(), before);
    world.enter("d\n");
    assert_eq!(shell.read_text(100), "d\n");
}
