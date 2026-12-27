//! The region, and all codes that move rows, places or the cursor in it. `random_output.rs` mixes
//! them, and here is each sentence of the page alone.

use protocol::screen::Cell;
use runtime::stand_in::StandIn;

use crate::common::{PAGE_UP, UP, World};
use crate::output::shown;

/// Six numbered rows, of which 2 to 5 are the region.
const START: &str = "11\n22\n33\n44\n55\n66\u{1b}[2;5r";

/// Prints something behind [`START`], with the cursor in this row and in column 2, both from 1 on.
/// The screen must then show these rows, where each has only its first character, and the cursor
/// must be there, from 0 on.
#[track_caller]
fn check(row: usize, code: &str, rows: &str, cursor: (usize, usize)) {
    let text = format!("{START}\u{1b}[{row};2H{code}");
    let (found, place) = shown(5, 6, &text);
    let found: String = found
        .iter()
        .map(|row| row.chars().next().unwrap_or('-'))
        .collect();
    assert_eq!(found, rows, "{code:?} in row {row}");
    assert_eq!(place, cursor, "{code:?} in row {row}");
}

/// "Chooses the region that moves, by its first and last row. Without numbers, that is all. The
/// cursor goes to the start."
#[test]
fn a_code_chooses_the_region() {
    for (code, moved) in [
        ("[2;5r", "1345-6"),
        ("[3;4r", "124-56"),
        ("[1;2r", "2-3456"),
        ("[;3r", "23-456"),
        ("[0;3r", "23-456"),
        ("[4r", "12356-"),
        ("[4;r", "12356-"),
        ("[4;0r", "12356-"),
        ("[5;6r", "12346-"),
        ("[r", "23456-"),
        ("[;r", "23456-"),
        ("[1;6r", "23456-"),
        // "A last row below the screen counts as the last one of the screen."
        ("[1;7r", "23456-"),
        ("[3;100r", "12456-"),
        ("[5;4000000000r", "12346-"),
    ] {
        // `S` moves the region, wherever the cursor is.
        let code = format!("\u{1b}[r\u{1b}[4;3H\u{1b}{code}\u{1b}[S");
        check(1, &code, moved, (0, 0));
    }
}

/// "It has at least two rows. A code `r` for fewer is ignored." So the cursor stays too.
#[test]
fn a_region_of_one_row_is_ignored() {
    for code in ["[3;3r", "[1;1r", "[;1r", "[6r", "[6;6r", "[4;2r", "[9;12r"] {
        check(4, &format!("\u{1b}{code}\u{1b}[S"), "1345-6", (3, 1));
    }
}

/// "`E` and `F` stop where `A` and `B` do": at the edge of the region if the cursor is in it, and
/// otherwise at the edge of the screen.
#[test]
fn four_codes_stop_at_the_edge() {
    for (row, down, up) in [(4, 4, 1), (2, 4, 1), (5, 4, 1), (1, 5, 0), (6, 5, 0)] {
        for (code, target, column) in [("B", down, 1), ("E", down, 0), ("A", up, 1), ("F", up, 0)] {
            let code = format!("\u{1b}[2;5r\u{1b}[{row};2H\u{1b}[9{code}");
            check(1, &code, "123456", (target, column));
        }
    }
}

/// "Going to the next row, by the character 10 or because a row is full, moves the region up if the
/// cursor is in its last row. In the last row of the screen below the region, nothing moves."
#[test]
fn going_on_moves_the_region_only_in_its_last_row() {
    check(5, "\n", "1345-6", (4, 0));
    check(5, "\nx", "1345x6", (4, 1));
    check(4, "\n", "123456", (4, 0));
    // Above it, the cursor goes into the region.
    check(1, "\n", "123456", (1, 0));
    // A full row does the same.
    check(5, "abcde", "1345e6", (4, 1));
    check(5, "abcd", "123456", (4, 4));
    // Below it, the cursor cannot come back into it by itself, and nothing moves.
    for text in ["\n", "\n\n\n", "abcde"] {
        let (rows, (row, _)) = shown(5, 6, &format!("{START}\u{1b}[6;2H{text}"));
        assert_eq!(rows[..5], ["11", "22", "33", "44", "55"], "{text:?}");
        assert_eq!(row, 5, "{text:?}");
    }
}

/// "`ESC D` moves the cursor one row down, `ESC M` one row up, and `ESC E` to the start of the next
/// row. At the edge of the region, the region moves."
#[test]
fn codes_without_a_bracket_move_by_one_row() {
    check(3, "\u{1b}D", "123456", (3, 1));
    check(3, "\u{1b}M", "123456", (1, 1));
    check(3, "\u{1b}E", "123456", (3, 0));
    check(5, "\u{1b}D", "1345-6", (4, 1));
    check(5, "\u{1b}E", "1345-6", (4, 0));
    check(2, "\u{1b}M", "1-2346", (1, 1));
    // The edges of the screen outside of the region are no edges of the region.
    check(6, "\u{1b}D", "123456", (5, 1));
    check(1, "\u{1b}M", "123456", (0, 1));
    check(1, "\u{1b}D", "123456", (1, 1));
    check(6, "\u{1b}M", "123456", (4, 1));
}

