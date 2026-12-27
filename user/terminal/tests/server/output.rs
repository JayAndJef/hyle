//! What can be printed: characters, escape codes, and scrolling back.

use protocol::keyboard::Key;
use protocol::screen::Cell;
use protocol::terminal::{MAX_LINES_BACK, Way};
use runtime::stand_in::StandIn;

use crate::common::{ENTER, INIT, PAGE_DOWN, PAGE_UP, SHELL, UP, World, key, keys};

/// Prints text on an empty screen. Returns the rows, and row and column of the cursor.
pub fn shown(columns: u64, rows: u64, text: &str) -> (Vec<String>, (usize, usize)) {
    let root = StandIn::root();
    let world = World::new(&root, columns, rows);
    world.shell().print(text);
    let (row, column, is_visible) = world.grid.cursor();
    assert!(is_visible, "{text:?} hides the cursor");
    (world.grid.rows(), (row, column))
}

/// Prints text on a screen with 10 columns and 4 rows, which must then show these rows and have
/// the cursor there.
#[track_caller]
pub fn check(text: &str, rows: [&str; 4], cursor: (usize, usize)) {
    let (found, place) = shown(10, 4, text);
    assert_eq!(found, rows, "{text:?}");
    assert_eq!(place, cursor, "{text:?}");
}

/// Prints text, and returns the cell in the first column of the first row.
fn first_cell(text: &str) -> Cell {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    world.shell().print(text);
    world.grid.cell(0, 0)
}

/// Four full rows for the codes that clear.
const FULL: &str = "aaaaaaaaaa\nbbbbbbbbbb\ncccccccccc\ndddddddddd";

#[test]
fn a_character_takes_one_column_or_two_or_none() {
    check("abc", ["abc", "", "", ""], (0, 3));
    // The wide ones have an empty column behind them, and the accent is not shown.
    check("é漢🦀\u{301}x", ["é漢 🦀 x", "", "", ""], (0, 6));
}

#[test]
fn after_the_last_column_the_cursor_waits() {
    check("0123456789", ["0123456789", "", "", ""], (0, 9));
    check("0123456789a", ["0123456789", "a", "", ""], (1, 1));
    // No empty row.
    check("0123456789\na", ["0123456789", "a", "", ""], (1, 1));
    check("0123456789\n\na", ["0123456789", "", "a", ""], (2, 1));
    // The look does not move it.
    check("0123456789\u{1b}[1ma", ["0123456789", "a", "", ""], (1, 1));
    check("0123456789\ra", ["a123456789", "", "", ""], (0, 1));
    check("0123456789\u{8}a", ["01234567a9", "", "", ""], (0, 9));
}

#[test]
fn control_characters_move_the_cursor() {
    check("ab\u{8}c", ["ac", "", "", ""], (0, 2));
    check("\u{8}\u{8}a", ["a", "", "", ""], (0, 1));
    // Not back into the row before.
    check("a\n\u{8}b", ["a", "b", "", ""], (1, 1));
    check("a\tb", ["a       b", "", "", ""], (0, 9));
    check("\tb", ["        b", "", "", ""], (0, 9));
    // A tab removes nothing.
    check("abc\r\tb", ["abc     b", "", "", ""], (0, 9));
    check("abc\rx", ["xbc", "", "", ""], (0, 1));
    check("abc\nx", ["abc", "x", "", ""], (1, 1));
}

#[test]
fn all_tabs_of_a_wide_row_are_multiples_of_8() {
    let (rows, _) = shown(40, 2, "\t1\t2\t\t3\n1234567\t8");
    assert_eq!(rows[0], format!("{:8}1{:7}2{:15}3", "", "", ""));
    assert_eq!(rows[1], "1234567 8");
}

/// "To the next column that is a multiple of 8, or to the last one."
#[test]
fn a_tab_near_the_end_of_a_row_goes_to_the_last_column() {
    let (rows, cursor) = shown(5, 2, "ab\t");
    assert_eq!((rows, cursor), (vec!["ab".into(), String::new()], (0, 4)));
    let (rows, _) = shown(5, 2, "ab\tc");
    assert_eq!(rows, ["ab  c", ""]);
}

