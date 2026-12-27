//! Printing, typing and scrolling back, on small grids.

use std::string::String;
use std::vec::Vec;
use std::{format, vec};

use proptest::prelude::*;
use protocol::terminal::MAX_LINES_BACK;
use vte::Parser;

use super::*;

/// A grid with its parser.
struct Paper {
    /// The parser.
    parser: Parser,
    /// The grid.
    grid: Grid,
}

impl Paper {
    /// Makes an empty one.
    fn new(columns: usize, rows: usize) -> Self {
        Self {
            parser: Parser::new(),
            grid: Grid::new(columns, rows).unwrap(),
        }
    }

    /// Prints.
    fn print(&mut self, bytes: impl AsRef<[u8]>) -> &mut Self {
        print_bytes(&mut self.parser, &mut self.grid, bytes.as_ref());
        self
    }

    /// Types characters into the line.
    fn echo(&mut self, text: &str) -> &mut Self {
        text.chars().for_each(|character| self.grid.echo(character));
        self
    }

    /// Returns the visible cells.
    fn cells(&self) -> Vec<Cell> {
        self.grid.view().collect()
    }

    /// Returns the visible rows without the spaces at their ends. Other white space, such as
    /// U+00A0, stays.
    fn rows(&self) -> Vec<String> {
        let cells = self.cells();
        let rows = cells.chunks(self.grid.columns());
        rows.map(|row| {
            let row: String = row.iter().map(|cell| cell.character).collect();
            row.trim_end_matches(' ').into()
        })
        .collect()
    }

    /// Returns row and column of the cursor.
    fn cursor(&self) -> (usize, usize) {
        let (row, column, _) = self.grid.visible_cursor();
        (row, column)
    }
}

/// "The widths are those of `musl`, so that programs and the terminal agree."
///
/// The three numbers come from a program in C that was linked with `wcwidth.c` of `musl` 1.2.6,
/// and that has asked for every character in turn. It took -1 for 0, because the terminal shows
/// neither. The last number is a checksum of all answers (FNV-1a, one byte for each).
#[test]
fn every_width_is_that_of_musl() {
    let (mut none, mut wide, mut sum) = (0, 0, 0xcbf2_9ce4_8422_2325_u64);
    for character in '\0'..=char::MAX {
        let width = width(character);
        none += u32::from(width == 0);
        wide += u32::from(width == 2);
        sum = (sum ^ width as u64).wrapping_mul(0x100_0000_01b3);
    }
    assert_eq!((none, wide), (2_336, 181_881));
    assert_eq!(sum, 0x8fae_f120_b61a_27b6);
}

#[test]
fn a_space_of_another_kind_is_a_character() {
    let mut paper = Paper::new(4, 1);
    assert_eq!(paper.print("a\u{a0}").rows(), ["a\u{a0}"]);
}

#[test]
fn a_full_row_leaves_no_empty_one() {
    let mut paper = Paper::new(4, 3);
    paper.print("abcd");
    assert_eq!(paper.cursor(), (0, 3));
    assert_eq!(paper.print("\nef").rows(), ["abcd", "ef", ""]);
    assert_eq!(paper.print("ghij").rows(), ["abcd", "efgh", "ij"]);
}

#[test]
fn control_characters_move_the_cursor() {
    let mut paper = Paper::new(20, 3);
    paper.print("ab\x08c\x07\x01\x7f\u{80}\u{9f}\td\re");
    assert_eq!(paper.rows(), ["ec      d", "", ""]);
    assert_eq!(paper.print("\t\t").cursor(), (0, 16));
    assert_eq!(paper.print("\t\t").cursor(), (0, 19));
    assert_eq!(paper.print("x\x08").cursor(), (0, 18));
}

#[test]
fn a_tab_behind_the_last_column_replaces_nothing() {
    let mut paper = Paper::new(4, 2);
    assert_eq!(paper.print("abcd\te").rows(), ["abcd", "e"]);
}

#[test]
fn codes_move_the_cursor_and_stay_on_the_grid() {
    let mut paper = Paper::new(10, 5);
    for (code, place) in [
        ("[3;4H", (2, 3)),
        ("[A", (1, 3)),
        ("[0A", (0, 3)),
        ("[2B", (2, 3)),
        ("[C", (2, 4)),
        ("[3D", (2, 1)),
        ("[7G", (2, 6)),
        ("[d", (0, 6)),
        ("[5d", (4, 6)),
        ("[f", (0, 0)),
        ("[;3f", (0, 2)),
        ("[2H", (1, 0)),
        ("[99999999999;99999999999H", (4, 9)),
        ("[65535A", (0, 9)),
        ("[65535D", (0, 0)),
        ("[65535C", (0, 9)),
        ("[65535B", (4, 9)),
    ] {
        assert_eq!(paper.print(format!("\x1b{code}")).cursor(), place, "{code}");
    }
}