/// "`A` and `B` stop at its edge if the cursor is in it, and otherwise at the edge of the screen."
#[test]
fn the_edge_of_the_region_stops_a_and_b() {
    check(3, "\u{1b}[9A", "123456", (1, 1));
    check(3, "\u{1b}[9B", "123456", (4, 1));
    check(2, "\u{1b}[A", "123456", (1, 1));
    check(5, "\u{1b}[B", "123456", (4, 1));
    check(6, "\u{1b}[9A", "123456", (0, 1));
    check(1, "\u{1b}[9B", "123456", (5, 1));
    check(6, "\u{1b}[2A", "123456", (3, 1));
    check(6, "\u{1b}[65535A", "123456", (0, 1));
}

/// "`H`, `f` and `d` can leave it."
#[test]
fn places_count_from_the_start_of_the_screen() {
    check(3, "\u{1b}[H", "123456", (0, 0));
    check(3, "\u{1b}[6;3H", "123456", (5, 2));
    check(3, "\u{1b}[99;99f", "123456", (5, 4));
    check(3, "\u{1b}[d", "123456", (0, 1));
    check(3, "\u{1b}[6d", "123456", (5, 1));
}

/// "Inserts empty rows at the cursor, or removes rows there. What is below moves, down to the end of
/// the region." And: "`L` and `M` do nothing outside the region."
#[test]
fn rows_are_inserted_and_removed_in_the_region() {
    for (row, code, rows) in [
        (3, "L", "12-346"),
        (3, "0L", "12-346"),
        (3, "2L", "12--36"),
        (3, "9L", "12---6"),
        (2, "L", "1-2346"),
        (5, "L", "1234-6"),
        (5, "65535L", "1234-6"),
        (3, "M", "1245-6"),
        (3, "2M", "125--6"),
        (3, "9M", "12---6"),
        (2, "M", "1345-6"),
        (5, "M", "1234-6"),
        (1, "L", "123456"),
        (6, "L", "123456"),
        (1, "M", "123456"),
        (6, "3M", "123456"),
    ] {
        check(row, &format!("\u{1b}[{code}"), rows, (row - 1, 1));
    }
}

/// "Moves the region up or down", wherever the cursor is.
#[test]
fn codes_move_the_whole_region() {
    for row in [1, 3, 6] {
        for (code, rows) in [
            ("S", "1345-6"),
            ("0S", "1345-6"),
            ("3S", "15---6"),
            ("4S", "1----6"),
            ("65535S", "1----6"),
            ("T", "1-2346"),
            ("3T", "1---26"),
            ("99T", "1----6"),
        ] {
            check(row, &format!("\u{1b}[{code}"), rows, (row - 1, 1));
        }
    }
}

/// "Moves the cursor to the start of a row further down or up."
#[test]
fn codes_move_to_the_start_of_a_row() {
    check(3, "\u{1b}[E", "123456", (3, 0));
    check(3, "\u{1b}[2E", "123456", (4, 0));
    check(3, "\u{1b}[F", "123456", (1, 0));
    check(6, "\u{1b}[2F", "123456", (3, 0));
    check(6, "\u{1b}[9E", "123456", (5, 0));
    check(1, "\u{1b}[9F", "123456", (0, 0));
}

/// "Inserts empty places, removes places, or clears places, from the cursor on in its row." The
/// region has nothing to do with it.
#[test]
fn places_are_inserted_removed_and_cleared() {
    for row in [1, 3, 6] {
        for (code, expected) in [
            ("@", "ab cd"),
            ("0@", "ab cd"),
            ("2@", "ab  c"),
            ("3@", "ab"),
            ("65535@", "ab"),
            ("P", "abde"),
            ("2P", "abe"),
            ("9P", "ab"),
            ("X", "ab de"),
            ("2X", "ab  e"),
            ("9X", "ab"),
        ] {
            let text = format!("{START}\u{1b}[{row}Habcde\u{1b}[{row};3H\u{1b}[{code}");
            let (rows, cursor) = shown(5, 6, &text);
            assert_eq!(rows[row - 1], expected, "{code}");
            assert_eq!(cursor, (row - 1, 2), "{code}");
            // Nothing else has changed.
            let others = (0..6).filter(|other| *other != row - 1);
            assert!(
                others.into_iter().all(|other| rows[other].len() == 2),
                "{code}: {rows:?}"
            );
        }
    }
}