#[test]
fn everything_moves_up_in_the_last_row() {
    check("1\n2\n3\n4\n5", ["2", "3", "4", "5"], (3, 1));
    check("1\n2\n3\n4\n", ["2", "3", "4", ""], (3, 0));
    let text = "1\n2\n3\n0123456789a";
    check(text, ["2", "3", "0123456789", "a"], (3, 1));
}

#[test]
fn other_control_characters_do_nothing() {
    let all = (0..32).chain(127..160).filter_map(char::from_u32);
    for control in all.filter(|control| !"\u{8}\t\n\r\u{1b}".contains(*control)) {
        let text = format!("a{control}b");
        check(&text, ["ab", "", "", ""], (0, 2));
    }
    // Also where the cursor waits.
    check("0123456789\u{7}\u{0}a", ["0123456789", "a", "", ""], (1, 1));
}

#[test]
fn bytes_that_are_no_text_appear_as_replacements() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    let shell = world.shell();
    shell.write(b"a\xffb\n");
    shell.write(b"\x80c\n");
    // Three bytes that begin a character of four. The page does not say how many replacements
    // that gives.
    shell.write(b"\xf0\x9f\xa6d\n");
    let rows = world.grid.rows();
    assert_eq!(rows[..2], ["a\u{fffd}b", "\u{fffd}c"]);
    let count = rows[2].chars().filter(|one| *one == '\u{fffd}').count();
    assert!((1..=3).contains(&count), "{rows:?}");
    assert_eq!(rows[2].trim_start_matches('\u{fffd}'), "d");
}

#[test]
fn characters_and_codes_can_be_split_anywhere() {
    let text = "é漢🦀\u{1b}[1;31mx\u{1b}[2;3Hy\u{1b}[?25l";
    for part in 1..=text.len() {
        let root = StandIn::root();
        let world = World::new(&root, 10, 4);
        let shell = world.shell();
        for bytes in text.as_bytes().chunks(part) {
            shell.write(bytes);
        }
        assert_eq!(world.grid.rows(), ["é漢 🦀 x", "  y", "", ""]);
        let look = Cell {
            colour: 1,
            bold: true,
            ..Cell::new('y')
        };
        assert_eq!(world.grid.cell(1, 2), look);
        assert!(!world.grid.cursor().2);
    }
}

#[test]
fn codes_move_the_cursor() {
    // To row 3 and column 5, counted from 1.
    let start = "\u{1b}[3;5H";
    for (code, cursor) in [
        ("[A", (1, 4)),
        ("[1A", (1, 4)),
        // 0 is the same as 1, as on other systems.
        ("[0A", (1, 4)),
        ("[2A", (0, 4)),
        ("[99A", (0, 4)),
        ("[B", (3, 4)),
        ("[9B", (3, 4)),
        ("[C", (2, 5)),
        ("[3C", (2, 7)),
        ("[99C", (2, 9)),
        ("[D", (2, 3)),
        ("[4D", (2, 0)),
        ("[65535D", (2, 0)),
        ("[G", (2, 0)),
        ("[1G", (2, 0)),
        ("[7G", (2, 6)),
        ("[99G", (2, 9)),
        ("[d", (0, 4)),
        ("[4d", (3, 4)),
        ("[99d", (3, 4)),
        ("[H", (0, 0)),
        ("[f", (0, 0)),
        ("[2H", (1, 0)),
        ("[;3H", (0, 2)),
        ("[2;3H", (1, 2)),
        ("[2;3f", (1, 2)),
        ("[0;0H", (0, 0)),
        ("[99;99H", (3, 9)),
        ("[1;99999H", (0, 9)),
    ] {
        let (rows, place) = shown(10, 4, &format!("{start}\u{1b}{code}"));
        assert_eq!(place, cursor, "{code}");
        assert_eq!(rows, ["", "", "", ""], "{code}");
        // The next character goes there.
        let (rows, _) = shown(10, 4, &format!("{start}\u{1b}{code}x"));
        assert_eq!(rows[cursor.0], format!("{:1$}x", "", cursor.1), "{code}");
    }
}