#[test]
fn codes_clear_with_the_cursor_included() {
    let full = |code: &str| {
        let mut paper = Paper::new(3, 3);
        paper.print("abcdefghi\x1b[2;2H").print(code).rows()
    };
    assert_eq!(full("\x1b[J"), ["abc", "d", ""]);
    assert_eq!(full("\x1b[1J"), ["", "  f", "ghi"]);
    assert_eq!(full("\x1b[2J"), ["", "", ""]);
    assert_eq!(full("\x1b[3J"), ["", "", ""]);
    assert_eq!(full("\x1b[K"), ["abc", "d", "ghi"]);
    assert_eq!(full("\x1b[1K"), ["abc", "  f", "ghi"]);
    assert_eq!(full("\x1b[2K"), ["abc", "", "ghi"]);
    for ignored in ["\x1b[4J", "\x1b[3K", "\x1b[?J", "\x1b[>1K", "\x1b[1:2J"] {
        assert_eq!(full(ignored), ["abc", "def", "ghi"], "{ignored:?}");
    }
}

#[test]
fn the_look_changes() {
    let look = |code: &str| {
        let mut paper = Paper::new(2, 1);
        *paper.print(code).print("x").cells().first().unwrap()
    };
    let cell = Cell::new('x');
    let bold = Cell { bold: true, ..cell };
    assert_eq!(look("\x1b[1m"), bold);
    assert_eq!(look("\x1b[1;4;7;22;24;27m"), cell);
    let all = Cell {
        colour: 1,
        behind: 15,
        underlined: true,
        exchanged: true,
        ..bold
    };
    assert_eq!(look("\x1b[1;4;7;31;107m"), all);
    assert_eq!(look("\x1b[1;4;7;31;107m\x1b[m"), cell);
    assert_eq!(look("\x1b[31;44;39;49m"), cell);
    let many = Cell {
        colour: 200,
        behind: 0,
        ..cell
    };
    assert_eq!(look("\x1b[38;5;200;48;5;m"), many);
    assert_eq!(look("\x1b[90m").colour, 8);
    // The numbers for red, green and blue are no codes. What follows them counts. The dark grey
    // 233 has 18 of each, and is closer than black or the darkest blue of the cube.
    let grey = Cell {
        colour: 233,
        ..bold
    };
    assert_eq!(look("\x1b[38;2;4;7;31;1m"), grey);
    // Unknown ones do not keep the others from working.
    assert_eq!(look("\x1b[3;1;58m"), bold);
    for ignored in ["38;5;256", "38", "38;5", "48;2;1", "38;9", "4:3", "38:5:1"] {
        assert_eq!(look(&format!("\x1b[{ignored}m")), cell, "{ignored}");
    }
}

#[test]
fn other_codes_are_ignored_as_a_whole() {
    let many = format!("\x1b[{}m", "1;".repeat(40));
    for code in [
        "\x1b]0;a title\x07",
        "\x1b]0;a title\x1b\\",
        "\x1bPabc\x1b\\",
        "\x1b_abc\x1b\\",
        "\x1b=",
        "\x1b(B",
        "\x1b[?5@",
        "\x1b[?2004h",
        "\x1b[25h",
        "\x1b[>4;2m",
        "\x1b[1 q",
        "\x1b[1\x18",
        &many,
    ] {
        let mut paper = Paper::new(20, 2);
        assert_eq!(paper.print("a").print(code).print("b").rows(), ["ab", ""]);
        assert_eq!(paper.cells().first(), Some(&Cell::new('a')), "{code:?}");
        assert_eq!(paper.cells().get(1), Some(&Cell::new('b')), "{code:?}");
    }
}

