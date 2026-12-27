//! Reading by lines: what a program gets, and what the person sees meanwhile.

use protocol::Error;
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::terminal::{MAX_KEYS, MAX_LINE, MAX_WAITING, Way};
use runtime::stand_in::StandIn;

use crate::common::{BACKSPACE, BUFFER, ENTER, World, ctrl, key, keys, refused};

/// Steps 1 to 5 of the example on the page. `stop.rs` has the others.
#[test]
fn a_person_corrects_a_line_and_cat_gets_it() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    assert_eq!(world.shell().set_way(Way::Lines), Ok(()));
    let cat = world.tool(31);
    let reading = cat.read(65_536);
    world.enter("hallo");
    world.press([BACKSPACE; 3]);
    assert_eq!(world.grid.row(0), "ha");
    world.enter("llo");
    assert_eq!(cat.result(&reading), None);
    assert_eq!(world.grid.row(0), "hallo");
    assert_eq!(world.grid.cursor(), (0, 5, true));
    world.press([ENTER]);
    assert_eq!(cat.text(&reading), "hallo\n");
    assert_eq!(world.grid.cursor(), (1, 0, true));
    cat.print("hallo\n");
    assert_eq!(world.grid.rows()[..3], ["hallo", "hallo", ""]);
    let reading = cat.read(65_536);
    assert_eq!(cat.result(&reading), None);
}

#[test]
fn text_is_shown_also_if_nobody_reads() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.enter("ab\ncd");
    assert_eq!(world.grid.rows(), ["ab", "cd", ""]);
    // What is finished waits for a reader.
    assert_eq!(world.shell().read_text(100), "ab\n");
}

#[test]
fn ctrl_h_is_the_same_as_backspace() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.enter("abc");
    world.press([ctrl('h'), ctrl('H'), key('x'), ENTER]);
    assert_eq!(world.grid.row(0), "ax");
    assert_eq!(world.shell().read_text(100), "ax\n");
}

/// Also if they have several bytes.
#[test]
fn backspace_removes_whole_characters() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.enter("aé漢🦀");
    // The last two take two columns each. The second one of them is empty.
    assert_eq!(world.grid.row(0), "aé漢 🦀");
    assert_eq!(world.grid.cursor(), (0, 6, true));
    world.press([BACKSPACE]);
    assert_eq!(world.grid.row(0), "aé漢");
    assert_eq!(world.grid.cursor(), (0, 4, true));
    world.press([BACKSPACE]);
    assert_eq!(world.grid.row(0), "aé");
    assert_eq!(world.grid.cursor(), (0, 2, true));
    world.press([ENTER]);
    assert_eq!(world.shell().read_text(100), "aé\n");
}

/// Everything before the line belongs to somebody else.
#[test]
fn an_empty_line_has_nothing_to_remove() {
    for remove in [BACKSPACE, ctrl('h'), ctrl('w'), ctrl('u')] {
        let root = StandIn::root();
        let world = World::new(&root, 20, 3);
        let shell = world.shell();
        world.enter("one\n");
        shell.print("name: ");
        world.press([remove, remove]);
        assert_eq!(world.grid.row(1), "name:", "{remove:?}");
        assert_eq!(world.grid.cursor(), (1, 6, true), "{remove:?}");
        world.enter("x");
        world.press([remove, remove]);
        assert_eq!(world.grid.row(1), "name:", "{remove:?}");
        world.enter("y\n");
        assert_eq!(world.grid.row(1), "name: y");
        assert_eq!(shell.read_text(100), "one\n", "{remove:?}");
        assert_eq!(shell.read_text(100), "y\n", "{remove:?}");
    }
}

#[test]
fn ctrl_w_removes_the_last_word_with_the_spaces_behind_it() {
    for (typed, left) in [
        ("one two", "one "),
        ("one two   ", "one "),
        ("one", ""),
        ("one  ", ""),
        ("a-b c.d", "a-b "),
        ("é 漢字", "é "),
    ] {
        for control in ['w', 'W'] {
            let root = StandIn::root();
            let world = World::new(&root, 20, 3);
            world.enter(typed);
            world.press([ctrl(control)]);
            let end = left.chars().count();
            assert_eq!(world.grid.row(0), left.trim_end(), "{typed:?}");
            assert_eq!(world.grid.cursor(), (0, end, true), "{typed:?}");
            world.enter("x\n");
            assert_eq!(world.shell().read_text(100), format!("{left}x\n"));
        }
    }
}