#[test]
fn codes_clear_parts_of_the_screen() {
    let (a, b, d) = ("aaaaaaaaaa", "bbbbbbbbbb", "dddddddddd");
    let end = "      cccc";
    for (code, rows) in [
        ("[J", [a, b, "ccccc", ""]),
        ("[0J", [a, b, "ccccc", ""]),
        ("[1J", ["", "", end, d]),
        ("[2J", ["", "", "", ""]),
        ("[3J", ["", "", "", ""]),
        ("[K", [a, b, "ccccc", d]),
        ("[0K", [a, b, "ccccc", d]),
        ("[1K", [a, b, end, d]),
        ("[2K", [a, b, "", d]),
    ] {
        // The cursor is on the sixth character of the third row, and stays there.
        let text = format!("{FULL}\u{1b}[3;6H\u{1b}{code}");
        check(&text, rows, (2, 5));
    }
}

#[test]
fn codes_choose_the_look() {
    let normal = Cell::new('x');
    let (bold, underlined, exchanged) = (
        Cell {
            bold: true,
            ..normal
        },
        Cell {
            underlined: true,
            ..normal
        },
        Cell {
            exchanged: true,
            ..normal
        },
    );
    let colour = |colour| Cell { colour, ..normal };
    let behind = |behind| Cell { behind, ..normal };
    let all = Cell {
        colour: 1,
        behind: 4,
        bold: true,
        underlined: true,
        exchanged: true,
        ..normal
    };
    for (code, cell) in [
        ("[1m", bold),
        ("[4m", underlined),
        ("[7m", exchanged),
        ("[1m\u{1b}[22m", normal),
        ("[4m\u{1b}[24m", normal),
        ("[7m\u{1b}[27m", normal),
        ("[30m", colour(0)),
        ("[31m", colour(1)),
        ("[37m", colour(7)),
        ("[90m", colour(8)),
        ("[97m", colour(15)),
        ("[38;5;0m", colour(0)),
        ("[38;5;200m", colour(200)),
        ("[38;5;255m", colour(255)),
        ("[31m\u{1b}[39m", normal),
        ("[40m", behind(0)),
        ("[41m", behind(1)),
        ("[47m", behind(7)),
        ("[100m", behind(8)),
        ("[107m", behind(15)),
        ("[48;5;17m", behind(17)),
        ("[41m\u{1b}[49m", normal),
        // Several in one code, from left to right.
        ("[1;4;7;31;44m", all),
        ("[38;5;1;48;5;4;1;4;7m", all),
        ("[1;4;7;31;44;0m", normal),
        ("[0;1m", bold),
        ("[31;32m", colour(2)),
        // One after the other, they add up.
        ("[1m\u{1b}[4m\u{1b}[7m\u{1b}[31m\u{1b}[44m", all),
        ("[1;31m\u{1b}[0m", normal),
        ("[1;31m\u{1b}[m", normal),
        ("[1;4m\u{1b}[22m", underlined),
        ("[1;31m\u{1b}[22m", colour(1)),
    ] {
        assert_eq!(first_cell(&format!("\u{1b}{code}x")), cell, "{code}");
    }
}

/// It goes on for all that follows, whoever prints it.
#[test]
fn the_look_stays_until_somebody_changes_it() {
    let root = StandIn::root();
    let world = World::new(&root, 3, 4);
    let tool = world.tool(31);
    world.shell().print("a\u{1b}[32mb");
    tool.print("c\u{1b}[2;1Hd\ne\u{1b}[mf");
    let green = |character| Cell {
        colour: 2,
        ..Cell::new(character)
    };
    let cells = world.grid.cells();
    assert_eq!(
        cells[..4],
        [Cell::new('a'), green('b'), green('c'), green('d')]
    );
    assert_eq!(cells[6..8], [green('e'), Cell::new('f')]);
}

#[test]
fn a_code_hides_and_shows_the_cursor() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    let shell = world.shell();
    shell.print("ab\u{1b}[?25l");
    assert!(!world.grid.cursor().2);
    shell.print("c");
    assert!(!world.grid.cursor().2);
    shell.print("\u{1b}[?25h");
    assert_eq!(world.grid.cursor(), (0, 3, true));
}