#[test]
fn the_second_screen_is_empty_and_the_first_comes_back() {
    let mut paper = Paper::new(5, 2);
    paper.print("a\nb\n\x1b[1mc\x1b[?1049h");
    assert_eq!(paper.rows(), ["", ""]);
    paper.print("\x1b[H\x1b[31m1\n2\n3\n4");
    assert_eq!(paper.rows(), ["3", "4"]);
    // It has no lines for scrolling back.
    paper.grid.scroll_back();
    assert_eq!(paper.rows(), ["3", "4"]);
    // Asked for again, it is empty again.
    assert_eq!(paper.print("\x1b[?1049h").rows(), ["", ""]);
    paper.print("\x1b[?1049l");
    assert_eq!(
        (paper.rows(), paper.cursor()),
        (vec!["b".into(), "c".into()], (1, 1))
    );
    let last = *paper.print("d").cells().get(6).unwrap();
    assert_eq!(
        last,
        Cell {
            bold: true,
            ..Cell::new('d')
        }
    );
    // Without a second screen, nothing happens.
    assert_eq!(paper.print("\x1b[?1049l").cursor(), (1, 2));

    paper.print("\x1b[?1049;25l\x1b[?1049h\x1b[4m");
    assert!(!paper.grid.visible_cursor().2);
    paper.grid.tidy_up();
    assert_eq!(paper.grid.visible_cursor(), (1, 2, true));
    assert_eq!(paper.print("e").cells().get(7), Some(&Cell::new('e')));
}

#[test]
fn scrolling_back_shows_the_same_lines_while_a_program_prints() {
    let mut paper = Paper::new(5, 2);
    for number in 0..6 {
        paper.print(format!("{number}\n"));
    }
    assert_eq!(paper.rows(), ["5", ""]);
    paper.grid.scroll_back();
    assert_eq!(paper.rows(), ["3", "4"]);
    assert_eq!(paper.print("6\n7\n").rows(), ["3", "4"]);
    // Also if it uses the second screen.
    assert_eq!(paper.print("\x1b[?1049hx\ny\nz").rows(), ["3", "4"]);
    assert!(!paper.grid.visible_cursor().2);
    paper.print("\x1b[?1049l");
    paper.grid.scroll_forward();
    assert_eq!(paper.rows(), ["5", "6"]);
    paper.grid.scroll_back();
    paper.grid.scroll_back();
    paper.grid.scroll_back();
    assert_eq!(paper.rows(), ["0", "1"]);
    paper.grid.scroll_to_end();
    assert_eq!(paper.rows(), ["7", ""]);
    // Forgotten lines cannot be seen any more.
    paper.grid.scroll_back();
    assert_eq!(paper.print("\x1b[3J").rows(), ["", ""]);
    paper.grid.scroll_back();
    assert_eq!(paper.rows(), ["", ""]);
}

#[test]
fn the_cursor_moves_with_the_first_screen() {
    let mut paper = Paper::new(5, 4);
    paper.print("1\n2\n3\n4\n\x1b[A");
    assert_eq!(paper.grid.visible_cursor(), (2, 0, true));
    paper.grid.scroll_back();
    // There is only one line.
    assert_eq!(paper.rows(), ["1", "2", "3", "4"]);
    assert_eq!(paper.grid.visible_cursor(), (3, 0, true));
    paper.print("\x1b[B");
    assert!(!paper.grid.visible_cursor().2);
}

#[test]
fn the_history_keeps_1000_lines_without_their_empty_ends() {
    let mut paper = Paper::new(50, 1);
    for number in 0..=MAX_LINES_BACK {
        paper.print(format!("{number}\n"));
    }
    assert_eq!(paper.grid.history.len(), MAX_LINES_BACK);
    let lines = &paper.grid.history;
    assert_eq!((lines.line(0).len(), lines.line(999).len()), (1, 4));
    for _ in 0..2 * MAX_LINES_BACK {
        paper.grid.scroll_back();
    }
    assert_eq!(paper.rows(), ["1"]);
    // The line that somebody sees goes last.
    assert_eq!(paper.print("x\n").rows(), ["2"]);
    // A colour behind is no empty end.
    paper.print("\x1b[41m\x1b[K\n");
    assert_eq!(paper.grid.history.line(999).len(), 50);
}

#[test]
fn typed_characters_can_be_removed_across_rows() {
    let mut paper = Paper::new(10, 3);
    paper.print("$ ").echo("a\tbcdé\u{1}fgh");
    // The tab ends in column 8.
    assert_eq!(paper.rows(), ["$ a     bc", "défgh", ""]);
    paper.grid.erase(4);
    assert_eq!(
        (paper.rows(), paper.cursor()),
        (vec!["$ a     bc".into(), "dé".into(), "".into()], (1, 2))
    );
    paper.grid.erase(2);
    assert_eq!(
        (paper.cursor(), paper.rows().remove(1)),
        ((1, 0), "".into())
    );
    paper.grid.erase(1);
    assert_eq!(
        (paper.cursor(), paper.rows().remove(0)),
        ((0, 9), "$ a     b".into())
    );
    paper.grid.erase(100);
    assert_eq!(
        (paper.cursor(), paper.rows().remove(0)),
        ((0, 2), "$".into())
    );
}