/// "Cleared places take the chosen colour behind", and nothing else of the look.
#[test]
fn cleared_places_have_the_colour_behind() {
    for (code, columns) in [
        ("X", 1..2),
        ("2X", 1..3),
        ("K", 1..5),
        ("1K", 0..2),
        ("2K", 0..5),
    ] {
        let root = StandIn::root();
        let world = World::new(&root, 5, 2);
        let text = format!("abcde\u{1b}[1;2H\u{1b}[1;4;31;44m\u{1b}[{code}");
        world.shell().print(&text);
        for column in 0..5 {
            let cell = world.grid.cell(0, column);
            if columns.contains(&column) {
                assert_eq!((cell.character, cell.behind), (' ', 4), "{code} {column}");
                assert!(!cell.underlined && !cell.exchanged);
            } else {
                assert_eq!(cell.behind, Cell::BEHIND, "{code} {column}");
            }
        }
    }
}

/// "A row that leaves the screen is kept for scrolling back only if the region is the whole screen,
/// and not on the second screen."
#[test]
fn only_a_whole_region_keeps_rows_for_scrolling_back() {
    let go_back = |text: &str| {
        let root = StandIn::root();
        let world = World::new(&root, 5, 3);
        world.shell().print(text);
        world.press([PAGE_UP; 9]);
        world.grid.rows()
    };
    assert_eq!(go_back("1\n2\n3\n4"), ["1", "2", "3"]);
    assert_eq!(go_back("1\n2\n3\u{1b}[S"), ["1", "2", "3"]);
    assert_eq!(go_back("1\n2\n3\u{1b}[1;3r\u{1b}[S"), ["1", "2", "3"]);
    assert_eq!(go_back("1\n2\n3\u{1b}D"), ["1", "2", "3"]);
    // Also if the region begins at the top.
    assert_eq!(go_back("1\n2\n3\u{1b}[1;2r\u{1b}[2;1H\n\n"), ["", "", "3"]);
    assert_eq!(go_back("1\n2\n3\u{1b}[1;2r\u{1b}[S"), ["2", "", "3"]);
    assert_eq!(go_back("1\n2\n3\u{1b}[2;3r\u{1b}[3;1H\n"), ["1", "3", ""]);
    assert_eq!(
        go_back("1\n2\n3\u{1b}[?1049h\u{1b}[Ha\nb\nc\nd"),
        ["b", "c", "d"]
    );
    // Those that leave at the bottom never were at the top.
    assert_eq!(go_back("1\n2\n3\u{1b}[T"), ["", "1", "2"]);
}

/// "Goes on in the next row after the last column, or stays there."
#[test]
fn a_full_row_can_stay() {
    let (rows, cursor) = shown(5, 3, "\u{1b}[?7labcdefgh");
    assert_eq!((rows[0].as_str(), cursor), ("abcdh", (0, 4)));
    assert_eq!(rows[1], "");
    // The character 10 goes on as ever.
    let (rows, _) = shown(5, 3, "\u{1b}[?7labcdefgh\nij");
    assert_eq!(rows, ["abcdh", "ij", ""]);
    let (rows, _) = shown(5, 3, "\u{1b}[?7labcdefgh\r\u{1b}[?7hijklmn");
    assert_eq!(rows, ["ijklm", "n", ""]);
}

/// "Remembers the place and the look of the cursor, and returns to it."
#[test]
fn the_cursor_returns_with_its_look() {
    for (save, back) in [("[s", "[u"), ("7", "8"), ("[s", "8"), ("7", "[u")] {
        let root = StandIn::root();
        let world = World::new(&root, 5, 6);
        let text =
            format!("{START}\u{1b}[6;3H\u{1b}[1;31;42m\u{1b}{save}\u{1b}[m\u{1b}[Hx\u{1b}{back}y");
        world.shell().print(&text);
        let look = Cell {
            colour: 1,
            behind: 2,
            bold: true,
            ..Cell::new('y')
        };
        assert_eq!(world.grid.cell(5, 2), look, "{save} {back}");
        assert_eq!(world.grid.cell(0, 0), Cell::new('x'));
        assert_eq!(world.grid.cursor(), (5, 3, true));
    }
    // Without one, there is nothing to return to.
    check(4, "\u{1b}[u", "123456", (3, 1));
    check(4, "\u{1b}8", "123456", (3, 1));
}

/// "Returns to the first, with the cursor and the look from before."
#[test]
fn the_first_screen_comes_back_with_cursor_and_look() {
    let root = StandIn::root();
    let world = World::new(&root, 5, 3);
    let shell = world.shell();
    shell.print("ab\u{1b}[31m\u{1b}[?1049h\u{1b}[3;4H\u{1b}[42;4mxyz\u{1b}[?1049lc");
    assert_eq!(world.grid.rows(), ["abc", "", ""]);
    let red = Cell {
        colour: 1,
        ..Cell::new('c')
    };
    assert_eq!(world.grid.cell(0, 2), red);
    assert_eq!(world.grid.cursor(), (0, 3, true));
}