/// The cursor is where it was after the way back.
#[test]
fn there_is_a_second_screen() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    let shell = world.shell();
    shell.print("ab\ncd");
    shell.print("\u{1b}[?1049h");
    assert_eq!(world.grid.rows(), ["", "", "", ""]);
    shell.print("\u{1b}[H1\n2\n3\n4\n5\n6");
    assert_eq!(world.grid.rows(), ["3", "4", "5", "6"]);
    // Nothing of it can be scrolled back.
    world.press([PAGE_UP]);
    assert_eq!(world.grid.rows(), ["3", "4", "5", "6"]);
    world.press([UP]);
    shell.print("\u{1b}[?1049l");
    assert_eq!(world.grid.rows(), ["ab", "cd", "", ""]);
    shell.print("e");
    assert_eq!(world.grid.rows(), ["ab", "cde", "", ""]);
    world.press([PAGE_UP]);
    assert_eq!(world.grid.rows(), ["ab", "cde", "", ""]);
    // It is empty again the next time.
    world.press([UP]);
    shell.print("\u{1b}[?1049h");
    assert_eq!(world.grid.rows(), ["", "", "", ""]);
}

#[test]
fn other_codes_are_ignored_as_a_whole() {
    for code in [
        // These are answered only while the terminal reads as bytes. Nothing is ever shown.
        "[5n",
        "[6n",
        "[c",
        "[0n",
        "[>c",
        "[=c",
        "[4h",
        "[4l",
        "[7h",
        "[7l",
        "[?1h",
        "[?25;1c",
        "[?2004h",
        // A region needs two rows.
        "[2;2r",
        "[3;2r",
        "[?1;3r",
        "[3g",
        "[!p",
        "[2 q",
        "[2 @",
        "[4J",
        "[3K",
        "[a",
        "[2Z",
        "[2b",
        "=",
        ">",
        "H",
        "Z",
        "(B",
        "(0",
        ")0",
        "#8",
        "%G",
        "]0;title\u{7}",
        "]0;title\u{1b}\\",
        "]8;;http://a.b/\u{1b}\\",
        "P1$r0m\u{1b}\\",
        "_text\u{1b}\\",
        "^text\u{1b}\\",
    ] {
        // The cursor is in the middle of some text, where most codes would change something.
        let text = format!("abc\ndef\nghi\u{1b}[2;2H\u{1b}{code}x");
        check(&text, ["abc", "dxf", "ghi", ""], (1, 2));
        let cell = first_cell(&format!("\u{1b}{code}x"));
        assert_eq!(cell, Cell::new('x'), "{code:?}");
    }
}

/// "It ignores every other code as a whole, also one with more than 32 numbers."
#[test]
fn a_code_with_more_than_32_numbers_is_ignored() {
    let bold = Cell {
        bold: true,
        ..Cell::new('x')
    };
    for (count, cell) in [
        (31, bold),
        (32, bold),
        (33, Cell::new('x')),
        (500, Cell::new('x')),
    ] {
        let numbers = vec!["1"; count].join(";");
        assert_eq!(first_cell(&format!("\u{1b}[{numbers}mx")), cell, "{count}");
    }
}

/// Red, green and blue of a colour, as [the screen](screen.md) lists them: "16 to 231 are a cube
/// with 6 steps each of red, green and blue. 232 to 255 are greys", with "the numbers that
/// terminals use on other systems".
fn parts(colour: u8) -> [i32; 3] {
    const STEPS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    if colour >= 232 {
        return [8 + 10 * i32::from(colour - 232); 3];
    }
    let place = usize::from(colour - 16);
    [place / 36, place / 6 % 6, place % 6].map(|step| STEPS[step])
}