#[test]
fn ctrl_u_removes_the_whole_line() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.enter("one\ntwo three ");
    world.press([ctrl('u')]);
    assert_eq!(world.grid.rows(), ["one", "", ""]);
    assert_eq!(world.grid.cursor(), (1, 0, true));
    world.enter("x");
    world.press([ctrl('U')]);
    world.enter("four\n");
    // The line before is finished, so it stays.
    assert_eq!(world.shell().read_text(100), "one\n");
    assert_eq!(world.shell().read_text(100), "four\n");
}

/// A line that has gone into the next row on the screen is still one line.
#[test]
fn a_line_over_several_rows_can_be_corrected() {
    let root = StandIn::root();
    let world = World::new(&root, 5, 4);
    world.enter("abcdefg");
    assert_eq!(world.grid.rows(), ["abcde", "fg", "", ""]);
    world.press([BACKSPACE; 4]);
    world.enter("x");
    assert_eq!(world.grid.rows(), ["abcx", "", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 4, true));
    world.enter("yz12345");
    assert_eq!(world.grid.rows(), ["abcxy", "z1234", "5", ""]);
    world.press([ctrl('u')]);
    assert_eq!(world.grid.rows(), ["", "", "", ""]);
    world.enter("k\n");
    assert_eq!(world.shell().read_text(100), "k\n");
}

#[test]
fn ctrl_d_in_an_empty_line_is_one_end() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let cat = world.tool(31);
    // Somebody waits already.
    let reading = cat.read(100);
    world.press([ctrl('d')]);
    assert_eq!(cat.text(&reading), "");
    // Only one `read` gets it, and more can follow.
    let reading = cat.read(100);
    assert_eq!(cat.result(&reading), None);
    world.enter("x\n");
    assert_eq!(cat.text(&reading), "x\n");
    // The end also waits for a reader, in its place between the lines.
    world.enter("a\n");
    world.press([ctrl('D'), ctrl('d')]);
    world.enter("b\n");
    let read = [(); 4].map(|()| cat.read_text(100));
    assert_eq!(read, ["a\n", "", "", "b\n"]);
}

#[test]
fn ctrl_d_behind_text_finishes_the_line_without_its_end() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let cat = world.tool(31);
    world.enter("ab");
    world.press([ctrl('d')]);
    world.enter("cd\n");
    assert_eq!(cat.read_text(100), "ab");
    assert_eq!(cat.read_text(100), "cd\n");
    // Exactly as many bytes as there are. No end is left over.
    world.enter("ef");
    world.press([ctrl('d')]);
    assert_eq!(cat.read_text(1), "e");
    assert_eq!(cat.read_text(1), "f");
    let reading = cat.read(1);
    assert_eq!(cat.result(&reading), None);
}

/// After correcting it, the line is empty again.
#[test]
fn ctrl_d_after_a_removed_line_is_an_end() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.press([key('a'), BACKSPACE, ctrl('d')]);
    assert_eq!(world.shell().read_text(100), "");
}

#[test]
fn a_tab_joins_the_line() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    world.enter("a\tb\n");
    assert_eq!(world.shell().read_text(100), "a\tb\n");
    world.enter("ab\t");
    world.press([BACKSPACE]);
    world.enter("c\n");
    assert_eq!(world.grid.row(1), "abc");
    assert_eq!(world.shell().read_text(100), "abc\n");
}

#[test]
fn all_other_keys_do_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    world.enter("ab");
    let alt = |character| Key {
        alt: true,
        ..key(character)
    };
    let shift = |special| Key {
        shift: true,
        ..Key::new(KeyCode::Special(special))
    };
    let special = [
        Special::Up,
        Special::Down,
        Special::Left,
        Special::Right,
        Special::Home,
        Special::End,
        // Without Shift, these two do not scroll.
        Special::PageUp,
        Special::PageDown,
        Special::Insert,
        Special::Delete,
        Special::F1,
        Special::F12,
    ];
    world.press(special.map(|special| Key::new(KeyCode::Special(special))));
    world.press([shift(Special::Up), shift(Special::F5)]);
    world.press([key('\u{1b}'), ctrl('a'), ctrl('z'), ctrl('é'), ctrl('1')]);
    world.press([alt('a'), alt('c'), alt('d'), alt('h'), alt('u'), alt('é')]);
    assert_eq!(world.grid.rows(), ["ab", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 2, true));
    world.press([ENTER]);
    assert_eq!(world.shell().read_text(100), "ab\n");
    assert_eq!(world.shell().next_stop(), Ok(None));
}