#[test]
fn a_mark_goes_with_the_character_before_it() {
    let mut paper = Paper::new(10, 1);
    paper.grid.mark("^C");
    paper.echo("ab").grid.mark("^\\");
    assert_eq!(paper.rows(), ["^Cab^\\"]);
    paper.grid.erase(1);
    assert_eq!(paper.rows(), ["^Ca"]);
    // A line that is over does not go any more.
    paper.grid.end_line(false);
    paper.grid.erase(1);
    assert_eq!(paper.rows(), ["^Ca"]);
}

#[test]
fn typing_works_on_the_smallest_grid() {
    let mut paper = Paper::new(1, 1);
    paper.echo("abc\t");
    assert_eq!(paper.rows(), ["c"]);
    paper.grid.erase(4);
    assert_eq!((paper.rows(), paper.cursor()), (vec!["".into()], (0, 0)));
}

/// Bytes that are often the start or the middle of a character.
fn text_bytes() -> impl Strategy<Value = Vec<u8>> {
    let byte = prop_oneof![
        Just(b'a'),
        0x80..=0xbf_u8,
        Just(0xc2),
        Just(0xc3),
        Just(0xe2),
        Just(0xed),
        Just(0xf0),
        Just(0xff),
    ];
    prop::collection::vec(byte, 0..40)
}

/// Escape codes, half of them wrong, and text.
fn printed() -> impl Strategy<Value = Vec<u8>> {
    let end = prop::sample::select(b"ABCDGdHfJKmhlqx@".to_vec());
    let number = prop_oneof![0..60_u32, Just(1049), any::<u32>()];
    let code = (
        prop::sample::select(vec!["", "?", ">"]),
        prop::collection::vec(number, 0..40),
        end,
    );
    let code = code.prop_map(|(before, numbers, end)| {
        let numbers: Vec<_> = numbers.iter().map(|number| format!("{number}")).collect();
        let mut bytes = format!("\x1b[{before}{}", numbers.join(";")).into_bytes();
        bytes.push(end);
        bytes
    });
    prop_oneof![
        code,
        prop::collection::vec(any::<u8>(), 0..20),
        text_bytes(),
        Just(b"\x1b[?1049h".to_vec()),
        Just(b"\x1b[?1049l".to_vec()),
        Just(b"\n\n\n".to_vec()),
    ]
}

proptest! {
    /// Rust's own library decides what is wrong. That also covers characters that are split
    /// over several requests.
    #[test]
    fn wrong_bytes_become_replacement_characters(bytes in text_bytes()) {
        let mut paper = Paper::new(200, 1);
        paper.print(&bytes).print([0]);
        // One without a width is not shown, and behind a wide one is an empty column.
        let mut expected = String::new();
        for character in String::from_utf8_lossy(&bytes).chars() {
            match width(character) {
                0 => {}
                1 => expected.push(character),
                _ => expected.extend([character, ' ']),
            }
        }
        prop_assert_eq!(paper.rows().remove(0), expected.trim_end_matches(' '));
    }

    #[test]
    fn nothing_that_is_printed_or_typed_breaks_the_grid(
        (columns, rows) in (1..12_usize, 1..6_usize),
        steps in prop::collection::vec((printed(), "[ab\té]{0,4}", 0..6_usize, 0..5_u8), 0..30),
    ) {
        let mut paper = Paper::new(columns, rows);
        for (bytes, typed, erased, scrolled) in steps {
            let before = (paper.grid.back > 0).then(|| paper.rows());
            let history = paper.grid.history.len();
            paper.print(&bytes);
            let added = paper.grid.history.len().checked_sub(history);
            // Old lines stay where they are. The screen below them can change.
            if let (Some(before), Some(added)) = (before, added) {
                let old = paper.grid.back.saturating_sub(added).min(rows);
                let after = paper.rows();
                prop_assert_eq!(after.get(..old), before.get(..old));
            }
            paper.echo(&typed);
            paper.grid.erase(erased);
            match scrolled {
                0 => paper.grid.scroll_back(),
                1 => paper.grid.scroll_forward(),
                2 => paper.grid.scroll_to_end(),
                3 => paper.grid.end_line(true),
                _ => paper.grid.mark("^\\"),
            }
            prop_assert_eq!(paper.cells().len(), columns * rows);
            let (row, column) = paper.cursor();
            prop_assert!(row < rows && column < columns);
            prop_assert!(paper.grid.back <= paper.grid.history.len());
        }
    }
}