/// "`38;2;R;G;B` and `48;2;R;G;B` choose the colour that comes closest."
#[test]
fn a_colour_of_three_numbers_becomes_the_closest_one() {
    let distance = |a: [i32; 3], b: [i32; 3]| -> i32 {
        let parts = a.into_iter().zip(b);
        parts.map(|(a, b)| (a - b) * (a - b)).sum()
    };
    let steps = [
        0, 1, 4, 31, 47, 48, 95, 100, 115, 128, 155, 200, 235, 243, 254, 255,
    ];
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    let shell = world.shell();
    for red in steps {
        for green in steps {
            for blue in steps {
                let wanted = [red, green, blue];
                shell.print(&format!(
                    "\u{1b}[H\u{1b}[m\u{1b}[38;2;{red};{green};{blue}mx\u{1b}[m\u{1b}[48;2;{red};{green};{blue}mx"
                ));
                let (front, back) = (world.grid.cell(0, 0), world.grid.cell(0, 1));
                // The first 16 have no exact colours, so one of them can only be black or white.
                let best = (16..=255)
                    .map(|colour| distance(parts(colour), wanted))
                    .min();
                for colour in [front.colour, back.behind] {
                    let found = match colour {
                        0 => [0; 3],
                        15 => [255; 3],
                        16.. => parts(colour),
                        _ => panic!("{colour} for {wanted:?}"),
                    };
                    assert_eq!(
                        Some(distance(found, wanted)),
                        best,
                        "{colour} for {wanted:?}"
                    );
                }
                assert_eq!(
                    front,
                    Cell {
                        colour: front.colour,
                        ..Cell::new('x')
                    }
                );
                assert_eq!(
                    back,
                    Cell {
                        behind: back.behind,
                        ..Cell::new('x')
                    }
                );
            }
        }
    }
}

/// Its numbers must not count as looks of their own, and what stands behind them counts.
#[test]
fn the_three_numbers_of_a_colour_are_no_looks() {
    let cell = first_cell("\u{1b}[38;2;31;1;4mx");
    // The grey with 8 of each is the closest one.
    assert_eq!(
        (cell.colour, cell.bold, cell.underlined),
        (232, false, false)
    );
    let cell = first_cell("\u{1b}[48;2;7;41;1mx");
    assert_eq!((cell.colour, cell.exchanged, cell.bold), (7, false, false));
    let cell = first_cell("\u{1b}[1;38;2;255;0;0;4;48;2;0;0;255;7mx");
    let all = Cell {
        colour: 196,
        behind: 21,
        bold: true,
        underlined: true,
        exchanged: true,
        ..Cell::new('x')
    };
    assert_eq!(cell, all);
}

/// `draw` takes at most 8,192 cells, and this screen has 12,000. The screen on paper refuses
/// more.
#[test]
fn a_screen_can_have_more_cells_than_one_request() {
    let root = StandIn::root();
    let world = World::new(&root, 200, 60);
    let shell = world.shell();
    let row = "x".repeat(200);
    shell.print(&(row.clone() + "\n").repeat(61));
    let rows = world.grid.rows();
    assert!(rows[..59].iter().all(|other| *other == row));
    assert_eq!(rows[59], "");
    shell.print("\u{1b}[2J");
    assert!(world.grid.rows().iter().all(String::is_empty));
    shell.print("\u{1b}[?1049h\u{1b}[60;200Hz\u{1b}[?1049l");
    world.press([PAGE_UP]);
    assert!(world.grid.shows(&row));
}

/// The smallest screen that there can be.
#[test]
fn a_screen_with_one_cell_shows_the_last_character() {
    let (rows, cursor) = shown(1, 1, "abc");
    assert_eq!((rows, cursor), (vec!["c".into()], (0, 0)));
    let (rows, cursor) = shown(1, 1, "abc\n");
    assert_eq!((rows, cursor), (vec![String::new()], (0, 0)));
}

/// Prints numbered rows, and leaves the cursor in an empty one.
fn print_numbers(world: &World<'_>, count: usize) {
    let text: String = (0..count).map(|number| format!("{number}\n")).collect();
    world.shell().print(&text);
}