/// The bit for Shift says nothing more: the character is a capital already.
#[test]
fn shift_changes_nothing_about_a_character() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 3);
    let shift = |character| Key {
        shift: true,
        ..key(character)
    };
    world.press([shift('A'), key('B'), shift('!'), ENTER]);
    assert_eq!(world.shell().read_text(100), "AB!\n");
}

#[test]
fn a_line_is_read_in_parts() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let (first, second) = (world.tool(31), world.tool(32));
    world.enter("hallo\nxy\n");
    assert_eq!(first.read_text(2), "ha");
    // All users share the stream, so it does not matter who reads the rest.
    assert_eq!(second.read_text(3), "llo");
    // One request never gets more than one line.
    assert_eq!(first.read_text(100), "\n");
    assert_eq!(first.read_text(3), "xy\n");
    // Bytes, and not characters.
    world.enter("é\n");
    let parts = [(); 3].map(|()| first.result(&first.read(1)).unwrap().unwrap());
    assert_eq!(parts, [[0xc3], [0xa9], [10]]);
}

#[test]
fn the_first_one_that_waits_gets_the_next_line() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let [a, b, c] = [31, 32, 33].map(|tool| world.tool(tool));
    let readings = [b.read(100), a.read(100), c.read(100)];
    world.enter("one\n");
    assert_eq!(b.text(&readings[0]), "one\n");
    assert_eq!(a.result(&readings[1]), None);
    assert_eq!(c.result(&readings[2]), None);
    // Now it is the last one.
    let again = b.read(100);
    world.enter("two\nthree\n");
    assert_eq!(a.text(&readings[1]), "two\n");
    assert_eq!(c.text(&readings[2]), "three\n");
    assert_eq!(b.result(&again), None);
}

/// Whoever waits gets the rest, because that is the next `read`.
#[test]
fn the_next_one_that_waits_gets_the_rest_of_a_line() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let [a, b, c] = [31, 32, 33].map(|tool| world.tool(tool));
    let readings = [a.read(2), b.read(1), c.read(100)];
    world.enter("hallo\n");
    assert_eq!(a.text(&readings[0]), "ha");
    assert_eq!(b.text(&readings[1]), "l");
    assert_eq!(c.text(&readings[2]), "lo\n");
}

#[test]
fn eight_programs_can_wait() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let first = 31;
    let last = first + MAX_WAITING as u64;
    let tools: Vec<_> = (first..=last).map(|tool| world.tool(tool)).collect();
    let (one_more, tools) = tools.split_last().unwrap();
    let readings: Vec<_> = tools.iter().map(|tool| tool.read(100)).collect();
    let refusal = one_more.result(&one_more.read(100));
    assert_eq!(refusal, Some(refused(Error::LimitReached)));
    for (tool, reading) in tools.iter().zip(&readings) {
        assert_eq!(tool.result(reading), None);
    }
    // Everything that does not wait works.
    one_more.print("x");
    world.enter("one\n");
    assert_eq!(tools[0].text(&readings[0]), "one\n");
    let reading = one_more.read(100);
    assert_eq!(one_more.result(&reading), None);
}

/// A program that asks for something else does not wait any more.
#[test]
fn a_reader_that_gives_up_loses_no_line() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let (a, b) = (world.tool(31), world.tool(32));
    let readings = [a.read(100), b.read(100)];
    a.print("x");
    assert_eq!(a.result(&readings[0]), Some(refused(Error::Gone)));
    world.enter("one\n");
    assert_eq!(b.text(&readings[1]), "one\n");
    // A second request to read takes a new place, and leaves none behind.
    let old = a.read(1);
    let new = a.read(100);
    assert_eq!(a.result(&old), Some(refused(Error::Gone)));
    world.enter("two\nthree\n");
    assert_eq!(a.text(&new), "two\n");
    assert_eq!(b.read_text(100), "three\n");
}