/// "The two screens share the region, the place that `s` remembers, and the place of the cursor."
#[test]
fn both_screens_share_some_things() {
    // The cursor stays where it is, so there is an empty column before the `x`.
    check(3, "\u{1b}[?1049hx", "-- ---", (2, 2));
    // The region is that of the first screen, and the other way round.
    let text = "\u{1b}[2;3r\u{1b}[?1049h\u{1b}[H1\n2\n3\n4";
    check(1, text, "134---", (2, 1));
    let text = "\u{1b}[?1049h\u{1b}[2;5r\u{1b}[?1049l\u{1b}[S";
    check(4, text, "1345-6", (3, 1));
    // The same for the place that is remembered.
    check(3, "\u{1b}[s\u{1b}[H\u{1b}[?1049h\u{1b}[u", "------", (2, 1));
    check(
        4,
        "\u{1b}[?1049h\u{1b}[2;3H\u{1b}7\u{1b}[?1049l\u{1b}8",
        "123456",
        (1, 2),
    );
}

/// "`?1049l` on the first screen does nothing."
#[test]
fn there_is_no_way_back_from_the_first_screen() {
    check(4, "\u{1b}[?1049l", "123456", (3, 1));
    // Nor a second time, after the cursor and the look have changed.
    let text = "\u{1b}[?1049h\u{1b}[?1049l\u{1b}[H\u{1b}[31m\u{1b}[?1049lx";
    check(4, text, "x23456", (0, 1));
    let root = StandIn::root();
    let world = World::new(&root, 5, 6);
    world.shell().print(text);
    assert_eq!(world.grid.cell(0, 0).colour, 1);
}

/// "`ESC c` puts everything back to its normal state, clears the screen, and moves the cursor to its
/// start."
#[test]
fn one_code_puts_everything_back() {
    let root = StandIn::root();
    let world = World::new(&root, 5, 3);
    let shell = world.shell();
    shell.print("1\n2\u{1b}[1;31;42m\u{1b}7\u{1b}[?7l\u{1b}[?25l\u{1b}[1;2r\u{1b}c");
    assert_eq!(world.grid.rows(), ["", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 0, true));
    shell.print("abcdefg\u{1b}8h\n\n\ni");
    assert_eq!(world.grid.rows(), ["", "", "i"]);
    assert_eq!(world.grid.cell(2, 0), Cell::new('i'));
    world.press([UP]);
    // From the second screen, it leads back to the first.
    shell.print("\u{1b}c1\n2\n3\n4\u{1b}[?1049h\u{1b}c");
    assert_eq!(world.grid.rows(), ["", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 0, true));
    shell.print("x\n\n\n");
    world.press([PAGE_UP]);
    assert!(world.grid.shows("x"), "{:?}", world.grid.rows());
}

/// All codes in one text, which a program sends in two parts, with the cut at every byte. Then byte
/// by byte.
#[test]
fn every_code_can_be_split_at_every_byte() {
    let text = "12漢4\n5é78\n9🦀b\u{1b}[2;4r\u{1b}[3;2H\u{1b}[@\u{1b}[2P\u{1b}[X\u{1b}[38;2;0;95;255m\
        \u{1b}[L漢\u{1b}[M\u{1b}[S\u{1b}[T\u{1b}7\u{1b}D\u{1b}M\u{1b}E\u{1b}[31mx\u{1b}8y\u{1b}[s\u{1b}[u\
        \u{1b}[2Ez\u{1b}[F\u{1b}[?7lqqqqqqq\u{1b}[?7h\u{1b}]0;t\u{1b}\\\u{1b}[?1049h\u{1b}[Hw\u{1b}[?1049l\
        \u{1b}[4;4Hé漢\u{301}漢\u{1b}[48;5;200m\u{1b}[1K\u{1b}[?25l";
    let state = |parts: &[&[u8]]| {
        let root = StandIn::root();
        let world = World::new(&root, 6, 5);
        for part in parts.iter().filter(|part| !part.is_empty()) {
            world.shell().write(part);
        }
        let cells = world.grid.cells().to_vec();
        (cells, world.grid.cursor())
    };
    let whole = state(&[text.as_bytes()]);
    for cut in 1..text.len() {
        let (first, second) = text.as_bytes().split_at(cut);
        assert_eq!(state(&[first, second]), whole, "{:?}", first.escape_ascii());
    }
    let bytes: Vec<_> = text.as_bytes().chunks(1).collect();
    assert_eq!(state(&bytes), whole);
}
