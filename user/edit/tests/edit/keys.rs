//! Every key and every question, in the whole program.

use protocol::Error;
use protocol::streams::WRITE;
use protocol::terminal::{OUTPUT, SET_KEYS};
use runtime::command::Command;

use crate::world::{STREAMS, TERMINAL, World, keys, stream_at};

/// For steps after which nobody looks.
fn nothing(_: &World) {}

/// Makes a look at the rows of the text, without empty ones at the end, and at the cursor.
fn shows(rows: &'static [&str], cursor: (usize, usize)) -> impl Fn(&World) {
    move |world| {
        let mut shown = world.rows();
        shown.pop();
        while shown.last().is_some_and(String::is_empty) {
            shown.pop();
        }
        assert_eq!(shown, rows);
        assert_eq!(world.cursor(), cursor);
    }
}

/// Makes a look at the last row, which begins with this.
fn says(start: &'static str) -> impl Fn(&World) {
    move |world| {
        let row = world.last_row();
        assert!(row.starts_with(start), "{row:?} and not {start:?}");
    }
}

const POEM: &str = "one\ntwo words\n\tthree\nfour";

#[test]
fn every_key_that_moves() {
    let world = World::new(40, 4);
    world.write("poem", POEM);
    let whole = &["one", "two words", "        three"];
    world.edit(
        "poem",
        &[
            ("<right>", &shows(whole, (0, 1))),
            ("<end>", &shows(whole, (0, 3))),
            // Over the end of the line, and back.
            ("<right>", &shows(whole, (1, 0))),
            ("<left>", &shows(whole, (0, 3))),
            // The Tab covers the column 3.
            ("<down><down>", &shows(whole, (2, 0))),
            ("<right>", &shows(whole, (2, 8))),
            ("<up>", &shows(whole, (1, 8))),
            // The column stays while it goes through a shorter line.
            ("<up>", &shows(whole, (0, 3))),
            ("<down>", &shows(whole, (1, 8))),
            ("<home>", &shows(whole, (1, 0))),
            (
                "<^end>",
                &shows(&["two words", "        three", "four"], (2, 4)),
            ),
            (
                "<right><down>",
                &shows(&["two words", "        three", "four"], (2, 4)),
            ),
            ("<^home>", &shows(whole, (0, 0))),
            ("<left><up>", &shows(whole, (0, 0))),
            // Two rows, so one stays on the screen.
            (
                "<pagedown>",
                &shows(&["two words", "        three", "four"], (1, 0)),
            ),
            (
                "<pagedown>",
                &shows(&["two words", "        three", "four"], (2, 0)),
            ),
            ("<pageup>", &shows(whole, (1, 0))),
            ("<pageup><pageup>", &shows(whole, (0, 0))),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("poem").unwrap(), POEM);
}

#[test]
fn every_key_that_changes_the_text() {
    let world = World::new(40, 5);
    world.edit(
        "new",
        &[
            ("ab cd", &shows(&["ab cd"], (0, 5))),
            // One word at a time.
            ("^z", &shows(&["ab"], (0, 3))),
            ("^z", &shows(&[], (0, 0))),
            ("^z", &says("There is nothing to undo")),
            ("^y^y", &shows(&["ab cd"], (0, 5))),
            ("^y", &says("There is nothing to redo")),
            ("<left><left>\n", &shows(&["ab", "cd"], (1, 0))),
            ("<back>", &shows(&["ab cd"], (0, 3))),
            ("<back><back>", &shows(&["acd"], (0, 1))),
            // Three characters are one change.
            ("^z", &shows(&["ab", "cd"], (1, 0))),
            ("^z<home><del><del>", &shows(&[" cd"], (0, 0))),
            ("^z", &shows(&["ab cd"], (0, 0))),
            ("\t", &shows(&["        ab cd"], (0, 8))),
            ("\n\nx\n", &shows(&["", "", "x", "ab cd"], (3, 0))),
            // Two lines that are cut one after the other stay together.
            ("<up>^k^k", &shows(&[], (2, 0))),
            ("^k", &says("There is no line here")),
            ("<^home>^u", &shows(&["x", "ab cd"], (2, 0))),
            (
                "^u", // The first line has moved out of the screen.
                &shows(&["ab cd", "x", "ab cd"], (3, 0)),
            ),
            ("^z^z", &shows(&[], (0, 0))),
            ("^q", &says("Changed. s: save t: throw away g: go on")),
            ("t", &nothing),
        ],
    );
    assert_eq!(world.names(), [""; 0]);
}

#[test]
fn cutting_the_last_line_and_putting_it_in() {
    let world = World::new(40, 5);
    world.write("a", "one\ntwo");
    world.edit(
        "a",
        &[
            ("^u", &says("No line was cut")),
            ("<down>^k", &shows(&["one"], (1, 0))),
            // At the same place, the text is the same again.
            ("^u^s", &says("Saved: a")),
            ("^z", &shows(&["one"], (1, 0))),
            // In front of another line, it stays a line of its own.
            ("<up>^u^s", &shows(&["two", "one"], (1, 0))),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "two\none\n");
}

#[test]
fn the_last_row() {
    let world = World::new(100, 3);
    let keys = "^S save  ^Q end  ^F search  ^Z undo  ^Y redo  ^K cut  ^U put in  ^N save as";
    let row = |start: &str| {
        let expected = format!("{start}  {keys}");
        move |world: &World| assert_eq!(world.last_row(), expected)
    };
    world.edit(
        "a.txt",
        &[
            ("<up>", &row("a.txt")),
            ("x", &row("a.txt (changed)")),
            ("^z", &row("a.txt")),
            ("^y", &row("a.txt (changed)")),
            ("^s", &says("Saved: a.txt")),
            ("<up>", &row("a.txt")),
            // The word goes on, but not the change.
            ("y", &row("a.txt (changed)")),
            ("^z", &row("a.txt")),
            ("^z", &row("a.txt (changed)")),
            ("^c", &says("^Q ends the editor")),
            // Keys without a meaning.
            ("^x<esc><f1><insert><^left><^del>", &row("a.txt (changed)")),
            ("^qt", &nothing),
        ],
    );
    let long = "folder/".repeat(20) + "name";
    world.edit(
        &long,
        &[
            // The name keeps a quarter of the row, and the last keys are missing.
            (
                "<up>",
                &says("..lder/folder/folder/name  ^S save  ^Q end  ^F search  ^Z undo  ^Y redo  ^K cut  ^U put in  ^N save"),
            ),
            ("x", &says("..lder/folder/folder/name (changed)  ^S")),
            ("^qt", &nothing),
        ],
    );
    world.edit("", &[("<up>", &row("(no name)")), ("^q", &nothing)]);
}

#[test]
fn searching() {
    let world = World::new(30, 5);
    world.write("a", "abc\nxbcx\nabcabc\n");
    let whole = &["abc", "xbcx", "abcabc"];
    let place = |place: (usize, usize), row: &'static str| {
        move |world: &World| {
            assert_eq!(world.last_row(), row);
            let cells = world.cells();
            let marked = cells.iter().take(30 * 4).position(|cell| cell.exchanged);
            assert_eq!(marked, Some(place.0 * 30 + place.1));
            // It stands behind what is typed.
            assert_eq!(world.cursor(), (4, row.len()));
        }
    };
    world.edit(
        "a",
        &[
            ("<right>^fbd<back>c", &says("Search: bc")),
            ("\n", &place((0, 1), "Search: bc")),
            ("\n", &place((1, 1), "Search: bc")),
            ("\n\n", &place((2, 4), "Search: bc")),
            ("\n", &place((0, 1), "Found from the start: bc")),
            // Another text begins at the cursor.
            ("<back>\n", &place((0, 1), "Search: b")),
            ("cx", &says("Search: bcx")),
            ("\n", &place((1, 1), "Search: bcx")),
            ("y\n", &says("Not found: bcxy")),
            ("<esc>", &shows(whole, (1, 1))),
            // Only Enter searches for the same text again, which is not there.
            ("^f\n", &says("Not found: bcxy")),
            ("^c^fc\nx<esc>", &shows(whole, (1, 2))),
            // Once more goes on behind the place where the last one has ended.
            ("^f\n<esc>", &shows(whole, (2, 2))),
            ("^f\n<esc>", &shows(whole, (2, 5))),
            ("<^home>^f\n<esc>", &shows(whole, (0, 2))),
            ("^fcab\n<esc>", &shows(whole, (2, 2))),
            // Keys without a meaning leave the search open.
            ("^f<up>^x^q", &says("Search:")),
            // There is only one, so it finds the same place.
            ("<esc>^f\n", &place((2, 2), "Found from the start: cab")),
            ("<esc>^q", &nothing),
        ],
    );
}

#[test]
fn a_search_after_a_change_begins_at_the_cursor() {
    let world = World::new(30, 4);
    world.write("a", "xaaa");
    world.edit(
        "a",
        &[
            ("^fa\n<esc>", &shows(&["xaaa"], (0, 1))),
            ("<del>^f\n<esc>", &shows(&["xaa"], (0, 1))),
            ("^f\n<esc>", &shows(&["xaa"], (0, 2))),
            ("^qt", &nothing),
        ],
    );
}

#[test]
fn a_tab_can_be_searched() {
    let world = World::new(30, 4);
    world.write("a", "a b\n\tb");
    world.edit(
        "a",
        &[
            ("^f\tb\n<esc>", &shows(&["a b", "        b"], (1, 0))),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn the_question_at_the_end() {
    let world = World::new(60, 4);
    world.write("a", "old");
    let asks = says("Changed. s: save t: throw away g: go on");
    let stays = shows(&["xold"], (0, 1));
    world.edit(
        "a",
        &[
            ("x^q", &asks),
            // Every other key leaves the question open.
            ("x<up>\n^q^s", &asks),
            ("g", &stays),
            ("^q<esc>", &stays),
            ("^q^c", &stays),
            ("^qt", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "old");
    world.edit("a", &[("x^qs", &nothing)]);
    assert_eq!(world.read("a").unwrap(), "xold");
    // Without a name, it asks for one first.
    world.edit(
        "",
        &[
            ("new^qs", &says("Name of the file:")),
            ("b", &says("Name of the file: b")),
            ("\n", &nothing),
        ],
    );
    assert_eq!(world.read("b").unwrap(), "new");
    // Who changes their mind there does not end the editor by saving later.
    world.edit(
        "",
        &[
            ("new^qs<esc>", &says("Not saved")),
            ("^sc\n", &says("Saved: c")),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn wide_lines_move_sideways() {
    let world = World::new(10, 4);
    world.write("a", "0123456789\n0123456789abcdefghij\n\t\tx");
    world.edit(
        "a",
        &[
            // Only the line with the cursor moves. `<` and `>` say that there is more.
            (
                "<down>",
                &shows(&["0123456789", "012345678>", "         >"], (1, 0)),
            ),
            (
                "<right><right><right><right><right><right><right><right>",
                &shows(&["0123456789", "012345678>", "         >"], (1, 8)),
            ),
            (
                "<right>",
                &shows(&["0123456789", "<6789abcd>", "         >"], (1, 4)),
            ),
            (
                "<end>",
                &shows(&["0123456789", "<ghij", "         >"], (1, 5)),
            ),
            (
                "<up>",
                &shows(&["<6789", "012345678>", "         >"], (0, 5)),
            ),
            // The end of two Tabs and a letter is column 17.
            (
                "<^end>",
                &shows(&["0123456789", "012345678>", "<     x"], (2, 7)),
            ),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn a_very_small_screen() {
    // With a single row, the text is in it, and questions cover it.
    let world = World::new(10, 1);
    world.write("a", "one\ntwo");
    let row = |row: &'static str, column| {
        move |world: &World| {
            assert_eq!(world.rows(), [row]);
            assert_eq!(world.cursor(), (0, column));
        }
    };
    world.edit(
        "a",
        &[
            ("<right>", &row("one", 1)),
            ("<down>x", &row("txwo", 2)),
            ("^q", &row("Changed. s", 9)),
            ("g", &row("txwo", 2)),
            ("^fo\n", &row("Search: o", 9)),
            ("neverthere\n", &row("neverthere"[1..].into(), 9)),
            ("<esc>", &row("txwo", 3)),
            ("^s", &row("Saved: a", 3)),
            ("<pageup>", &row("one", 3)),
            ("^q", &nothing),
        ],
    );
    assert_eq!(world.read("a").unwrap(), "one\ntxwo");

    let world = World::new(1, 1);
    world.edit("b", &[("a\nbc<left>^s", &nothing), ("^q", &nothing)]);
    assert_eq!(world.read("b").unwrap(), "a\nbc");
}

#[test]
fn control_characters_have_a_shape_of_their_own() {
    let world = World::new(40, 4);
    world.write("a", "a\x1b[2Jb\r\n\u{7f}\u{85}\0\n漢e\u{301}x");
    // The wide character has a second cell, which is a space.
    let rows = &["a^[[2Jb^M", "^?<85>^@", "漢 e<301>x"];
    world.edit(
        "a",
        &[
            ("<right>", &shows(rows, (0, 1))),
            ("<right>", &shows(rows, (0, 3))),
            ("<^end><left>", &shows(rows, (2, 8))),
            ("<left>", &|world: &World| {
                shows(rows, (2, 3))(world);
                // The number is no text of the file, so its colours are exchanged.
                let cells = world.cells();
                let marked = cells[80..].iter().take(10).map(|cell| cell.exchanged);
                let expected = "漢 e<301>x".chars().map(|one| "<301>".contains(one));
                assert!(marked.eq(expected.chain([false])));
            }),
            ("^s^q", &nothing),
        ],
    );
    assert_eq!(
        world.read("a").unwrap(),
        "a\x1b[2Jb\r\n\u{7f}\u{85}\0\n漢e\u{301}x"
    );
}

#[test]
fn wide_characters_take_two_columns() {
    let world = World::new(10, 5);
    // The first line fits exactly, and the second one is too long by a half.
    world.write("a", "漢字漢字漢\nx漢字漢字漢\nabcde\n");
    const FIRST: &str = "漢 字 漢 字 漢";
    const SECOND: &str = "x漢 字 漢 字 >";
    let start = &[FIRST, SECOND, "abcde"];
    world.edit(
        "a",
        &[
            ("<right>", &shows(start, (0, 2))),
            // The column 2 is the second half of a character, so the cursor stands on the first.
            ("<down>", &shows(start, (1, 1))),
            // It has not forgotten its column.
            ("<down>", &shows(start, (2, 2))),
            ("<up><up>", &shows(start, (0, 2))),
            // Narrow ones in the place of wide ones, and back.
            ("<del>", &shows(&["漢 漢 字 漢", SECOND, "abcde"], (0, 2))),
            ("ab", &shows(&["漢 ab漢 字 漢", SECOND, "abcde"], (0, 4))),
            ("^z^z", &shows(start, (0, 2))),
            // It moves by 5 columns. The mark covers the second half of `漢` in the columns 4
            // and 5.
            ("<end>", &shows(&["<字 漢", SECOND, "abcde"], (0, 5))),
            ("<down><end>", &shows(&[FIRST, "< 字 漢", "abcde"], (1, 6))),
            // The mark `>` would cover a half of the character at the cursor. So the line moves.
            (
                "<home>y<end><left><left>",
                &shows(&[FIRST, "<漢 字 漢", "abcde"], (1, 3)),
            ),
            ("<left>", &shows(&[FIRST, "yx漢 字 漢  >", "abcde"], (1, 6))),
            ("^qt", &nothing),
        ],
    );
}

#[test]
fn a_very_small_screen_with_wide_characters() {
    let row = |row: &'static str, column| {
        move |world: &World| {
            assert_eq!(world.rows()[0], row);
            assert_eq!(world.cursor(), (0, column));
        }
    };
    let world = World::new(3, 2);
    world.write("a", "漢字x");
    world.edit(
        "a",
        &[
            // Only a half of the second one fits, and there is no room for marks.
            ("<up>", &row("漢", 0)),
            // Now it is the first one of which only a half would fit.
            ("<right>", &row(" 字", 1)),
            ("<right>", &row("字 x", 2)),
            ("<right>", &row(" x", 2)),
            ("^q", &nothing),
        ],
    );
    // One column never shows any of them.
    let world = World::new(1, 2);
    world.write("a", "漢x");
    world.edit(
        "a",
        &[
            ("<up>", &row("", 0)),
            ("<right>", &row("x", 0)),
            ("^q", &nothing),
        ],
    );
}

#[test]
fn names_with_wide_and_invisible_characters() {
    let world = World::new(40, 3);
    world.edit(
        "漢e\u{301}",
        &[
            ("<up>", &says("漢 e<301>  ^S save  ^Q end")),
            ("^s", &says("Saved: 漢 e<301>")),
            ("^n", &|world: &World| {
                assert_eq!(world.last_row(), "Name of the file: 漢 e<301>");
                assert_eq!(world.cursor(), (2, 26));
            }),
            ("<back>", &|world: &World| {
                assert_eq!(world.last_row(), "Name of the file: 漢 e");
                assert_eq!(world.cursor(), (2, 21));
            }),
            // 18 columns are for the question, and 41 for the name. The last 39 fit.
            ("漢漢漢漢漢漢漢漢漢漢", &|world: &World| {
                let row = world.last_row();
                assert_eq!(
                    row,
                    format!("me of the file: 漢 e{}", "漢 ".repeat(10)).trim_end()
                );
                assert_eq!(world.cursor(), (2, 39));
            }),
            ("<esc>^q", &nothing),
        ],
    );
    let long = "漢".repeat(30);
    world.edit(
        &long,
        &[
            // Of 10 columns, the dots take 2.
            ("<up>", &says("..漢 漢 漢 漢   ^S save")),
            // A name that is too long by one column loses a whole character.
            ("x", &says("..漢 漢 漢 漢  (changed)  ^S save")),
            ("^qt", &nothing),
        ],
    );
}

#[test]
fn the_terminal_is_as_before_afterwards() {
    let world = World::new(30, 4);
    world.write("a", "text");
    world.print("before\n\x1b[31m$ edit");
    let (cells, cursor) = (world.cells(), world.cursor());
    // What is typed behind the last key belongs to the next program.
    world.edit("a", &[("x", &nothing), ("^qtls", &nothing)]);
    assert_eq!(world.rows(), ["before", "$ editls", "", ""]);
    world.press(keys("<back><back>"));
    assert_eq!((world.cells(), world.cursor()), (cells, cursor));
    // The editor has done it by itself, and not left it to the terminal.
    assert_eq!(world.terminal.count(TERMINAL, SET_KEYS), 2);

    // Also if the terminal refuses a request in the middle.
    world.press(keys("\n"));
    let mut count = 0;
    let result = world.run(&["edit", "a"], || {
        count += 1;
        // It gets the key, then no other one, and then it cannot draw.
        world.terminal.refuse(2, 1, Error::LimitReached);
        Some(keys("a"))
    });
    assert_eq!((result, count), (1, 1));
    assert_eq!(world.terminal.count(TERMINAL, SET_KEYS), 4);
    assert_eq!(
        world.rows()[..3],
        [
            "$ edit",
            "edit: the terminal: too many p",
            "rograms or files are in use"
        ]
    );
    world.press(keys("y"));
    assert_eq!(world.last_row(), "y");
}

#[test]
fn a_key_needs_one_request_with_few_bytes() {
    let world = World::new(100, 30);
    world.write("a", "a line of a text\n".repeat(1_000));
    let mut step = 0;
    let result = world.run(&["edit", "a"], || {
        let writes = world.terminal.count(STREAMS, WRITE);
        world.terminal.forget();
        step += 1;
        match step {
            // The first picture.
            1 => assert_eq!(writes, 1),
            // A letter, a move, and 100 keys at once.
            2..=4 => assert_eq!(writes, 1),
            // Nothing has changed.
            _ => assert_eq!(writes, 0),
        }
        Some(match step {
            1 => keys("x"),
            2 => keys("<down>"),
            3 => keys(&"<down>".repeat(100)),
            4 => keys("<f1>"),
            _ => keys("^qt"),
        })
    });
    assert_eq!(result, 0);
}

#[test]
fn wrong_words_and_streams() {
    let fails = |words: &[&str], message: &str| {
        let world = World::new(80, 5);
        world.write("a", "");
        assert_eq!(world.run(words, || panic!("it waits")), 1);
        assert_eq!(world.rows()[0], message);
        // The terminal has never changed its way of reading.
        world.press(keys("ls"));
        assert_eq!(world.rows()[1], "ls");
    };
    fails(&["edit", "-x", "a"], "edit: -x: there is no such option");
    fails(&["edit", "--all"], "edit: --all: there is no such option");
    fails(&["edit", "a", "b"], "edit: b: only one file can be open");
    fails(&["edit", ""], "edit: : no valid path");
    fails(&["edit", "a\x1b:"], "edit: a?:: no valid path");

    let world = World::new(80, 5);
    world.edit("-", &[("x^s^q", &nothing)]);
    let words = &["edit", "--", "-x"];
    assert_eq!(world.run(words, || Some(keys("y^s^q"))), 0);
    assert_eq!(world.names(), ["-", "-x"]);

    // A file instead of the terminal, or no stream at all.
    for (is_input, stream) in [
        (true, None),
        (false, None),
        (true, stream_at("files", 1)),
        (false, stream_at("files", 1)),
        (false, stream_at("terminal/1", OUTPUT + 5)),
    ] {
        let (_, command) = world.program();
        let mut streams = command.streams();
        if is_input {
            streams.stdin = stream;
        } else {
            streams.stdout = stream;
        }
        world.print("\x1b[H\x1b[2J");
        let command = Command::new(*command.root(), streams);
        let result = world.run_command(&command, &["edit", "a"], || panic!("it waits"));
        assert_eq!(result, 1);
        let message = "edit: stdin and stdout must be a terminal";
        assert_eq!(world.rows()[0], message);
    }
}