/// When the server hears of the end of a program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Told {
    /// Before somebody types.
    Before,
    /// Together with the keys.
    Meanwhile,
    /// Only later. When it answers, nobody is there.
    Later,
}

#[test]
fn the_line_of_a_reader_that_has_ended_goes_to_the_next_one() {
    for told in [Told::Before, Told::Meanwhile, Told::Later] {
        let root = StandIn::root();
        let world = World::new(&root, 20, 3);
        let [a, b, c] = [31, 32, 33].map(|tool| world.tool(tool));
        // Types a line while this program ends.
        let end = |tool, line: &str| {
            match told {
                Told::Before => world.end(tool),
                Told::Meanwhile => world.end_silently(tool),
                Told::Later => world.server.client(tool).end(),
            }
            world.enter(line);
            if told == Told::Later {
                world.end(tool);
            }
        };
        let _reading = a.read(100);
        end(31, "one\n");
        assert_eq!(b.read_text(100), "one\n", "{told:?}");
        // And also to one that waits already.
        let readings = [b.read(100), c.read(100)];
        end(32, "two\n");
        assert_eq!(b.result(&readings[0]), None, "{told:?}");
        assert_eq!(c.text(&readings[1]), "two\n", "{told:?}");
    }
}

#[test]
fn the_end_for_a_reader_that_has_ended_goes_to_the_next_one() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 3);
    let [a, b] = [31, 32].map(|tool| world.tool(tool));
    let readings = [a.read(100), b.read(100)];
    world.server.client(31).end();
    world.press([ctrl('d')]);
    assert_eq!(a.result(&readings[0]), None);
    assert_eq!(b.text(&readings[1]), "");
}

/// The byte 10 is a part of the line, so there is room for 1,023 others.
#[test]
fn a_line_has_at_most_1024_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let full = "x".repeat(MAX_LINE - 1);
    world.enter(&full);
    world.enter("yz");
    world.press([ENTER]);
    assert_eq!(shell.read_text(BUFFER), format!("{full}\n"));
    // What does not fit leaves no trace. So one more Backspace removes an `x`.
    world.enter(&full);
    world.enter("yz");
    world.press([BACKSPACE; 2]);
    world.enter("ab\n");
    let start = &full[..MAX_LINE - 3];
    assert_eq!(shell.read_text(BUFFER), format!("{start}ab\n"));
}

/// A character of two bytes does not fit where one byte is left.
#[test]
fn characters_that_do_not_fit_are_ignored() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let start = "x".repeat(MAX_LINE - 2);
    world.enter(&start);
    world.enter("é漢y\n");
    let line = world.shell().read_text(BUFFER);
    assert_eq!(line, format!("{start}y\n"));
}

/// "A line can have 1,024 bytes together with the byte 10, so Enter always fits." Nobody knows
/// before that it will be Ctrl+D, which needs no byte.
#[test]
fn a_full_line_can_be_finished_with_ctrl_d() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    world.enter(&"x".repeat(MAX_LINE + 10));
    world.press([ctrl('d')]);
    let count = world.shell().read_text(BUFFER).len();
    assert_eq!(count, MAX_LINE - 1);
}

#[test]
fn it_keeps_4096_keys_that_nobody_has_read() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let line = "x".repeat(MAX_LINE - 1) + "\n";
    let lines = MAX_KEYS / MAX_LINE;
    world.enter(&line.repeat(lines));
    world.enter("more\n");
    for _ in 0..lines {
        assert_eq!(shell.read_text(BUFFER), line);
    }
    let reading = shell.read(BUFFER);
    assert_eq!(shell.result(&reading), None);
    // Now there is room again.
    world.enter("again\n");
    assert_eq!(shell.text(&reading), "again\n");
}

/// Keys that remove others need no place for themselves.
#[test]
fn keys_that_are_corrected_do_not_count() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    for _ in 0..MAX_KEYS {
        world.press([key('a'), BACKSPACE]);
    }
    let words = keys(&"word ".repeat(100));
    for _ in 0..10 {
        world.press(words.iter().copied().chain([ctrl('u')]));
    }
    world.enter("ok\n");
    assert_eq!(shell.read_text(100), "ok\n");
}