#[test]
fn shift_with_page_up_scrolls_through_old_rows() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    print_numbers(&world, 50);
    let end = ["47", "48", "49", ""];
    assert_eq!(world.grid.rows(), end);
    let mut top: usize = 47;
    // "Scrolls by one screen", which has four rows here.
    while top > 0 {
        world.press([PAGE_UP]);
        let rows = world.grid.rows();
        top = top.saturating_sub(4);
        let expected: Vec<_> = (top..top + 4).map(|number| number.to_string()).collect();
        assert_eq!(rows, expected);
    }
    world.press([PAGE_UP]);
    assert_eq!(world.grid.rows(), ["0", "1", "2", "3"]);
    // And all the way back.
    world.press([PAGE_DOWN]);
    assert_eq!(world.grid.rows(), ["4", "5", "6", "7"]);
    world.press([PAGE_DOWN; 50]);
    assert_eq!(world.grid.rows(), end);
    assert_eq!(world.grid.cursor(), (3, 0, true));
}

#[test]
fn any_other_key_leads_back_to_the_end() {
    let without_shift = Key {
        shift: false,
        ..PAGE_UP
    };
    for other in [UP, without_shift, key('\u{1b}'), key('a'), ENTER] {
        let root = StandIn::root();
        let world = World::new(&root, 10, 4);
        print_numbers(&world, 50);
        world.press([PAGE_UP, PAGE_UP]);
        assert!(!world.grid.shows("49"));
        world.press([other]);
        assert!(world.grid.shows("49"), "{other:?}");
        // The key has its usual effect too.
        assert_eq!(world.grid.shows("a"), other == key('a'));
    }
}

/// "Through the last 1,000 lines that have left it at the top."
#[test]
fn the_last_1000_lines_can_be_seen_again() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    print_numbers(&world, 1_500);
    world.press([PAGE_UP; 1_500]);
    let top: usize = world.grid.row(0).parse().unwrap();
    // There were 1,501 rows, and the last 4 are on the screen.
    assert_eq!(top, 1_501 - 4 - MAX_LINES_BACK);
}

/// Rows keep their looks.
#[test]
fn old_rows_look_as_before() {
    let root = StandIn::root();
    let world = World::new(&root, 3, 2);
    world.shell().print("\u{1b}[1;31;44mab\u{1b}[m\n1\n2\n3");
    world.press([PAGE_UP; 3]);
    let look = Cell {
        colour: 1,
        behind: 4,
        bold: true,
        ..Cell::new('b')
    };
    assert_eq!(world.grid.cell(0, 1), look);
}

#[test]
fn code_3_forgets_the_rows_for_scrolling_back() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 4);
    print_numbers(&world, 50);
    // 2 keeps those that are not on the screen.
    world.shell().print("\u{1b}[2J");
    world.press([PAGE_UP]);
    assert!(world.grid.rows().iter().any(|row| !row.is_empty()));
    world.shell().print("\u{1b}[3J\u{1b}[Hx");
    world.press([UP, PAGE_UP]);
    assert_eq!(world.grid.rows(), ["x", "", "", ""]);
}

/// What was typed can be scrolled back too, and typing works after it.
#[test]
fn typed_lines_scroll_like_printed_ones() {
    let root = StandIn::root();
    let world = World::new(&root, 10, 2);
    world.enter("one\ntwo\nthree\n");
    assert_eq!(world.grid.rows(), ["three", ""]);
    world.press([PAGE_UP; 5]);
    assert_eq!(world.grid.rows(), ["one", "two"]);
    world.press(keys("x"));
    assert_eq!(world.grid.rows(), ["three", "x"]);
}

/// The second screen has none, also while one program has the keys. The first one still has its
/// own afterwards.
#[test]
fn the_rows_of_the_first_screen_survive_the_second() {
    let root = StandIn::root();
    let world = World::without_shell(&root, 10, 2);
    world.control(INIT, SHELL).unwrap();
    let shell = world.shell();
    shell.print("1\n2\n3");
    shell.set_way(Way::Keys).unwrap();
    shell.print("\u{1b}[?1049h\u{1b}[Ha\nb\nc");
    world.press([PAGE_UP]);
    assert_eq!(world.grid.rows(), ["b", "c"]);
    world.press([UP]);
    shell.print("\u{1b}[?1049l");
    world.press([PAGE_UP]);
    assert_eq!(world.grid.rows(), ["1", "2"]);
}
