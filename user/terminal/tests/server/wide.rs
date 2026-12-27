//! Characters with two columns, or none.
//!
//! "A character takes one column, or two if it is a wide one." One without a width is not shown. "A
//! wide one that does not fit into the last column goes to the next row. If a half of a wide one is
//! replaced, the other half becomes a space."

use protocol::screen::Cell;
use runtime::stand_in::StandIn;

use crate::common::{BACKSPACE, World, ctrl, keys};
use crate::output::shown;

/// Prints text on a screen with 6 columns and 3 rows, which must then show these rows and have the
/// cursor there. A wide character has a space behind it, unless the row ends there.
#[track_caller]
fn check(text: &str, rows: [&str; 3], cursor: (usize, usize)) {
    let (found, place) = shown(6, 3, text);
    assert_eq!(found, rows, "{text:?}");
    assert_eq!(place, cursor, "{text:?}");
}

#[test]
fn a_wide_character_has_an_empty_column_behind_it() {
    let root = StandIn::root();
    let world = World::new(&root, 6, 3);
    world.shell().print("\u{1b}[42;31m漢x");
    let green = |character| Cell {
        colour: 1,
        behind: 2,
        ..Cell::new(character)
    };
    assert_eq!(world.grid.cell(0, 0), green('漢'));
    // The box and the column behind it look like one character.
    let second = world.grid.cell(0, 1);
    assert_eq!((second.character, second.behind), (' ', 2));
    assert_eq!(world.grid.cell(0, 2), green('x'));
    assert_eq!(world.grid.cursor(), (0, 3, true));
}

/// These are the widths of `musl` 1.2.6, which its function `wcwidth` has returned. The list of
/// `src/grid/tests.rs` has all of them.
#[test]
fn the_widths_of_some_characters() {
    for (character, width) in [
        ('x', 1),
        ('é', 1),
        ('\u{a0}', 1),
        // A soft hyphen.
        ('\u{ad}', 1),
        ('☃', 1),
        ('\u{e000}', 1),
        ('\u{fffd}', 1),
        // Half as wide as usual for Japanese.
        ('｡', 1),
        // One half of a flag.
        ('🇩', 1),
        ('漢', 2),
        ('가', 2),
        ('Ａ', 2),
        ('⌚', 2),
        ('🦀', 2),
        // A space for Chinese.
        ('\u{3000}', 2),
        ('\u{301}', 0),
        ('\u{200b}', 0),
        ('\u{200d}', 0),
        ('\u{fe0f}', 0),
        ('\u{1160}', 0),
        ('\u{e0041}', 0),
        ('\u{fffe}', 0),
    ] {
        let (rows, cursor) = shown(6, 3, &format!("a{character}b"));
        assert_eq!(cursor, (0, 2 + width), "{character:?}");
        let expected = match width {
            0 => "ab".into(),
            1 => format!("a{character}b"),
            _ => format!("a{character} b"),
        };
        assert_eq!(rows[0], expected, "{character:?}");
    }
}

#[test]
fn one_without_a_width_changes_nothing() {
    check("a\u{301}b", ["ab", "", ""], (0, 2));
    // Also where the cursor waits behind a full row.
    check("abcdef\u{301}", ["abcdef", "", ""], (0, 5));
    check("abcdef\u{301}g", ["abcdef", "g", ""], (1, 1));
    check("\u{301}", ["", "", ""], (0, 0));
}

#[test]
fn a_wide_one_that_does_not_fit_goes_to_the_next_row() {
    check("abcd漢", ["abcd漢", "", ""], (0, 5));
    check("abcd漢x", ["abcd漢", "x", ""], (1, 1));
    check("abcde漢", ["abcde", "漢", ""], (1, 2));
    check("abcdef漢", ["abcdef", "漢", ""], (1, 2));
    // In the last row, the region moves up.
    check("1\n2\nabcde漢", ["2", "abcde", "漢"], (2, 2));
    check("1\n2\n3\u{1b}[1;2r\u{1b}[2;6H漢", ["2", "漢", "3"], (1, 2));
}

/// Row 1 is `a漢 🦀 b`, so the two wide ones are in columns 2 and 3, and 4 and 5, from 1 on. Each code
/// begins in the second half of the first one, or ends in the first half of the second one.
#[test]
fn every_change_can_cut_a_wide_character_in_two() {
    for (column, code, row) in [
        // Printing over one half.
        (2, "x", "ax 🦀 b"),
        (3, "x", "a x🦀 b"),
        (3, "xy", "a xy b"),
        // A wide one over two halves of others.
        (3, "漢", "a 漢  b"),
        (1, "漢", "漢  🦀 b"),
        // Clearing.
        (3, "\u{1b}[K", "a"),
        (2, "\u{1b}[1K", "   🦀 b"),
        (3, "\u{1b}[1K", "   🦀 b"),
        (4, "\u{1b}[1K", "     b"),
        (3, "\u{1b}[X", "a  🦀 b"),
        (3, "\u{1b}[2X", "a    b"),
        (2, "\u{1b}[X", "a  🦀 b"),
        (3, "\u{1b}[J", "a"),
        (2, "\u{1b}[1J", "   🦀 b"),
        // Inserting. The last ones leave the row, and one of them only by half.
        (2, "\u{1b}[@", "a 漢 🦀"),
        (3, "\u{1b}[@", "a   🦀"),
        (1, "\u{1b}[2@", "  a漢"),
        (3, "\u{1b}[2@", "a"),
        // Removing.
        (3, "\u{1b}[P", "a 🦀 b"),
        (2, "\u{1b}[P", "a 🦀 b"),
        (3, "\u{1b}[2P", "a  b"),
        (2, "\u{1b}[3P", "a b"),
        (1, "\u{1b}[2P", " 🦀 b"),
    ] {
        let text = format!("a漢🦀b\u{1b}[1;{column}H{code}");
        let (rows, _) = shown(6, 3, &text);
        assert_eq!(rows, [row, "", ""], "{code:?} in column {column}");
    }
}

/// Where the row ends, the first half can be left alone too.
#[test]
fn half_a_character_at_the_end_of_a_row_becomes_a_space() {
    // It would need the column behind the last one.
    check("\u{1b}[1;5H漢\u{1b}[1;1H\u{1b}[@", ["", "", ""], (0, 0));
    check("\u{1b}[1;5H漢\u{1b}[1;6H\u{1b}[@", ["", "", ""], (0, 5));
    check("\u{1b}[?7labcd漢x", ["abcd x", "", ""], (0, 5));
}

/// Rows that move take whole characters with them.
#[test]
fn rows_with_wide_characters_move_as_a_whole() {
    check("漢\n🦀\u{1b}[H\u{1b}[L", ["", "漢", "🦀"], (0, 0));
    check("漢\n🦀\u{1b}[1;2H\u{1b}[M", ["🦀", "", ""], (0, 1));
    check("漢\n🦀\u{1b}[H\u{1b}[S\u{1b}[1;2Hx", [" x", "", ""], (0, 2));
}

/// The person removes characters, and not columns.
#[test]
fn typed_wide_characters_can_be_removed() {
    let root = StandIn::root();
    let world = World::new(&root, 6, 3);
    world.press(keys("abcde漢🦀x"));
    assert_eq!(world.grid.rows(), ["abcde", "漢 🦀 x", ""]);
    world.press([BACKSPACE, BACKSPACE]);
    assert_eq!(world.grid.rows(), ["abcde", "漢", ""]);
    assert_eq!(world.grid.cursor(), (1, 2, true));
    // The empty column at the end of the first row goes with it.
    world.press([BACKSPACE]);
    assert_eq!(world.grid.rows(), ["abcde", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 5, true));
    world.press(keys("f漢"));
    assert_eq!(world.grid.rows(), ["abcdef", "漢", ""]);
    world.press([ctrl('u')]);
    assert_eq!(world.grid.rows(), ["", "", ""]);
    assert_eq!(world.grid.cursor(), (0, 0, true));
    // One that is not shown is a character of the line all the same.
    world.press(keys("e\u{301}x"));
    assert_eq!(world.grid.row(0), "ex");
    world.press([BACKSPACE, BACKSPACE]);
    assert_eq!(world.grid.row(0), "e");
    world.press(keys("\n"));
    assert_eq!(world.shell().read_text(100), "e\n");
}

/// Old rows still show them, and a character that is cut in one row leaves those alone.
#[test]
fn wide_characters_can_be_scrolled_back() {
    let root = StandIn::root();
    let world = World::new(&root, 6, 2);
    world.shell().print("漢a\n🦀b\n3\n4");
    world.press([crate::common::PAGE_UP; 5]);
    assert_eq!(world.grid.rows(), ["漢 a", "🦀 b"]);
}
